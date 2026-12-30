//! Adding games to Steam and removing them again.

use super::*;
use crate::ui::picker::Row;

impl App {
    /// Add to Steam on a game's page: in when it is out, out when it is in.
    pub(super) fn press_steam(&mut self, tile: i64) -> Task<Message> {
        let builds = self.builds_of(tile);
        let host = self.host().to_string();
        let added: Vec<i64> = builds.iter().copied().filter(|id| self.steam_bindings.get(&host, *id).is_some()).collect();
        if !added.is_empty() {
            return self.ask_steam(added, false);
        }
        // The build to start: the one on this device — the first, when several are.
        let Some(build) = self.downloads.installed_builds(builds.iter().copied()).first().map(|i| i.rom_id) else {
            return Task::none();
        };
        self.ask_steam(vec![build], true)
    }

    /// Every downloaded game into Steam at once — one restart of Steam for all of them. Those in it
    /// already go in again, which brings their art up to date.
    pub(super) fn add_all_to_steam(&mut self) -> Task<Message> {
        let mut games = self.downloads.record_ids();
        if games.is_empty() {
            self.say("Nothing is downloaded yet, so there is nothing to add to Steam.".into());
            return Task::none();
        }
        games.sort_unstable();
        self.ask_steam(games, true)
    }

    /// Change Steam's library — first asking to close Steam, when it is running, since it rewrites
    /// its shortcuts as it closes and would undo the change otherwise. Never in Game Mode, where
    /// closing Steam ends the session this runs in.
    pub(super) fn ask_steam(&mut self, games: Vec<i64>, add: bool) -> Task<Message> {
        if crate::steam::Steam::find().is_none() {
            self.say("No Steam found on this device.".into());
            return Task::none();
        }
        if crate::steam::game_mode() {
            self.say(
                "Steam can't take a change to its library while Game Mode runs it. Do it from Desktop Mode, \
                 and it's in Game Mode from then on."
                    .into(),
            );
            return Task::none();
        }
        if !crate::steam::running() {
            return self.change_steam(&games, add, false);
        }
        let what = match games.as_slice() {
            [rom_id] => format!("\"{}\"", self.title_of(*rom_id)),
            many => format!("{} games", many.len()),
        };
        self.pick = Some(PendingPick {
            picker: crate::ui::picker::Picker {
                title: if !add {
                    format!("Take {what} out of Steam?")
                } else if games.iter().all(|id| self.steam_bindings.get(self.host(), *id).is_some()) {
                    format!("Refresh {what} in Steam?")
                } else {
                    format!("Add {what} to Steam?")
                },
                note: "Steam keeps its library in memory and writes it out as it closes, so it has to close for this — \
                       it opens again straight after."
                    .into(),
                rows: vec![Row::new("Close Steam and go on", "It opens again by itself"), Row::new("Not now", "Steam stays as it is")],
                cursor: 0,
            },
            then: Then::Steam { games, add },
        });
        Task::none()
    }

    /// Put `games` into Steam's library with their art, or take them out — closing Steam first and
    /// opening it again after, when `restart`.
    pub(super) fn change_steam(&mut self, games: &[i64], add: bool, restart: bool) -> Task<Message> {
        let Some(steam) = crate::steam::Steam::find() else { return Task::none() };
        let host = self.host().to_string();
        if !add {
            let ids: Vec<(i64, u32)> = games.iter().filter_map(|id| Some((*id, self.steam_bindings.get(&host, *id)?))).collect();
            self.say("Taking it out of Steam…".into());
            return Task::perform(
                async move {
                    let appids: Vec<u32> = ids.iter().map(|(_, a)| *a).collect();
                    let result = off_thread(move || {
                        if restart {
                            steam.shut_down()?;
                        }
                        let result = crate::steam::remove(&steam, &appids);
                        if restart {
                            steam.start();
                        }
                        result.map(|()| crate::steam::Gaps::default())
                    })
                    .await
                    .and_then(|done| done);
                    (ids, result)
                },
                move |(games, result)| Message::SteamChanged { add: false, games, restarted: restart, result },
            );
        }
        let Some(deckhand) = crate::steam::deckhand_path() else {
            self.say("Deckhand could not tell where it runs from, so there is nothing for Steam to start.".into());
            return Task::none();
        };
        // What each shortcut is, and where its art is — read here, fetched off the UI thread.
        let wanted: Vec<(i64, crate::steam::Shortcut, [Option<String>; 4])> = games
            .iter()
            .filter_map(|id| {
                let installed = self.downloads.installed(*id)?;
                let game = self.game_of(*id);
                let system = self.library.system_name(&installed.system_id);
                let art = [
                    game.and_then(|g| g.cover_url.clone()),
                    game.and_then(|g| g.marquee_path.as_deref()).map(|p| self.asset_url(p)),
                    game.and_then(|g| g.logo_path.as_deref()).map(|p| self.asset_url(p)),
                    game.and_then(|g| g.screenshots.first().cloned()),
                ];
                // Under the game's name — but a version's own for a version, or the two would be one
                // shortcut to Steam, which goes by the name.
                let title = if downloads::patched::is_version(*id) { installed.name() } else { installed.title.clone() };
                Some((*id, crate::steam::Shortcut::for_game(&deckhand, *id, &title, system), art))
            })
            .collect();
        // The ids these games are in Steam under now — the same as they are about to get, unless a
        // title changed or Deckhand moved, in which case the old shortcut goes.
        let stale: Vec<u32> = wanted.iter().filter_map(|(id, ..)| self.steam_bindings.get(&host, *id)).collect();
        let (client, connection) = (self.client.clone(), self.settings.connection.clone());
        self.say("Adding to Steam…".into());
        Task::perform(
            async move {
                let mut games = Vec::new();
                let mut ids = Vec::new();
                for (rom_id, shortcut, [cover, banner, logo, screenshot]) in wanted {
                    let fetch = |url: Option<String>| {
                        let (client, connection) = (client.clone(), connection.clone());
                        async move {
                            let (url, connection) = (url?, connection?);
                            client.fetch_asset(&connection, &url).await.ok()
                        }
                    };
                    let art = crate::steam::Art {
                        cover: fetch(cover).await,
                        banner: fetch(banner).await,
                        logo: fetch(logo).await,
                        screenshot: fetch(screenshot).await,
                    };
                    ids.push((rom_id, shortcut.appid()));
                    games.push((shortcut, art));
                }
                let result = off_thread(move || {
                    if restart {
                        steam.shut_down()?;
                    }
                    let result = crate::steam::add(&steam, &games, &stale);
                    if restart {
                        steam.start();
                    }
                    result
                })
                .await
                .and_then(|done| done);
                (ids, result)
            },
            move |(games, result)| Message::SteamChanged { add: true, games, restarted: restart, result },
        )
    }

    /// Games put in Steam's library or taken out of it, and how that went.
    pub(super) fn steam_changed(&mut self, add: bool, games: Vec<(i64, u32)>, restarted: bool, result: Result<crate::steam::Gaps, String>) -> Task<Message> {
        match result {
            Ok(gaps) => {
                let host = self.host().to_string();
                for (rom_id, appid) in &games {
                    if add {
                        self.steam_bindings.bind(&host, *rom_id, *appid);
                    } else {
                        self.steam_bindings.unbind(&host, *rom_id);
                    }
                }
                if self.writes_settings {
                    self.steam_bindings.save();
                }
                let what = match games.as_slice() {
                    [(rom_id, _)] => format!("\"{}\" is", self.title_of(*rom_id)),
                    many => format!("{} games are", many.len()),
                };
                let restart = if restarted { " Steam is starting again." } else { "" };
                self.say(if add {
                    let gaps = gaps.sentence(games.len()).map(|s| format!(" {s}")).unwrap_or_default();
                    format!("{what} in Steam's library, with RomM's art, and start through Deckhand.{gaps}{restart}")
                } else {
                    format!("{what} out of Steam's library.{restart}")
                });
            }
            Err(why) => self.say(format!("Steam's library was not changed: {why}")),
        }
        Task::none()
    }
}
