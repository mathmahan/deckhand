//! One game's save channels and their history as RomM holds them — what the Saves page shows, and
//! what the detail page counts.
//!
//! A channel is one playthrough of one of the game's files; a snapshot is one point in that
//! playthrough, holding the save and the states that belonged with it. So the page has two levels:
//! the game's channels, and one channel's history. That is the shape RomM keeps, and the shape a
//! playthrough actually has — a save and the states beside it moved together, and were never
//! separate lists.
//!
//! "On this device" needs no index here. A snapshot records the devices that hold it
//! ([`Snapshot::held_by_device`]), so the server answers it, and answers it for every device rather
//! than only this one.
//!
//! A game's channels can sit on more than its tile's rom: a multi-disc set's channel hangs off
//! whichever file is the set's canonical one, and a sibling build has channels of its own. So they
//! are gathered across the tile's rom and every sibling the library knows — and across the hacks and
//! translations RomM keeps inside them ([`patched`]), each with playthroughs of its own.

use std::path::PathBuf;

use iced::futures::StreamExt;

use crate::input::Direction;
use crate::config::Connection;
use crate::downloads::patched;
use crate::romm::RommClient;
use crate::romm::models::{Channel, ChannelKey, Snapshot};
use crate::timestamps::parse_timestamp;

/// How many snapshots a page of history asks for. RomM's own ceiling is 100; a channel's retention
/// is usually far below that, so one page is normally the whole history.
pub const HISTORY_PAGE: u32 = 50;

/// A game's channels, newest first.
#[derive(Debug, Clone, Default)]
pub struct GameChannels {
    pub channels: Vec<Channel>,
    /// This device's id, by which a snapshot says whether it is held here.
    pub device_id: Option<String>,
    /// Games whose channel key RomM would not give — a game with no file to hang a channel off.
    pub without: Vec<i64>,
    /// The playthrough this device is on, by channel id: the one a sync of this game would take
    /// now. None where the game has no playthrough of this user's to take.
    ///
    /// Read here rather than worked out in the view, which has no store to read the agreement from,
    /// and taken from [`crate::sync::channels::pick`] itself so that what a page says and what a
    /// sync does cannot drift apart.
    pub on_this_device: Option<String>,
    /// The hacks and translations RomM keeps with the game, whose playthroughs are apart from the
    /// game's own.
    pub versions: Vec<VersionSaves>,
}

/// A version of the game ([`crate::downloads::patched`]), as its playthroughs are told from the others.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VersionSaves {
    /// This device's id for it.
    pub id: i64,
    /// "Hack · Redux".
    pub label: String,
    /// The playthrough of it this device is on.
    pub on_this_device: Option<String>,
}

impl GameChannels {
    pub fn get(&self, index: usize) -> Option<&Channel> {
        self.channels.get(index)
    }

    /// The version `channel` is a playthrough of — None for one of the game's own.
    pub fn version_of(&self, channel: &Channel) -> Option<&VersionSaves> {
        let id = crate::downloads::patched::id_of(channel.rom_file_id?);
        self.versions.iter().find(|v| v.id == id)
    }

    /// The playthrough this device is on of what `channel` is one of: the game, or a version of it.
    pub fn on_beside(&self, channel: &Channel) -> Option<&str> {
        self.version_of(channel).map_or(self.on_this_device.as_deref(), |v| v.on_this_device.as_deref())
    }

    /// Whether `channel` is the playthrough this device is on, of what it is one of.
    pub fn is_on(&self, channel: &Channel) -> bool {
        self.on_beside(channel) == Some(channel.id.as_str())
    }

    /// The playthrough this device is on, where the game has one.
    pub fn playthrough(&self) -> Option<&Channel> {
        let id = self.on_this_device.as_deref()?;
        self.channels.iter().find(|c| c.id == id)
    }

    /// What a page says about which playthrough this device is on, or nothing.
    ///
    /// Nothing where the game has one playthrough: which it is was never chosen, and a page that
    /// names it says a word about a choice nobody has made — the count already says there is one.
    /// Nothing, too, where the playthrough this device would take cannot be named: a game with no
    /// playthrough of this user's, or one RomM labelled with nothing. A version's are not counted: no
    /// choice was made between the game's and its hack's.
    pub fn playthrough_to_name(&self) -> Option<&str> {
        if self.channels.iter().filter(|c| self.version_of(c).is_none()).count() < 2 {
            return None;
        }
        let label = self.playthrough()?.label.trim();
        (!label.is_empty()).then_some(label)
    }
}

/// One page of a channel's history, newest first.
#[derive(Debug, Clone, Default)]
pub struct History {
    pub snapshots: Vec<Snapshot>,
    /// Whether a further page may follow — a full page, so there may be more behind it.
    pub more: bool,
}

/// Fetch a game's channels: the key for each of `builds` from RomM, then the channels on each key, and
/// on each version inside one — a rom id and file name for each build.
///
/// One request per rom to learn its key, which is what `GET /api/channels` needs and only
/// `GET /api/roms/{id}` says. That is a handful of requests on a page the person asked for, not a
/// sweep, so they are made plainly rather than cached.
///
/// `store` is where this device's channel agreements are kept, read to say which of the
/// playthrough's the device is on. Nothing is asked of RomM for that: which playthrough a device
/// syncs is this device's own, and a page says it with the server down.
pub async fn load(client: RommClient, connection: Connection, store: PathBuf, builds: Vec<(i64, String)>) -> Result<GameChannels, String> {
    let mut channels: Vec<Channel> = Vec::new();
    let mut without = Vec::new();
    let mut failed: Option<String> = None;
    let mut details = Vec::new();
    for (rom_id, _) in &builds {
        let rom_id = *rom_id;
        let key = match client.fetch_rom_detail(&connection, rom_id).await {
            Ok(detail) => {
                let key = detail.channel_key();
                details.push(detail);
                key
            }
            // One sibling RomM would not describe should not empty the page: remember why and
            // carry on, and only report it if nothing at all came back.
            Err(e) => {
                failed.get_or_insert_with(|| crate::sync::describe(&e));
                continue;
            }
        };
        let Some(key) = key else {
            without.push(rom_id);
            continue;
        };
        match client.fetch_channels(&connection, key).await {
            Ok(found) => channels.extend(found),
            Err(e) => {
                failed.get_or_insert_with(|| crate::sync::describe(&e));
            }
        }
    }
    // One question a version: RomM takes several files in one, and answers none of them when it has
    // lost any.
    let found = patched::of_game(&details, &builds);
    let (asker, from) = (&client, &connection);
    let keys: Vec<ChannelKey> = found.iter().filter_map(|v| patched::key_of(v.id)).collect();
    let theirs: Vec<Result<Vec<Channel>, String>> = iced::futures::stream::iter(keys)
        .map(|key| async move { asker.fetch_channels(from, key).await.map_err(|e| crate::sync::describe(&e)) })
        .buffered(crate::romm::FETCH_PARALLELISM)
        .collect()
        .await;
    for answer in theirs {
        match answer {
            Ok(theirs) => channels.extend(theirs),
            Err(why) => {
                failed.get_or_insert(why);
            }
        }
    }
    if channels.is_empty() && let Some(why) = failed {
        // A RomM too old for save channels answers 404 for every one of them, which tells the
        // player nothing they can act on. One question settles which kind of failure it is, and it
        // is asked only on the way to an error: a page that read its playthroughs asks nothing
        // extra.
        if matches!(client.save_sync(&connection).await, Ok(None)) {
            return Err(crate::sync::NEEDS_5_5.to_string());
        }
        return Err(why);
    }
    // One channel cannot arrive twice, but two of a game's roms can key to the same file.
    channels.sort_by(|a, b| a.id.cmp(&b.id));
    channels.dedup_by(|a, b| a.id == b.id);
    newest_first(&mut channels);
    let device = connection.device_id.clone();
    let memory = crate::sync::channels::Memory::load(store.join(crate::sync::channels::MEMORY_FILE));
    let last = |id: i64| memory.channel_of(id, device.as_deref());
    let taken = |of: &[Channel], last| crate::sync::channels::pick(of, last).map(|c| c.id.clone());
    let versions: Vec<VersionSaves> = found
        .into_iter()
        .map(|version| {
            let of: Vec<Channel> = channels.iter().filter(|c| c.rom_file_id.map(patched::id_of) == Some(version.id)).cloned().collect();
            VersionSaves { id: version.id, on_this_device: taken(&of, last(version.id)), label: version.label }
        })
        .collect();
    let own: Vec<Channel> = channels
        .iter()
        .filter(|c| !c.rom_file_id.is_some_and(|file| versions.iter().any(|v| v.id == patched::id_of(file))))
        .cloned()
        .collect();
    // A game's builds key to one channel, so the first of them that has agreed with one answers for
    // the game.
    let on_this_device = taken(&own, builds.iter().find_map(|(rom, _)| last(*rom)));
    Ok(GameChannels { channels, device_id: device, without, on_this_device, versions })
}

/// Channels by when they last moved, newest first; a channel RomM gave no time for goes last. The
/// playthrough someone is actually in is the one they want first.
fn newest_first(channels: &mut [Channel]) {
    channels.sort_by_key(|c| {
        let when = c.updated_at.as_deref().or(c.created_at.as_deref()).and_then(parse_timestamp);
        (std::cmp::Reverse(when), c.label.clone())
    });
}

/// One page of `channel_id`'s history. `before` continues from the last snapshot of the page
/// before; None asks for the newest.
pub async fn history(
    client: RommClient,
    connection: Connection,
    channel_id: String,
    before: Option<i64>,
) -> Result<History, String> {
    let device = connection.device_id.clone();
    let snapshots = client
        .fetch_snapshots(&connection, &channel_id, HISTORY_PAGE, before, device.as_deref())
        .await
        .map_err(|e| crate::sync::describe(&e))?;
    let more = snapshots.len() as u32 >= HISTORY_PAGE;
    Ok(History { snapshots, more })
}

/// Which of the page's two lists the cursor is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Level {
    /// The game's channels.
    #[default]
    Channels,
    /// One channel's snapshots.
    History,
}

/// The page's cursor: which list it is in, and a row in each — the channel row kept while reading a
/// channel's history, so coming back out lands where it went in.
#[derive(Debug, Clone, Default)]
pub struct SavesFocus {
    pub level: Level,
    channel: usize,
    snapshot: usize,
}

impl SavesFocus {
    /// Open on the channels, at the top.
    pub fn opening() -> Self {
        Self::default()
    }

    /// The row the cursor is on in the list it is in, among `rows` many.
    pub fn row(&self, rows: usize) -> usize {
        let row = match self.level {
            Level::Channels => self.channel,
            Level::History => self.snapshot,
        };
        row.min(rows.saturating_sub(1))
    }

    /// Which channel is open, whatever list the cursor is in.
    pub fn channel(&self, channels: usize) -> usize {
        self.channel.min(channels.saturating_sub(1))
    }

    /// Up and Down walk the list the cursor is in; Left and Right move between the two, since a
    /// channel's history reads as being to the right of it. Answers whether anything moved.
    pub fn step(&mut self, direction: Direction, rows: usize) -> bool {
        let before = (self.level, self.row(rows));
        let now = self.row(rows);
        let row = match self.level {
            Level::Channels => &mut self.channel,
            Level::History => &mut self.snapshot,
        };
        match direction {
            Direction::Up => *row = now.saturating_sub(1),
            Direction::Down => *row = (now + 1).min(rows.saturating_sub(1)),
            Direction::Left => self.level = Level::Channels,
            Direction::Right => self.level = Level::History,
        }
        before != (self.level, self.row(rows))
    }

    /// Go into the open channel's history. The row is not reset here but in [`SavesFocus::show`],
    /// which knows whether the channel changed — so coming back out and in again lands where it
    /// was, and opening another playthrough starts at its newest.
    pub fn enter(&mut self) {
        self.level = Level::History;
    }

    /// Back out to the channels.
    pub fn leave(&mut self) {
        self.level = Level::Channels;
    }

    /// Open a channel — where a click on its row landed.
    pub fn show(&mut self, channel: usize) {
        if self.channel != channel {
            self.snapshot = 0;
        }
        self.channel = channel;
    }

    /// Put the cursor on a row of the list it is in.
    pub fn focus(&mut self, row: usize) {
        match self.level {
            Level::Channels => self.channel = row,
            Level::History => self.snapshot = row,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playthrough(id: &str, label: &str) -> Channel {
        Channel { id: id.into(), label: label.into(), is_own: true, ..Default::default() }
    }

    fn game_on(channels: Vec<Channel>, on: Option<&str>) -> GameChannels {
        GameChannels { channels, on_this_device: on.map(str::to_string), ..Default::default() }
    }

    /// A RomM too old for save channels answers 404 for every one of them. The page says what the
    /// server is missing rather than passing that on, which a player can do nothing with.
    #[tokio::test]
    async fn a_romm_without_save_channels_says_what_it_needs_rather_than_its_404() {
        let server = crate::testing::fake_romm::FakeRomm::start().await;
        server.without_save_channels();
        let conn = Connection {
            host: server.host.clone(),
            token: "rmm_test".into(),
            insecure: false,
            token_id: None,
            token_name: None,
            device_id: Some("deck".into()),
        };
        let store = std::env::temp_dir().join(format!("deckhand-saves-page-{}", std::process::id()));
        let why = load(RommClient::new().unwrap(), conn, store, vec![(1, "Golden Tactics".into())]).await.unwrap_err();
        assert_eq!(why, crate::sync::NEEDS_5_5, "{why}");
    }

    /// A hack in the game's folder has playthroughs of its own, on its own file, which the page asks
    /// for and keeps apart from the game's.
    #[tokio::test]
    async fn a_hacks_playthroughs_are_gathered_with_its_games_and_told_apart() {
        let file = |id: i64, folder: &str, name: &str| {
            serde_json::json!({
                "id": id, "file_name": name, "file_size_bytes": 4, "category": if folder.is_empty() { "game" } else { folder },
                "file_path": format!("roms/snes/Golden Tactics (USA)/{folder}").trim_end_matches('/'),
            })
        };
        let detail = serde_json::json!({
            "id": 5, "fs_name": "Golden Tactics (USA)", "fs_path": "roms/snes", "platform_slug": "snes",
            "files": [file(50, "", "Golden Tactics (USA).sfc"), file(51, "hack", "Redux.sfc"), file(52, "hack", "Hard.sfc")],
        });
        let channels = |file: i64, ids: &[(&str, &str)]| {
            let of = |(id, moved): &(&str, &str)| {
                serde_json::json!({
                    "id": id, "label": "default", "is_own": true, "rom_id": 5, "rom_file_id": file,
                    "updated_at": moved, "created_at": moved,
                })
            };
            serde_json::Value::from(ids.iter().map(of).collect::<Vec<_>>()).to_string()
        };
        let (host, requests) = crate::testing::stub_server::start_recording(vec![
            ("GET rom_file_id=50", 200, channels(50, &[("game", "2026-09-10T12:00:00Z")])),
            ("GET rom_file_id=51", 200, channels(51, &[("redux", "2026-09-20T12:00:00Z")])),
            ("GET rom_file_id=52", 200, channels(52, &[])),
            ("GET /api/roms/5", 200, detail.to_string()),
        ])
        .await;
        let conn = Connection {
            host,
            token: "rmm_test".into(),
            insecure: false,
            token_id: None,
            token_name: None,
            device_id: Some("deck".into()),
        };
        let store = std::env::temp_dir().join(format!("deckhand-saves-versions-{}", std::process::id()));
        let builds = vec![(5, "Golden Tactics (USA)".to_string())];
        let found = load(RommClient::new().unwrap(), conn, store, builds).await.unwrap();
        assert_eq!(found.channels.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["redux", "game"], "newest first");
        let labels: Vec<&str> = found.versions.iter().map(|v| v.label.as_str()).collect();
        assert_eq!(labels, ["Hack · Hard", "Hack · Redux"]);
        assert_eq!(found.version_of(&found.channels[0]).map(|v| v.label.as_str()), Some("Hack · Redux"));
        assert_eq!(found.version_of(&found.channels[1]), None, "the game's own");

        // Each is on a playthrough of its own, and there is no choice between them for a page to name.
        assert_eq!(found.on_this_device.as_deref(), Some("game"));
        assert!(found.channels.iter().all(|c| found.is_on(c)));
        assert_eq!(found.playthrough_to_name(), None);
        assert_eq!(requests.lock().unwrap().iter().filter(|r| r.contains("/api/channels")).count(), 3, "one question a file");
    }

    #[test]
    fn a_page_names_the_playthrough_it_is_on_once_a_game_has_more_than_one() {
        let two = vec![playthrough("c-1", "default"), playthrough("c-2", "Second run")];
        assert_eq!(game_on(two.clone(), Some("c-2")).playthrough_to_name(), Some("Second run"));
        assert_eq!(game_on(two.clone(), Some("c-1")).playthrough_to_name(), Some("default"));

        // One playthrough is not a choice, and the stats strip has already counted it.
        assert_eq!(game_on(vec![playthrough("c-1", "default")], Some("c-1")).playthrough_to_name(), None);
        assert_eq!(game_on(Vec::new(), None).playthrough_to_name(), None);

        // Nothing this device is on, or nothing RomM named it: say nothing rather than guess at the
        // one a sync would take.
        assert_eq!(game_on(two.clone(), None).playthrough_to_name(), None);
        assert_eq!(game_on(two.clone(), Some("c-gone")).playthrough_to_name(), None, "a channel the page does not hold");
        assert_eq!(game_on(vec![playthrough("c-1", "  "), playthrough("c-2", "x")], Some("c-1")).playthrough_to_name(), None);
    }

    fn channel(id: &str, label: &str, updated: Option<&str>) -> Channel {
        let mut value = serde_json::json!({ "id": id, "label": label });
        if let Some(updated) = updated {
            value["updated_at"] = updated.into();
        }
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn channels_come_back_newest_first_and_one_without_a_time_goes_last() {
        let mut rows = vec![
            channel("c", "older", Some("2026-01-01T10:00:00Z")),
            channel("a", "no time", None),
            channel("b", "newer", Some("2026-03-01T10:00:00Z")),
        ];
        newest_first(&mut rows);
        assert_eq!(rows.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["newer", "older", "no time"]);
    }

    #[test]
    fn the_cursor_keeps_its_channel_row_while_reading_that_channels_history() {
        let mut focus = SavesFocus::opening();
        assert_eq!(focus.level, Level::Channels);
        assert!(focus.step(Direction::Down, 3));
        assert!(focus.step(Direction::Down, 3));
        assert!(!focus.step(Direction::Down, 3), "clamped at the end");
        assert_eq!(focus.channel(3), 2);

        focus.enter();
        assert_eq!((focus.level, focus.row(9)), (Level::History, 0), "a history opens at its newest");
        assert!(focus.step(Direction::Down, 9));
        assert_eq!(focus.row(9), 1);
        assert_eq!(focus.channel(3), 2, "the channel stays open while its history is read");

        focus.leave();
        assert_eq!(focus.row(3), 2, "and the channel row comes back");
        // The snapshot row survives going out and in again: the same channel is still open.
        focus.enter();
        assert_eq!(focus.row(9), 1);
    }

    #[test]
    fn opening_another_channel_starts_its_history_at_the_newest() {
        let mut focus = SavesFocus::opening();
        focus.enter();
        focus.step(Direction::Down, 9);
        assert_eq!(focus.row(9), 1);
        focus.show(2);
        assert_eq!(focus.channel(3), 2);
        assert_eq!(focus.row(9), 0, "another channel's history is not read from the last one's row");
    }

    #[test]
    fn a_row_is_clamped_into_a_shorter_list_without_being_forgotten() {
        let mut focus = SavesFocus::opening();
        focus.enter();
        for _ in 0..5 {
            focus.step(Direction::Down, 9);
        }
        assert_eq!(focus.row(9), 5);
        assert_eq!(focus.row(2), 1, "clamped for a shorter list");
        assert_eq!(focus.row(9), 5, "and not lost by having been");
    }

    #[test]
    fn left_and_right_move_between_the_channels_and_the_history() {
        let mut focus = SavesFocus::opening();
        assert!(focus.step(Direction::Right, 4));
        assert_eq!(focus.level, Level::History);
        assert!(!focus.step(Direction::Right, 4), "already there");
        assert!(focus.step(Direction::Left, 3));
        assert_eq!(focus.level, Level::Channels);
    }
}
