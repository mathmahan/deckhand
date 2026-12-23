//! Collections, and what Browse shows.

use super::*;
use crate::ui::picker::Row;

impl App {
    /// Open a system's or a collection's grid.
    pub(super) fn open_scope(&mut self, scope: Scope) -> Task<Message> {
        // Entering puts the cursor on the first tile rather than wherever the last grid's cursor
        // happened to be — a position in one set of games means nothing in another.
        self.browse_focus = Default::default();
        // The list's cursor rests on the open place, so stepping into the list starts from where
        // you are — and the list scrolls to show it, whichever way you got here.
        let index = self.places(&scope).iter().position(|p| p.scope == scope).unwrap_or(0);
        self.browse_focus.system = index;
        self.screen = Screen::Browsing(Route::Browse { scope });
        Task::batch([self.scroll_page_to_top(), reveal_system_row(index)])
    }

    /// The list down Browse's left edge for a scope: every system beside a system's grid; beside a
    /// collection's, the other collections of its kind.
    pub(super) fn places(&self, scope: &Scope) -> Vec<crate::ui::browse::Place> {
        use crate::ui::browse::Place;
        match scope {
            Scope::System(_) => self
                .library
                .systems
                .iter()
                .map(|s| Place {
                    scope: Scope::System(s.id.clone()),
                    name: s.name.clone(),
                    count: self.library.games_for(&s.id).len(),
                    logo: Some(self.platform_logo(&s.id)),
                })
                .collect(),
            Scope::Collection(key) => match self.all_collections.get(key) {
                Some(open) => self
                    .all_collections
                    .of_kind(open.kind)
                    .map(|c| Place { scope: Scope::Collection(c.key.clone()), name: c.name.clone(), count: c.members.len(), logo: None })
                    .collect(),
                None => Vec::new(),
            },
        }
    }

    /// Whether the Library has the room for its spotlight — see [`crate::ui::browse::HERO_BELOW`].
    pub(super) fn library_hero_fits(&self) -> bool {
        self.content_height - crate::ui::tab_bar::TAB_BAR_HEIGHT >= crate::ui::browse::HERO_BELOW
    }

    /// The games the Library's spotlight draws from: the one under the grid's cursor first, then
    /// the ones either side of it, whose pictures are fetched ahead as Home's neighbours' are. None
    /// off the Library, in a window too short for the spotlight, and for an empty grid.
    pub(super) fn library_spotlit(&self) -> Vec<&Game> {
        let Screen::Browsing(Route::Browse { scope }) = &self.screen else { return Vec::new() };
        if !self.library_hero_fits() {
            return Vec::new();
        }
        // From the kept view, not a fresh one: this is asked several times a frame.
        let entry = self.browse_entry(scope);
        let at = self.browse_focus.index();
        [Some(at), at.checked_sub(1), Some(at + 1)]
            .into_iter()
            .flatten()
            .filter_map(|i| entry.games.get(i))
            .map(|&index| self.library.at(index))
            .collect()
    }

    /// RomM's icon for a platform — the one its own interface shows beside the name.
    pub(super) fn platform_logo(&self, slug: &str) -> String {
        self.asset_url(&format!("/assets/platforms/{slug}.ico"))
    }

    /// The Collections page's current kind's cards: its collections, or under favourites the games.
    pub(super) fn collection_cards(&self) -> Vec<crate::ui::collections::Card<'_>> {
        use crate::pages::collections::Kind;
        use crate::ui::collections::Card;
        match self.all_collections.kinds().get(self.collections_focus.kind) {
            Some(Kind::Favourites) => self
                .all_collections
                .favourites()
                .iter()
                .filter_map(|id| self.library.game(*id))
                .map(|game| Card {
                    name: &game.title,
                    note: self.library.system_name(&game.system_id).to_string(),
                    cover_url: game.cover_url.as_deref(),
                    open: Message::OpenDetail(game.rom_id),
                })
                .collect(),
            Some(kind) => self
                .all_collections
                .of_kind(*kind)
                .map(|c| Card {
                    name: &c.name,
                    note: crate::ui::collections::games(c.members.len()),
                    cover_url: c.cover_url.as_deref(),
                    open: Message::OpenCollection(c.key.clone()),
                })
                .collect(),
            None => Vec::new(),
        }
    }

    /// What the Collections page says under its heading about the smart and generated collections.
    pub(super) fn collections_note(&self) -> Option<String> {
        match (&self.collection_sources, &self.settings.connection) {
            (_, None) => None,
            (None, Some(_)) => Some("Asking RomM for its smart and generated collections…".into()),
            (Some(Err(why)), Some(_)) => Some(format!("Couldn't read RomM's smart and generated collections: {why}")),
            (Some(Ok(_)), Some(_)) => None,
        }
    }

    /// Resolve every collection against the library again — after it, a collection, or a favourite
    /// changed.
    pub(super) fn rebuild_collections(&mut self) {
        let showing = self.all_collections.kinds().get(self.collections_focus.kind).copied();
        let built = {
            let (smart, generated) = match &self.collection_sources {
                Some(Ok((smart, generated))) => (smart.as_slice(), generated.as_slice()),
                _ => (&[][..], &[][..]),
            };
            crate::pages::collections::Collections::build(&self.library, &self.favourites, &self.collections, smart, generated)
        };
        self.all_collections = built;
        // The cursor stays on its kind, which moves along when favourites come or go ahead of it. A
        // kind that is gone takes it to the one now in its place, or the last there is.
        let kinds = self.all_collections.kinds();
        match showing.and_then(|kind| kinds.iter().position(|k| *k == kind)) {
            Some(index) => {
                self.collections_focus.kind = index;
                let cards = self.collection_cards().len();
                self.collections_focus.cards.clamp(cards);
            }
            None => self.collections_focus.show(self.collections_focus.kind.min(kinds.len().saturating_sub(1))),
        }
    }

    /// Ask RomM for the player's own collections again — see [`crate::pages::collections::load_own`].
    pub(super) fn refresh_own_collections(&self) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        let (client, edits) = (self.client.clone(), self.favourite_edits);
        Task::perform(crate::pages::collections::load_own(client, connection), move |result| Message::OwnCollectionsLoaded { edits, result })
    }

    /// Ask RomM for its smart and generated collections, unless it has already answered. The
    /// player's own come with the library.
    pub(super) fn load_collections(&self) -> Task<Message> {
        if matches!(self.collection_sources, Some(Ok(_))) {
            return Task::none();
        }
        self.fetch_collections()
    }

    /// Ask RomM for its smart and generated collections, whatever it said last time — and keep the
    /// answer for the next launch, which opens the Collections page on it while asking again.
    pub(super) fn fetch_collections(&self) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        let client = self.client.clone();
        Task::perform(
            async move {
                let host = connection.host.clone();
                let sources = crate::pages::collections::load(client, connection).await?;
                // A megabyte of JSON on the reference server: written off the UI thread, and handed
                // back once it is.
                off_thread(move || {
                    cache::save_sources(&host, &sources.0, &sources.1);
                    sources
                })
                .await
            },
            Message::CollectionsLoaded,
        )
    }

    /// Ask RomM for a game's save channels — its own rom's and every sibling build's.
    pub(super) fn load_saves(&self, rom_id: i64) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else {
            // Said rather than left loading forever — fixture mode has no server to ask.
            return Task::done(Message::SavesLoaded(rom_id, Err("not paired with a RomM server".into())));
        };
        let Some(game) = self.library.game(rom_id) else { return Task::none() };
        let mut builds = game.file_stems.clone();
        if !builds.iter().any(|(id, _)| *id == rom_id) {
            builds.push((rom_id, game.title.clone()));
        }
        builds.sort_unstable();
        builds.dedup_by_key(|(id, _)| *id);
        let client = self.client.clone();
        Task::perform(
            async move { crate::sync::game_saves::load(client, connection, Settings::config_dir(), builds).await },
            move |result| Message::SavesLoaded(rom_id, result.map(Arc::new)),
        )
    }

    /// Ask RomM for one channel's history, unless it is already held. `before` continues from the
    /// last snapshot of the page before.
    pub(super) fn load_history(&self, channel_id: String, before: Option<i64>) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else {
            return Task::done(Message::HistoryLoaded(channel_id, Err("not paired with a RomM server".into())));
        };
        let client = self.client.clone();
        let id = channel_id.clone();
        Task::perform(
            async move { crate::sync::game_saves::history(client, connection, id, before).await },
            move |result| Message::HistoryLoaded(channel_id, result.map(Arc::new)),
        )
    }

    /// Ask RomM for a game's RetroAchievements list, and for which of them this user has earned —
    /// each time the page opens, since earning is what happens between two visits. Only for a game
    /// that has any.
    pub(super) fn load_achievements(&self, rom_id: i64) -> Task<Message> {
        let Some(game) = self.library.game(rom_id).filter(|g| g.achievements > 0) else {
            return Task::none();
        };
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        let (client, ra_id) = (self.client.clone(), game.ra_id);
        Task::perform(
            async move {
                // Both at once: the list is the page's, the user's record only marks it up — so a
                // record that cannot be read leaves the list as it is.
                let (detail, user) = futures::join!(client.fetch_rom_detail(&connection, rom_id), client.fetch_current_user(&connection));
                let detail = detail.map_err(|e| e.to_string())?;
                let list = detail.merged_ra_metadata.map(|ra| ra.achievements).unwrap_or_default();
                Ok(Arc::new(crate::library::achievements::GameAchievements::new(list, user.ok().as_ref(), ra_id)))
            },
            move |result| Message::AchievementsLoaded(rom_id, result),
        )
    }

    /// Make a game a favourite in RomM, or not: in its favourites collection when it is out, every
    /// build of it out when it is in — RomM's web app can favourite a build the tile stands for.
    ///
    /// Shown at once and sent behind it, as RomM's own heart does: a press that waits on the server
    /// reads as a press that did nothing. RomM's answer is the collection as it then is, which is
    /// taken as the truth; a refusal puts the game back the way it was and says why. An account with
    /// no favourites collection yet gets one, as RomM's web app makes it.
    pub(super) fn toggle_favourite(&mut self, tile: i64) -> Task<Message> {
        if self.favouriting.contains(&tile) {
            return Task::none();
        }
        let builds = self.builds_of(tile);
        let adding = !builds.iter().any(|id| self.favourites.contains(id));
        let ids: Vec<i64> = if adding { vec![tile] } else { builds.into_iter().filter(|id| self.favourites.contains(id)).collect() };
        for id in &ids {
            if adding {
                self.favourites.insert(*id);
            } else {
                self.favourites.remove(id);
            }
        }
        self.favourite_edits += 1;
        self.rebuild_collections();
        // Fixture mode: nobody to tell.
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        self.favouriting.insert(tile);
        let collection = self.collections.iter().find(|c| c.is_favorite).map(|c| c.id);
        let client = self.client.clone();
        let sent = ids.clone();
        // A device paired by QR before favourites came to this app was never granted the right to
        // change collections, and RomM's 403 alone reads as a revoked token.
        let why = |e: ApiError| match e.status {
            403 => "RomM has not let this device change collections. Sign out and pair it again to favourite from here.".to_string(),
            _ => e.to_string(),
        };
        Task::perform(
            async move {
                let collection = match collection {
                    Some(id) => id,
                    None => client.create_favourites(&connection).await.map_err(why)?.id,
                };
                let answer = if adding {
                    client.add_to_collection(&connection, collection, &sent).await
                } else {
                    client.remove_from_collection(&connection, collection, &sent).await
                };
                answer.map_err(why)
            },
            move |result| Message::FavouriteChanged { tile, adding, ids: ids.clone(), result },
        )
    }

    /// What this user has earned of every game's achievements, for the spotlight: one read of their
    /// record in RomM, which carries the progress of the RetroAchievements account linked to it.
    /// None for a user with no account linked — there is nothing to earn with.
    pub(super) fn load_awarded(&self) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        let client = self.client.clone();
        Task::perform(
            async move {
                let user = client.fetch_current_user(&connection).await.map_err(|e| e.to_string())?;
                let linked = user.ra_username.as_deref().is_some_and(|name| !name.trim().is_empty());
                Ok(linked.then(|| {
                    user.ra_progression
                        .map(|progress| progress.results)
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|game| Some((game.rom_ra_id?, usize::try_from(game.num_awarded?).ok()?)))
                        .collect()
                }))
            },
            Message::AwardedLoaded,
        )
    }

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

    /// A or Enter on a row of the Saves page. On a channel it opens that channel's history; on a
    /// snapshot it offers to put that moment back on this device.
    pub(super) fn press_save(&mut self, tile: i64) -> Task<Message> {
        use crate::sync::game_saves::Level;
        let Some(Ok(channels)) = self.game_saves.get(&tile) else { return Task::none() };
        if self.saves_focus.level == Level::Channels {
            let row = self.saves_focus.row(channels.channels.len());
            return self.update(Message::SavesChannel(row));
        }
        let Some(channel) = channels.get(self.saves_focus.channel(channels.channels.len())) else { return Task::none() };
        let Some(Ok(history)) = self.channel_history.get(&channel.id) else { return Task::none() };
        let rows = history.snapshots.len();
        let Some(snapshot) = history.snapshots.get(self.saves_focus.row(rows)).cloned() else { return Task::none() };
        if let Some(device) = channels.device_id.as_deref()
            && snapshot.held_by_device(device)
        {
            self.say("This is the save this device is playing from already.".into());
            return Task::none();
        }
        if let Some(why) = self.restore_refused(tile, channel, &snapshot) {
            self.say(why);
            return Task::none();
        }
        let build = self.build_of(tile, channel, &snapshot);
        let when = crate::ui::saves::when(snapshot.created_at.as_deref());
        let holds = crate::ui::saves::holds(&snapshot);
        self.pick = Some(PendingPick {
            picker: crate::ui::picker::Picker {
                title: "Go back to this save?".into(),
                note: format!(
                    "{holds}, from {when}. What's on this device goes to save-backups first; then this save takes its \
                     place and becomes the one this device plays from. RomM keeps everything that came after it, so the way \
                     back is still there.",
                ),
                rows: vec![
                    Row::new("Go back to it", "Play on from this save"),
                    Row::new("Stay where I am", "Change nothing"),
                ],
                // The safe answer first under the cursor: this replaces progress.
                cursor: 1,
            },
            then: Then::Restore { tile, build, snapshot: Box::new(snapshot) },
        });
        Task::none()
    }

    /// Start a playthrough of this game, from the save on this device: ask what to call it.
    ///
    /// The save here becomes its first moment, and this device moves to it. The playthrough it is
    /// on keeps every moment it had on RomM, so this adds a line rather than leaving one behind.
    pub(super) fn ask_new_playthrough(&mut self, tile: i64) -> Task<Message> {
        if self.settings.connection.is_none() {
            self.say("Not paired with a RomM server.".into());
            return Task::none();
        }
        // Each build plays on in its own, so which one is starting over has to be said.
        let builds: Vec<(i64, String)> =
            self.downloads.installed_builds(self.builds_of(tile)).iter().map(|i| (i.rom_id, i.name())).collect();
        match builds.as_slice() {
            [] => {
                self.say(format!("\"{}\" isn't on this device, so there's nothing here to start a playthrough on.", self.title_of(tile)));
                Task::none()
            }
            [(build, _)] => self.name_new_playthrough(*build),
            _ => {
                self.pick = Some(PendingPick {
                    picker: crate::ui::picker::Picker {
                        title: "A new playthrough of which one?".into(),
                        note: "More than one build of it is on this device. Each keeps playthroughs of its own.".into(),
                        rows: builds.iter().map(|(_, name)| Row::new(name.clone(), "")).collect(),
                        cursor: 0,
                    },
                    then: Then::PlaythroughOf { builds: builds.into_iter().map(|(id, _)| id).collect() },
                });
                Task::none()
            }
        }
    }

    /// Ask what to call the playthrough being started of `build`.
    pub(super) fn name_new_playthrough(&mut self, build: i64) -> Task<Message> {
        let title = self.downloads.installed(build).map_or_else(|| self.title_of(build), downloads::Installed::name);
        self.entry = Some(PendingEntry {
            entry: crate::ui::entry::Entry::new(
                "Name the new playthrough",
                format!(
                    "Name it, then say whether it carries on from the save \"{title}\" has here or starts with nothing. \
                     Either way, this device plays on in it from now on, and the playthrough it is on now keeps \
                     everything it holds on RomM."
                ),
                "",
            ),
            purpose: Typing::NewPlaythrough(build),
        });
        Task::none()
    }

    /// Named, and now asked how it starts: carrying on from the save here, or with nothing.
    ///
    /// Asked rather than guessed, because the two are opposite answers to the same wish. Carrying
    /// on is a second line from where the player is — a different route through a game they are in
    /// the middle of. Starting with nothing is playing it again from the beginning. Nothing on
    /// either side says which was meant.
    pub(super) fn ask_how_it_starts(&mut self, build: i64, label: String) -> Task<Message> {
        let title = self.downloads.installed(build).map_or_else(|| self.title_of(build), downloads::Installed::name);
        self.pick = Some(PendingPick {
            picker: crate::ui::picker::Picker {
                title: format!("How does \"{label}\" start?"),
                note: format!("Either way, \"{title}\" keeps every save of the playthrough it is on now."),
                rows: vec![
                    crate::ui::picker::Row::new("From the save here", "Its first save is the one this device has now"),
                    crate::ui::picker::Row::new(
                        "With nothing",
                        "This device's save and save states are set aside, so the game starts over",
                    ),
                    crate::ui::picker::Row::new("Not now", "Start no playthrough"),
                ],
                cursor: 0,
            },
            then: Then::StartPlaythrough { build, label },
        });
        Task::none()
    }

    /// Make the playthrough and move this device to it — see [`crate::sync::channels::begin`].
    pub(super) fn start_playthrough(&mut self, build: i64, label: String, from: crate::sync::channels::Start) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else {
            self.say("Not paired with a RomM server.".into());
            return Task::none();
        };
        let Some(installed) = self.downloads.installed(build).cloned() else {
            self.say(format!("\"{}\" isn't on this device, so there's nothing here to start a playthrough on.", self.title_of(build)));
            return Task::none();
        };
        let tile = self.game_of(build).map_or(build, |g| g.rom_id);
        let (client, settings, store) = (self.client.clone(), self.settings.clone(), Settings::config_dir());
        self.say(format!("Starting \"{label}\"…"));
        Task::perform(
            async move {
                // Both read config files and ES-DE's tables: off the UI thread.
                let (install, plan) = off_thread(move || {
                    (crate::sync::retroarch::locate(settings.retroarch_config.as_deref()), crate::emulators::Plan::new(&settings, &installed))
                })
                .await?;
                crate::sync::start_playthrough(&client, &connection, install.as_ref().map_err(String::as_str), &store, &plan, &label, from).await
            },
            move |result| Message::PlaythroughStarted(tile, from, result),
        )
    }

    /// X on a playthrough: play on in that one instead of the one this device is on.
    ///
    /// Switching is a restore of the playthrough's newest moment, not a note of which one is meant.
    /// A device pointed at a playthrough while still holding another's save is a device whose next
    /// sync either sends that save into a playthrough it was never part of, or finds both sides
    /// changed and asks the player to settle two saves that were never alternatives. So the files
    /// move with the choice, through the same path a moment of history is restored by, which keeps
    /// what it replaces and records the playthrough as this device's.
    ///
    /// What cannot be switched to is said rather than offered: a playthrough of someone else's, a
    /// hardcore run, and one with nothing in it yet — which a sync would push this device's save
    /// into, making a branch of this playthrough rather than a move to that one.
    pub(super) fn switch_playthrough(&mut self, tile: i64) -> Task<Message> {
        let Some(Ok(channels)) = self.game_saves.get(&tile) else { return Task::none() };
        let Some(channel) = channels.get(self.saves_focus.channel(channels.channels.len())) else { return Task::none() };
        if channels.is_on(channel) {
            self.say(format!("\"{}\" is the playthrough this device is on already.", channel.label));
            return Task::none();
        }
        if let Some(why) = crate::sync::channels::untakeable_because(channel) {
            self.say(why);
            return Task::none();
        }
        let Some(current) = channel.current.clone() else {
            self.say(format!(
                "\"{}\" has nothing in it yet, so there is nothing to bring down. Playing on in it would send this \
                 device's save up as its first, which is a new playthrough rather than a move to that one.",
                channel.label
            ));
            return Task::none();
        };
        let (label, when) = (channel.label.clone(), crate::ui::saves::when(current.created_at.as_deref()));
        let build = self.build_of(tile, channel, &current);
        let holds = crate::ui::saves::holds(&current);
        if let Some(why) = self.restore_refused(tile, channel, &current) {
            self.say(why);
            return Task::none();
        }
        self.pick = Some(PendingPick {
            picker: crate::ui::picker::Picker {
                title: format!("Play on in \"{label}\"?"),
                note: format!(
                    "This device moves to that playthrough and plays on from where it stands: {holds}, from {when}. \
                     What's on this device goes to save-backups first, and the playthrough it is on now is left as it \
                     is on RomM, to come back to."
                ),
                rows: vec![
                    Row::new("Play on in it", "Bring it down and sync it from now on"),
                    Row::new("Stay where I am", "Change nothing"),
                ],
                // The safe answer first under the cursor: this replaces what is on the device.
                cursor: 1,
            },
            then: Then::Restore { tile, build, snapshot: Box::new(current) },
        });
        Task::none()
    }

    /// The build of `tile`'s game a snapshot of `channel` is a save of: a version of it, or the rom
    /// RomM has it under.
    fn build_of(&self, tile: i64, channel: &crate::romm::models::Channel, snapshot: &crate::romm::models::Snapshot) -> i64 {
        let version = self.game_saves.get(&tile).and_then(|saves| saves.as_ref().ok()).and_then(|saves| saves.version_of(channel));
        version.map_or(snapshot.rom_id.unwrap_or(tile), |version| version.id)
    }

    /// Why this snapshot cannot be put on the device — None when it can.
    ///
    /// Shared by going back to a moment and moving to another playthrough, which land in the same
    /// place: [`Self::restore_save`] writes a save where the game's emulator reads it, so there has
    /// to be something to write and somewhere to write it.
    fn restore_refused(&self, tile: i64, channel: &crate::romm::models::Channel, snapshot: &crate::romm::models::Snapshot) -> Option<String> {
        if snapshot.save.is_none() && snapshot.states.is_empty() {
            return Some("There is nothing in this save to put back.".into());
        }
        // Putting a moment of it back here records it as the playthrough this device is on, and a
        // sync passes over exactly these — so the device would be left pointing at a playthrough
        // nothing would sync it with, and its next save would have nowhere to go.
        if let Some(why) = crate::sync::channels::untakeable_because(channel) {
            return Some(why);
        }
        let build = self.build_of(tile, channel, snapshot);
        self.downloads.installed(build).is_none().then(|| {
            let version = self.game_saves.get(&tile).and_then(|saves| saves.as_ref().ok()).and_then(|saves| saves.version_of(channel));
            let name = match version {
                Some(version) => format!("{} — {}", self.title_of(tile), version.label),
                None => self.title_of(build),
            };
            format!("\"{name}\" isn't on this device. Restoring puts the save where its emulator reads it, so download it first.")
        })
    }

    /// X on a snapshot: pin it, or unpin one already pinned. A pin keeps a snapshot past its
    /// channel's retention, so it is how a moment worth coming back to is kept.
    pub(super) fn pin_snapshot(&mut self, tile: i64) -> Task<Message> {
        use crate::sync::game_saves::Level;
        let Some(connection) = self.settings.connection.clone() else {
            self.say("Not paired with a RomM server.".into());
            return Task::none();
        };
        if self.saves_focus.level == Level::Channels {
            return self.switch_playthrough(tile);
        }
        let Some(Ok(channels)) = self.game_saves.get(&tile) else { return Task::none() };
        let Some(channel) = channels.get(self.saves_focus.channel(channels.channels.len())) else { return Task::none() };
        let Some(Ok(history)) = self.channel_history.get(&channel.id) else { return Task::none() };
        let rows = history.snapshots.len();
        let Some(snapshot) = history.snapshots.get(self.saves_focus.row(rows)) else { return Task::none() };
        let (id, pinned) = (snapshot.id, !snapshot.is_pinned);
        let client = self.client.clone();
        self.say(if pinned { "Pinning it…".into() } else { "Unpinning it…".into() });
        Task::perform(
            async move { client.pin_snapshot(&connection, id, pinned).await.map(Box::new).map_err(|e| crate::sync::describe(&e)) },
            move |result| Message::SnapshotPinned(id, result),
        )
    }

    /// Put a snapshot of a channel's history back on this device — see [`crate::sync::channels::restore`].
    pub(super) fn restore_save(&mut self, tile: i64, build: i64, snapshot: crate::romm::models::Snapshot) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else {
            self.say("Not paired with a RomM server.".into());
            return Task::none();
        };
        let Some(channel_id) = snapshot.channel_id.clone() else {
            self.say("This save is in no playthrough, so there is none to go back to.".into());
            return Task::none();
        };
        let Some(installed) = self.downloads.installed(build).cloned() else { return Task::none() };
        let (client, settings, store) = (self.client.clone(), self.settings.clone(), Settings::config_dir());
        // Restoring out of the playthrough this device is on is a move to another one, not a step
        // back through this one's history — so it is not called going back.
        let moving = self.game_saves.get(&tile).and_then(|loaded| loaded.as_ref().ok()).is_some_and(|loaded| {
            loaded.channels.iter().find(|c| c.id == channel_id).and_then(|c| loaded.on_beside(c)).is_some_and(|on| on != channel_id)
        });
        self.say(if moving { "Moving to that playthrough…".into() } else { "Going back to that save…".to_string() });
        Task::perform(
            async move {
                // Both read config files and ES-DE's tables: off the UI thread.
                let (install, plan) = off_thread(move || {
                    (crate::sync::retroarch::locate(settings.retroarch_config.as_deref()), crate::emulators::Plan::new(&settings, &installed))
                })
                .await?;
                crate::sync::restore_snapshot(
                    &client,
                    &connection,
                    install.as_ref().map_err(String::as_str),
                    &store,
                    &plan,
                    &channel_id,
                    &snapshot,
                )
                .await
            },
            move |result| Message::SaveRestored(tile, result),
        )
    }

    /// How many rows the list the Saves page's cursor is in has.
    pub(super) fn saves_rows(&self, rom_id: i64) -> usize {
        use crate::sync::game_saves::Level;
        let Some(Ok(channels)) = self.game_saves.get(&rom_id) else { return 0 };
        match self.saves_focus.level {
            Level::Channels => channels.channels.len(),
            Level::History => self
                .open_channel(rom_id)
                .and_then(|id| self.channel_history.get(id))
                .and_then(|h| h.as_ref().ok())
                .map_or(0, |h| h.snapshots.len()),
        }
    }

    /// Ask for the page behind the open channel's history, once the cursor is near its end and
    /// RomM said there is one. A full page means there may be more behind it, so this is how a
    /// playthrough longer than one page is read — nothing asks for it until it is wanted.
    pub(super) fn more_history(&mut self, rom_id: i64) -> Task<Message> {
        use crate::sync::game_saves::Level;
        if self.saves_focus.level != Level::History {
            return Task::none();
        }
        let Some(channel_id) = self.open_channel(rom_id).map(str::to_string) else { return Task::none() };
        let Some(Ok(history)) = self.channel_history.get(&channel_id) else { return Task::none() };
        let rows = history.snapshots.len();
        // Within a few rows of the end, so the next page is there by the time it is reached.
        if !history.more || self.saves_focus.row(rows) + 3 < rows {
            return Task::none();
        }
        let Some(oldest) = history.snapshots.last().map(|s| s.id) else { return Task::none() };
        // Marked as asked before the request goes, or every step at the end would ask again.
        let mut held = (**history).clone();
        held.more = false;
        self.channel_history.insert(channel_id.clone(), Ok(Arc::new(held)));
        self.load_history(channel_id, Some(oldest))
    }

    /// The game whose Saves page is open, when one is.
    pub(super) fn saves_tile(&self) -> i64 {
        match &self.screen {
            Screen::Browsing(Route::Saves { rom_id, .. }) => *rom_id,
            _ => 0,
        }
    }

    /// The id of the channel the Saves page has open, when its channels are known.
    pub(super) fn open_channel(&self, rom_id: i64) -> Option<&str> {
        let Some(Ok(channels)) = self.game_saves.get(&rom_id) else { return None };
        channels.get(self.saves_focus.channel(channels.channels.len())).map(|c| c.id.as_str())
    }

    /// Register this install with RomM as a device, or check it still is — see [`crate::sync::device`].
    pub(super) fn ensure_device(&self) -> Task<Message> {
        let Some(mut connection) = self.settings.connection.clone() else { return Task::none() };
        let client = self.client.clone();
        Task::future(async move { crate::sync::device::ensure(&client, &mut connection).await })
            .and_then(|id| Task::done(Message::DeviceReady(id)))
    }

    /// Where ES-DE's hooks stand — it compares this binary with the hooks' copy, so off the UI thread.
    pub(super) fn read_hooks(&mut self) -> Task<Message> {
        self.hooks = None;
        Task::perform(
            async { off_thread(crate::launch::hooks::status).await.unwrap_or_default() },
            Message::HooksRead,
        )
    }

    /// Sync RetroArch's battery saves with RomM — see [`crate::sync`].
    pub(super) fn sync_saves(&mut self) -> Task<Message> {
        self.sync_saves_of(None)
    }

    /// Every save synced, once each time the window opens: RomM's newer ones come down before a
    /// game is picked, and the header's saves icon says where things stand from the start. Once the
    /// library is here, since saves are matched to games by it.
    pub(super) fn sweep_once(&mut self) -> Task<Message> {
        // A fixture library is not a device's, and its tests have no RetroArch to read.
        if self.swept || !self.writes_settings || self.settings.connection.is_none() {
            return Task::none();
        }
        self.swept = true;
        self.sync_saves()
    }

    /// [`App::sync_saves`], narrowed to the games `changed` are saves of when given — the watcher's.
    pub(super) fn sync_saves_of(&mut self, changed: Option<Vec<std::path::PathBuf>>) -> Task<Message> {
        if matches!(self.save_sync, SaveSync::Running) {
            return Task::none();
        }
        let Some(connection) = self.settings.connection.clone() else {
            self.save_sync = SaveSync::Failed("not paired with a RomM server".into());
            return Task::none();
        };
        self.sync_before = std::mem::replace(&mut self.save_sync, SaveSync::Running);
        // Until this one says how far it has got, the last one's last word is not this one's.
        crate::sync::progress::end();
        Task::perform(
            crate::sync::sync_retroarch(
                self.client.clone(),
                connection,
                self.settings.clone(),
                crate::sync::builds(&self.library, self.downloads.installed_by_size()),
                Settings::config_dir(),
                changed,
            ),
            Message::SavesSynced,
        )
    }

    /// RomM's answer about the user's own collections, and their favourites among them.
    pub(super) fn own_collections_loaded(&mut self, edits: u64, result: Result<(Vec<Collection>, Option<Vec<Collection>>), String>) -> Task<Message> {
        // A failure leaves the ones on screen, which the library load read a while ago.
        let Ok((own, smart)) = result else { return Task::none() };
        // A favourite pressed since the question went out, or still on its way, is ahead of
        // this answer: the favourites held here stay, and only the rest is taken.
        let behind = edits != self.favourite_edits || !self.favouriting.is_empty();
        let own: Vec<Collection> = if behind {
            let held = self.collections.iter().filter(|c| c.is_favorite).cloned();
            own.into_iter().filter(|c| !c.is_favorite).chain(held).collect()
        } else {
            own
        };
        let mut changed = false;
        if own != self.collections {
            if !behind {
                self.favourites = favourites_of(&own);
            }
            self.collections = own;
            // Home has a shelf per collection of the player's.
            self.rebuild_shelves();
            changed = true;
        }
        if let (Some(smart), Some(Ok((held, _)))) = (smart, &mut self.collection_sources)
            && smart != *held
        {
            *held = smart;
            changed = true;
        }
        if !changed {
            return Task::none();
        }
        self.rebuild_collections();
        self.fetch_art()
    }

    /// RomM's answer to a favourite being set or cleared.
    pub(super) fn favourite_changed(&mut self, tile: i64, adding: bool, ids: Vec<i64>, result: Result<Collection, String>) -> Task<Message> {
        self.favouriting.remove(&tile);
        // A list of collections asked for while this was on its way may predate it.
        self.favourite_edits += 1;
        match result {
            // RomM's collection as it now is: whatever else changed in it meanwhile, from
            // another device or the web app, comes with it.
            Ok(mut collection) => {
                collection.is_favorite = true;
                match self.collections.iter_mut().find(|c| c.id == collection.id) {
                    Some(held) => *held = collection,
                    None => self.collections.push(collection),
                }
                self.favourites = favourites_of(&self.collections);
            }
            Err(why) => {
                for id in ids {
                    if adding {
                        self.favourites.remove(&id);
                    } else {
                        self.favourites.insert(id);
                    }
                }
                let title = self.title_of(tile);
                self.say(format!("\"{title}\" could not be {} favourites: {why}", if adding { "added to" } else { "taken out of" }));
            }
        }
        self.rebuild_collections();
        Task::none()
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

    /// A save sync from the window is over: what it did, or why it could not run.
    pub(super) fn saves_synced(&mut self, result: Result<crate::sync::Report, String>) -> Task<Message> {
        let failed = result.is_err();
        let mut pictureless = false;
        self.save_synced_at = Some(std::time::Instant::now());
        self.save_sync = match result {
            Ok(mut report) => {
                self.name_games(&mut report);
                // What the sync wrote is where things stand now, not a change to sync again.
                // Only what it wrote: a game running outside Deckhand may have written its
                // own save while this ran, and that is still news.
                self.watcher.wrote(&report.written);
                self.save_folder = Some(Ok(report.folder.clone()));
                pictureless = report.pictureless > 0;
                SaveSync::Done(Box::new(report))
            }
            Err(why) => {
                // Nothing came back to say what it wrote, so the next look starts afresh.
                self.watcher.rebase();
                SaveSync::Failed(why)
            }
        };
        // A sync RomM turned away because it no longer knows this device registers it again
        // here — see [`crate::sync::device`]. Without this the window would go on failing the
        // same way until it was restarted, since it only registers as it opens.
        let offer = if pictureless { self.offer_state_pictures() } else { Task::none() };
        // And what the engine before playthroughs left on RomM, said once — see
        // [`crate::sync::leftovers`].
        let old = if failed { Task::none() } else { self.explain_old_records() };
        Task::batch([if failed { self.ensure_device() } else { Task::none() }, offer, old])
    }

    /// The save watcher's tick: look over the save folders for changes, unless a look, a game or a
    /// sync is under way.
    pub(super) fn watch_tick(&mut self) -> Task<Message> {
        if self.looking || self.playing.is_some() || matches!(self.save_sync, SaveSync::Running) {
            return Task::none();
        }
        self.looking = true;
        // Which folders to look over is worked out from RetroArch's config and the download
        // records — read off the disk, so kept for a minute rather than read every tick, and
        // read again sooner when the config chosen or the games here change.
        let fingerprint = (self.settings.retroarch_config.clone(), self.downloads.installed_fingerprint());
        let known = self
            .watch_folders
            .as_ref()
            .filter(|(_, at, of)| at.elapsed() < WATCH_FOLDERS_FOR && *of == fingerprint)
            .map(|(folders, _, _)| folders.clone());
        let (chosen, store) = (self.settings.retroarch_config.clone(), Settings::config_dir());
        Task::perform(
            async move {
                off_thread(move || {
                    let found = known.is_none().then(|| {
                        crate::sync::retroarch::locate(chosen.as_deref())
                            .map(|install| install.with_content_dirs(crate::downloads::content_dirs(&store)).watched())
                            .unwrap_or_default()
                    });
                    let seen = crate::sync::watch::snapshot(known.as_deref().or(found.as_deref()).unwrap_or_default());
                    (found.map(|folders| (folders, fingerprint)), seen)
                })
                .await
                .unwrap_or_default()
            },
            |(found, seen)| Message::WatchScanned(found, seen),
        )
    }
}

/// What to say about a playthrough that was asked for — see [`App::start_playthrough`].
///
/// The engine reports a push it could not make as a failure of the save, so what it says is worth
/// more than a flat "couldn't": every refusal here is one the player can do something about.
pub(super) fn started(from: crate::sync::channels::Start, result: &Result<crate::sync::Report, String>) -> String {
    use crate::sync::channels::Start;
    use crate::sync::Happened;
    let report = match result {
        Ok(report) => report,
        Err(why) => return format!("Couldn't start it: {why}"),
    };
    if let Some(failed) = report.failed.first() {
        return format!("Couldn't start it: {failed}");
    }
    match from {
        // The save went up, so the playthrough has its first moment and this device is on it.
        Start::Here if !report.pushed.is_empty() => {
            "Started. The save on this device is its first, and this device plays on in it from now on.".into()
        }
        // Nothing failed and nothing went up: there was no save here to carry on from, which the
        // engine left alone in its own words.
        Start::Here => {
            let why = report.events.iter().find_map(|e| match &e.happened {
                Happened::LeftAlone(why) => Some(why.as_str()),
                _ => None,
            });
            format!("Couldn't start it: {}", why.unwrap_or("RomM did not take the save"))
        }
        Start::Clean if report.removed.is_empty() => {
            "Started. There was no save here to set aside, so the next one made here is its first.".into()
        }
        Start::Clean => {
            "Started. This device's save and save states are in save-backups, and the next save made here is its first."
                .into()
        }
    }
}
