//! A game's main version: which of its builds stands for it — the one its tile and its page are of,
//! and the one Download and Play name first.
//!
//! RomM keeps the choice, for this user, so it holds on every device and in the web app. Until one is
//! made there, RomM picks: a finished release over a beta, then the region it is set to prefer.

use super::*;
use crate::downloads::choice::Version;
use crate::romm::models::Rom;

impl App {
    /// Main version on the game's page: the picker of its builds, on the one that stands for it now.
    pub(super) fn ask_main_version(&mut self, rom_id: i64) -> Task<Message> {
        if self.settings.connection.is_none() {
            self.say("Not paired with a RomM server, which is what keeps a game's main version.".into());
            return Task::none();
        }
        let Some(game) = self.game_of(rom_id) else { return Task::none() };
        let (tile, title) = (game.rom_id, game.title.clone());
        let versions = downloads::choice::versions(game);
        let rows = versions
            .iter()
            .map(|version| crate::ui::picker::Row {
                label: version.label.clone(),
                detail: version.name.clone(),
                aside: if self.downloads.installed(version.rom_id).is_some() { "On this device".into() } else { String::new() },
                mark: (version.rom_id == tile).then(|| "main version".to_string()),
            })
            .collect();
        self.pick = Some(PendingPick {
            picker: crate::ui::picker::Picker {
                title: format!("Main version of “{title}”"),
                note: "The one that stands for the game: its cover and its page, and what Download and Play name first. \
                       RomM keeps the choice, so it is the same on every device. Nothing here is downloaded or removed."
                    .into(),
                rows,
                cursor: 0,
            },
            then: Then::MainVersion { versions },
        });
        crate::ui::picker::scroll_to(0)
    }

    /// Tell RomM which version is the main one, and read the game as RomM shows it by that version.
    pub(super) fn set_main_version(&mut self, version: Version) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        let client = self.client.clone();
        let id = version.rom_id;
        Task::perform(
            async move {
                client.set_main_version(&connection, id).await.map_err(|e| match e.status {
                    403 => "RomM has not let this device change that. Sign out and pair it again to choose from here".to_string(),
                    _ => e.to_string(),
                })?;
                // Chosen whatever comes of this: unread, the library's own read shows it.
                Ok(client.fetch_rom(&connection, id).await.ok().map(Box::new))
            },
            move |result| Message::MainVersionSet { version: version.clone(), result },
        )
    }

    /// RomM's answer to a main version being chosen: the game under its new tile, everywhere it is
    /// shown — or why not.
    pub(super) fn main_version_set(&mut self, version: Version, result: Result<Option<Box<Rom>>, String>) -> Task<Message> {
        let Some(old) = self.library.game_of_build(version.rom_id).cloned() else { return Task::none() };
        let rom = match result {
            Ok(rom) => rom,
            Err(why) => {
                self.say(format!("\"{}\" keeps its main version: {}.", old.title, why.trim_end_matches('.')));
                return Task::none();
            }
        };
        self.say(format!("{} is the main version of \"{}\" now.", version.label, old.title));
        if old.rom_id == version.rom_id {
            return Task::none();
        }
        // A library read asked for before this would bring the old tile back.
        self.version_edits += 1;
        let mut then = Vec::new();
        if let Some(rom) = rom {
            // Played as any build of it, which RomM says of each rom alone.
            let played = old.last_played.iter().map(|at| (old.rom_id, at.clone())).collect();
            let mut game = Game::from_rom(&rom, &old.system_id, self.host(), &played);
            game.adopt_builds(&old);
            self.library = Arc::new(self.library.with_tile(old.rom_id, game));
            self.match_downloads();
            self.rebuild_collections();
            self.rebuild_shelves();
            then.push(self.follow_tiles());
        }
        // Which builds go together is RomM's to say, by each one's own matches: the system is read
        // again to hear it, which a count that has not moved would not bring about — nor on the next
        // start, should this read come to nothing.
        self.system_counts.remove(&old.system_id);
        then.push(self.write_library_cache());
        then.push(self.sync_library());
        Task::batch(then)
    }

    /// Keep the page on screen, and those behind it, on their game when it has come under another
    /// tile — its main version changed, here or in RomM. What was known of it is asked again, since
    /// it is kept by the tile.
    pub(super) fn follow_tiles(&mut self) -> Task<Message> {
        let library = Arc::clone(&self.library);
        let Screen::Browsing(route) = &mut self.screen else { return Task::none() };
        if !route.follow(&library) {
            return Task::none();
        }
        let (rom_id, behind) = match route {
            Route::Detail { rom_id, from } | Route::Saves { rom_id, from } => (*rom_id, from.as_ref().clone()),
            _ => return Task::none(),
        };
        // The grid behind it goes by title, which another version may spell another way.
        if let Route::Browse { scope } = &behind {
            let at = self.scope_view(scope).0.position_of(rom_id);
            if let Some(at) = at {
                let (_, packing) = self.layout(scope);
                self.browse_focus.focus_index(at, &packing);
            }
        }
        Task::batch([
            self.load_saves(rom_id),
            self.load_achievements(rom_id),
            self.load_files(rom_id),
            self.load_similar(rom_id),
            self.fetch_art(),
        ])
    }
}

impl Route {
    /// Bring every page this route names onto its game's tile in `library`. Whether any had moved.
    fn follow(&mut self, library: &Library) -> bool {
        match self {
            Route::Detail { rom_id, from } | Route::Saves { rom_id, from } => {
                let behind = from.follow(library);
                match library.game_of_build(*rom_id) {
                    Some(game) if game.rom_id != *rom_id => {
                        *rom_id = game.rom_id;
                        true
                    }
                    _ => behind,
                }
            }
            Route::Search { from } | Route::Sync { from } => from.follow(library),
            _ => false,
        }
    }
}
