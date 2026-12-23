//! What this device sent to RomM before playthroughs, and still sits there.
//!
//! Deckhand's saves and save states used to go up as rows of their own: a save in a game's slot, a
//! state under a name this app gave it. RomM 5.5 replaced that with playthroughs — a channel, and a
//! snapshot for each moment of it — and this app now works only that way.
//!
//! The old rows did not go anywhere. RomM's own migration tagged each save with a channel but put
//! none of them in a snapshot, and the states were left as they were, so what this device sent
//! before is on RomM outside every playthrough. Nothing here deletes them: a save is the one thing
//! a player cannot get back, and a row this app no longer reads is a backup of exactly the moment
//! the playthroughs started from.
//!
//! So they stay, and the player is told once that they are there and what they are — see
//! [`crate::app`]'s note. Taking them away is theirs to do, in RomM, where they can see what each
//! one is first.
//!
//! The count is this device's own, not every row RomM holds: the ids are read from the indexes the
//! old engine wrote ([`super::index`]), and each is confirmed against RomM so a row deleted since is
//! not counted. Two listings, once, and only when there is a note to show.

use std::path::Path;

use super::index::Index;
use crate::config::Connection;
use crate::romm::RommClient;

/// How many of this device's old rows RomM still holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Leftovers {
    pub saves: usize,
    pub states: usize,
}

impl Leftovers {
    /// Whether there is anything to tell the player about.
    pub fn any(&self) -> bool {
        self.saves + self.states > 0
    }

    /// The note: what is there, in the player's words, and whose call it is.
    pub fn note(&self) -> String {
        let saves = count(self.saves, "save", "saves");
        let states = count(self.states, "save state", "save states");
        let what = match (self.saves, self.states) {
            (0, _) => states,
            (_, 0) => saves,
            _ => format!("{saves} and {states}"),
        };
        format!(
            "RomM still holds {what} this device sent before playthroughs. They are outside every playthrough now — \
             backups of where the playthroughs started — and Deckhand leaves them alone, which is why a game can show \
             both. Remove them in RomM when you want to, where you can see what each one is first."
        )
    }
}

/// `3 saves`, `1 save`.
fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// How many of this device's old rows RomM still holds, by the indexes the old engine wrote.
///
/// Two whole-library listings, so a count is real rather than a guess: an id the index remembers
/// but RomM no longer has was deleted there already and is not counted. A listing that cannot be
/// read is an error rather than a zero — saying "there are none" when RomM could not be asked would
/// be a lie the player cannot check.
pub async fn count_on_romm(client: &RommClient, conn: &Connection, store: &Path) -> Result<Leftovers, String> {
    let saves = ours(store, &["save-index.json", "standalone-index.json"]);
    let states = ours(store, &["state-index.json"]);
    if saves.is_empty() && states.is_empty() {
        return Ok(Leftovers::default());
    }
    let held = |rows: Vec<crate::romm::models::SaveAsset>, ids: &[i64]| rows.iter().filter(|row| ids.contains(&row.id)).count();
    let on_romm = client
        .fetch_saves(conn, None)
        .await
        .map_err(|e| format!("Could not read the saves on RomM: {}", super::describe(&e)))?;
    let states_on_romm = client
        .fetch_states(conn, None)
        .await
        .map_err(|e| format!("Could not read the save states on RomM: {}", super::describe(&e)))?;
    Ok(Leftovers { saves: held(on_romm, &saves), states: held(states_on_romm, &states) })
}

/// The RomM ids `files` remember, which are the rows this device put there.
fn ours(store: &Path, files: &[&str]) -> Vec<i64> {
    let mut ids: Vec<i64> = files
        .iter()
        .flat_map(|file| {
            let index = Index::load(store.join(file));
            index.iter().map(|(_, entry)| entry.save_id).collect::<Vec<_>>()
        })
        .filter(|&id| id > 0)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fake_romm::FakeRomm;
    use crate::sync::index::Entry;

    fn store(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("deckhand-leftovers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn remember(store: &Path, file: &str, path: &str, save_id: i64) {
        let mut index = Index::load(store.join(file));
        index.set(Path::new(path), Entry { rom_id: 1, hash: "h".into(), save_id, ..Default::default() }).unwrap();
    }

    #[tokio::test]
    async fn only_this_devices_own_rows_that_romm_still_holds_are_counted() {
        let server = FakeRomm::start().await;
        let dir = store("counted");
        // Two saves and a state this device sent before playthroughs, and one more it sent that has
        // been deleted on RomM since.
        let kept = server.old_save(1, "Game.srm", b"progress");
        let also = server.old_save(2, "Other.srm", b"other progress");
        let state = server.old_state(1, "Game.state", b"a state");
        remember(&dir, "save-index.json", "/saves/Game.srm", kept);
        remember(&dir, "standalone-index.json", "/cards/Other", also);
        remember(&dir, "state-index.json", "/states/Game.state", state);
        remember(&dir, "save-index.json", "/saves/Gone.srm", 9999);

        let conn = Connection {
            host: server.host.clone(),
            token: "t".into(),
            insecure: false,
            token_id: None,
            token_name: None,
            device_id: Some("deck".into()),
        };
        let found = count_on_romm(&RommClient::new().unwrap(), &conn, &dir).await.unwrap();
        assert_eq!(found, Leftovers { saves: 2, states: 1 });
        assert!(found.note().contains("2 saves and 1 save state"), "{}", found.note());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_device_that_never_used_the_old_engine_asks_romm_nothing() {
        let server = FakeRomm::start().await;
        let dir = store("none");
        let conn = Connection {
            host: server.host.clone(),
            token: "t".into(),
            insecure: false,
            token_id: None,
            token_name: None,
            device_id: None,
        };
        let found = count_on_romm(&RommClient::new().unwrap(), &conn, &dir).await.unwrap();
        assert_eq!(found, Leftovers::default());
        assert!(!found.any(), "and there is nothing to say");
        assert_eq!(server.requests("GET /api/saves"), 0, "nor anything to ask");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_note_names_what_is_there_and_nothing_that_is_not() {
        assert!(Leftovers { saves: 1, states: 0 }.note().contains("holds 1 save this device"));
        assert!(!Leftovers { saves: 1, states: 0 }.note().contains("state"));
        let states_only = Leftovers { saves: 0, states: 4 }.note();
        assert!(states_only.contains("4 save states"), "{states_only}");
        assert!(!states_only.contains(" saves "), "{states_only}");
    }
}
