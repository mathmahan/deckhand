//! Finding something to play: a game picked at random, RomM's picks for this user, and the games
//! like the one whose page is open.

use super::*;
use crate::library::Pick;

/// One of `games` picked by `roll`, any number at all, and never the one picked `last` while there
/// is another.
fn picked(mut games: Vec<i64>, last: Option<i64>, roll: u64) -> Option<i64> {
    if games.len() > 1 {
        games.retain(|id| Some(*id) != last);
    }
    let at = roll.checked_rem(games.len() as u64)?;
    games.get(at as usize).copied()
}

/// A number nobody can guess, from the keys the standard library seeds its hash maps with.
fn roll() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

#[derive(Default)]
pub(super) struct Discovery {
    /// What RomM would have this user play next, best first, as it last said: Home's *For you*. Empty
    /// until it has, and with a RomM from before it made picks.
    pub(super) for_you: Vec<crate::library::Pick>,
    /// The games RomM finds most like each game whose page has been opened, best first, by rom id.
    pub(super) similar: HashMap<i64, Vec<i64>>,
    /// The game last picked at random, which the next pick is not.
    last_random: Option<i64>,
}

impl App {
    /// Open the page of a game picked at random from what this page shows: on Home the whole library,
    /// on a system's or a collection's grid the games in it under the filter chosen, so that with
    /// *installed* on it is always one that can be played now.
    ///
    /// A game RomM has no file for is never picked unless it is on this device.
    pub(super) fn random_game(&mut self) -> Task<Message> {
        // A question on screen is answered first: the page would change under it.
        if self.pick.is_some() || self.entry.is_some() || self.conflict.is_some() || self.playback.handover.is_some() {
            return Task::none();
        }
        let games: Vec<&Game> = match &self.screen {
            Screen::Browsing(Route::Home) => self.library.all_games().iter().collect(),
            Screen::Browsing(Route::Browse { scope }) => self.scope_view(scope).0.games,
            _ => return Task::none(),
        };
        let installed = self.downloads.installed_ids();
        let playable = games.into_iter().filter(|g| !g.missing() || g.builds().any(|id| installed.contains(&id)));
        let Some(rom_id) = picked(playable.map(|g| g.rom_id).collect(), self.discovery.last_random, roll()) else {
            return Task::none();
        };
        self.discovery.last_random = Some(rom_id);
        self.chrome = None;
        self.update(Message::OpenDetail(rom_id))
    }

    /// Ask RomM what it would have this user play next — see [`Discovery::for_you`]. `refresh` once a game
    /// has just been played, which changes the answer.
    pub(super) fn load_for_you(&self, refresh: bool) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        let client = self.client.clone();
        Task::perform(
            async move { client.fetch_recommendations(&connection, refresh).await.map_err(|e| e.to_string()) },
            Message::ForYouLoaded,
        )
    }

    pub(super) fn for_you_loaded(&mut self, result: Result<Vec<Suggestion>, String>) -> Task<Message> {
        // A RomM from before it made picks answers that there is no such page, and one that cannot be
        // reached not at all. Either way the picks it made last stay, and with none there is no shelf.
        let Ok(picks) = result else { return Task::none() };
        self.discovery.for_you = picks.into_iter().map(|pick| Pick { rom_id: pick.rom.id, seed: pick.seed_rom_id, seed_name: pick.seed_rom_name }).collect();
        self.rebuild_shelves();
        // The shelf's covers are known now.
        self.fetch_art()
    }

    /// The game that had RomM pick the one in Home's spotlight, while the cursor is on its picks.
    pub(super) fn picked_because(&self) -> Option<&str> {
        let shelf = self.shelves.get(self.focus.shelf_pos()).filter(|shelf| shelf.id == crate::library::FOR_YOU)?;
        let game = shelf.games.get(self.focus.index_of(shelf))?;
        let pick = self.discovery.for_you.iter().find(|pick| self.library.game_of_build(pick.rom_id).is_some_and(|g| g.rom_id == game.rom_id))?;
        // By the name it has here, which is the one the player knows it by.
        match pick.seed.and_then(|id| self.library.game_of_build(id)) {
            Some(seed) => Some(&seed.title),
            None => pick.seed_name.as_deref(),
        }
    }

    /// Ask RomM which of its games are like this one, unless it has said already: they follow from
    /// what the games are, not from what is done with them.
    pub(super) fn load_similar(&self, rom_id: i64) -> Task<Message> {
        if self.discovery.similar.contains_key(&rom_id) {
            return Task::none();
        }
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        let client = self.client.clone();
        Task::perform(
            async move {
                let similar = client.fetch_similar(&connection, rom_id).await.map_err(|e| e.to_string())?;
                Ok(similar.into_iter().map(|one| one.rom.id).collect())
            },
            move |result| Message::SimilarLoaded(rom_id, result),
        )
    }

    pub(super) fn similar_loaded(&mut self, rom_id: i64, result: Result<Vec<i64>, String>) -> Task<Message> {
        // Not answered, the page goes without them, and asks again when it is next opened.
        let Ok(similar) = result else { return Task::none() };
        self.discovery.similar.insert(rom_id, similar);
        // Their covers are known now, so the page can ask for them.
        if matches!(&self.screen, Screen::Browsing(Route::Detail { rom_id: open, .. }) if *open == rom_id) {
            self.fetch_art()
        } else {
            Task::none()
        }
    }

    /// The games like this one that are in the library, best first.
    pub(super) fn similar_games(&self, rom_id: i64) -> Vec<&Game> {
        let ids = self.discovery.similar.get(&rom_id).map(Vec::as_slice).unwrap_or_default();
        crate::library::tiles(&self.library, ids.iter().copied()).into_iter().filter(|game| game.rom_id != rom_id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pick_is_one_of_the_games_and_never_the_last_one_while_there_is_another() {
        for roll in 0..50 {
            let game = picked(vec![1, 2, 3], Some(2), roll).unwrap();
            assert!([1, 3].contains(&game), "{roll} picked {game}");
        }
        let all: std::collections::HashSet<_> = (0..50).filter_map(|roll| picked(vec![1, 2, 3], None, roll)).collect();
        assert_eq!(all.len(), 3, "every game can be picked");
        assert_eq!(picked(vec![2], Some(2), 7), Some(2), "the only game there is");
        assert_eq!(picked(Vec::new(), None, 7), None);
    }

    #[test]
    fn no_two_rolls_are_the_same() {
        let rolls: std::collections::HashSet<u64> = (0..100).map(|_| roll()).collect();
        assert_eq!(rolls.len(), 100);
    }
}
