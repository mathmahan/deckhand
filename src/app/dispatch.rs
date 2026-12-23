//! Every message, to the method that handles it — the body of [`App::update`].

use super::*;

impl App {
    pub(super) fn dispatch(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::UrlChanged(url) => {
                if let Screen::Login(state) = &mut self.screen {
                    state.url = url;
                }
                Task::none()
            }
            Message::CodeChanged(code) => {
                if let Screen::Login(state) = &mut self.screen {
                    // Cap what can be typed at the grouped form's length, so a pasted code with
                    // separators fits but a runaway paste does not.
                    if normalize_code(&code).len() <= crate::ui::login::CODE_LEN {
                        state.code = code.to_uppercase();
                    }
                }
                Task::none()
            }
            Message::InsecureToggled(on) => {
                if let Screen::Login(state) = &mut self.screen {
                    state.insecure = on;
                }
                Task::none()
            }
            Message::Connect => self.connect(),
            Message::StartQr => self.start_qr(),
            Message::QrStarted(generation, result) => {
                let Screen::Login(state) = &mut self.screen else { return Task::none() };
                if generation != state.qr_generation {
                    return Task::none();
                }
                match result {
                    Ok(pairing) => {
                        state.status = None;
                        state.qr = Some(Box::new(pairing));
                        self.poll_qr()
                    }
                    Err(why) => {
                        state.status = Some(why);
                        Task::none()
                    }
                }
            }
            Message::QrPolled(generation, poll) => {
                use crate::qr_pairing::Poll;
                let Screen::Login(state) = &mut self.screen else { return Task::none() };
                if generation != state.qr_generation || state.qr.is_none() {
                    return Task::none();
                }
                match poll {
                    Poll::Waiting => self.poll_qr(),
                    Poll::SlowDown => {
                        if let Some(qr) = &mut state.qr {
                            qr.interval += std::time::Duration::from_secs(5);
                        }
                        self.poll_qr()
                    }
                    Poll::Approved(connection) => self.update(Message::Paired(Ok(connection))),
                    Poll::Failed(why) => {
                        state.qr = None;
                        state.status = Some(why);
                        Task::none()
                    }
                }
            }
            Message::CancelQr => {
                if let Screen::Login(state) = &mut self.screen {
                    state.qr = None;
                    state.qr_generation += 1;
                    state.status = None;
                }
                Task::none()
            }
            Message::Paired(Ok(connection)) => {
                self.downloads.set_host(&connection.host);
                self.settings.connection = Some(*connection);
                if let Err(e) = self.save_settings() {
                    // Pairing worked; only the *remembering* failed. Say so rather than dropping
                    // back to the login screen — the session is live either way, and re-pairing
                    // would burn a code that is already spent.
                    self.say(format!("Paired, but the settings file could not be written: {e}"));
                }
                self.screen = Screen::Loading { status: "Asking RomM for your systems…".into() };
                // Paired: once the library is in, RetroDECK is offered if it is not here.
                self.offer_retrodeck = true;
                Task::batch([Task::done(Message::LoadLibrary), self.ensure_device()])
            }
            Message::DeviceReady(id) => {
                // Stored only for the server it was registered with: a sign-out in between would
                // otherwise hand the id to the next pairing.
                if let Some(connection) = self.settings.connection.as_mut()
                    && connection.device_id.as_deref() != Some(&id)
                {
                    connection.device_id = Some(id);
                    let _ = self.save_settings();
                }
                // A device RomM did not know until now: whatever was asked of it is waiting.
                self.installs = Installs::Unknown;
                self.claim_installs()
            }
            Message::Paired(Err(error)) => {
                if let Screen::Login(state) = &mut self.screen {
                    state.connecting = false;
                    state.status = Some(error);
                }
                Task::none()
            }
            Message::LoadLibrary => self.load_library(),
            Message::SyncLibrary => self.sync_library(),
            Message::LibraryProgress(progress) => self.on_progress(progress),
            Message::CoverLoaded(generation, url, art) => {
                if generation != self.art_generation {
                    return Task::none();
                }
                self.covers.insert(
                    url,
                    match art {
                        Some(art) => {
                            let (handle, meta) = (*art).clone();
                            Cover::Ready(handle, meta)
                        }
                        None => Cover::Failed(std::time::Instant::now()),
                    },
                );
                // The spotlight's picture it was waiting for — up it comes.
                if let Some(waiting) = self.backdrop.waiting()
                    && self.spotlight_ready(waiting)
                {
                    self.backdrop.show(waiting, std::time::Instant::now());
                }
                Task::none()
            }
            Message::OpenSystem(system) => self.open_scope(Scope::System(system)),
            Message::OpenCollection(key) => self.open_scope(Scope::Collection(key)),
            Message::CollectionsLoaded(result) => {
                match result {
                    Ok(sources) => self.collection_sources = Some(Ok(sources)),
                    // A refresh that fails leaves what is on screen, which was right until a moment
                    // ago — the copy kept from the last launch, or the last answer. With nothing to
                    // show, the page says why.
                    Err(why) if !matches!(self.collection_sources, Some(Ok(_))) => self.collection_sources = Some(Err(why)),
                    Err(_) => {}
                }
                self.rebuild_collections();
                // The cards' covers are known now.
                self.fetch_art()
            }
            Message::OwnCollectionsLoaded { edits, result } => self.own_collections_loaded(edits, result),
            Message::CollectionsScrolled(offset) => {
                self.scrolls = self.scrolls.wrapping_add(1);
                let offset = offset.max(0.0);
                // Only a new row of cards is news for the art, as on the game grid.
                let row = |y: f32| crate::ui::collections::row_at(y);
                let same_row = row(self.collections_scroll) == row(offset);
                self.collections_scroll = offset;
                if same_row { Task::none() } else { self.fetch_art() }
            }
            Message::CollectionKindPicked(index) => {
                self.collections_focus.show(index);
                self.collections_focus.zone = crate::pages::collections::Zone::Cards;
                Task::batch([self.scroll_page_to_top(), self.fetch_art()])
            }
            Message::OpenDetail(rom_id) => {
                let from = match &self.screen {
                    Screen::Browsing(route) => route.clone(),
                    _ => Route::Home,
                };
                // Detail opens on its primary action, which is the one you came here to press.
                self.detail_focus = Default::default();
                self.detail_offset = 0.0;
                self.screen = Screen::Browsing(Route::Detail { rom_id, from: Box::new(from) });
                Task::batch([
                    self.scroll_page_to_top(),
                    self.load_saves(rom_id),
                    self.load_achievements(rom_id),
                    self.load_files(rom_id),
                    self.load_similar(rom_id),
                ])
            }
            Message::RandomGame => self.random_game(),
            Message::ForYouLoaded(result) => self.for_you_loaded(result),
            Message::SimilarLoaded(rom_id, result) => self.similar_loaded(rom_id, result),
            Message::Back => {
                let Screen::Browsing(route) = &self.screen else { return Task::none() };
                let (Route::Detail { from, .. } | Route::Search { from } | Route::Saves { from, .. } | Route::Sync { from }) = route else {
                    return Task::none();
                };
                let left = match (route, from.as_ref()) {
                    (Route::Detail { rom_id, .. }, Route::Detail { rom_id: to, .. }) => Some((*rom_id, *to)),
                    _ => None,
                };
                self.screen = Screen::Browsing((**from).clone());
                match left {
                    Some((left, to)) => self.back_to_similar(left, to),
                    // The page is drawn anew, from its top: down it to where its cursor still is.
                    None => self.scroll_cursor_into_view(),
                }
            }
            Message::Pad(pad) => self.on_pad(pad),
            Message::OpenSaves(rom_id) => {
                let from = match &self.screen {
                    Screen::Browsing(route) => route.clone(),
                    _ => return Task::none(),
                };
                self.saves_focus = crate::sync::game_saves::SavesFocus::opening();
                self.screen = Screen::Browsing(Route::Saves { rom_id, from: Box::new(from) });
                // Asked again on the way in: a launch since the detail page opened may have moved it.
                self.load_saves(rom_id)
            }
            Message::AchievementsLoaded(rom_id, result) => {
                self.achievements.insert(rom_id, result);
                // The badges are known now, so the page can ask for them.
                if matches!(&self.screen, Screen::Browsing(Route::Detail { rom_id: open, .. }) if *open == rom_id) {
                    self.fetch_art()
                } else {
                    Task::none()
                }
            }
            Message::SavesLoaded(rom_id, result) => {
                let on_page = matches!(&self.screen, Screen::Browsing(Route::Saves { rom_id: open, .. }) if *open == rom_id);
                // A game's channels changing makes its histories stale: a snapshot pushed since
                // would be missing from the page, and one pruned would still be on it.
                if let Some(Ok(before)) = self.game_saves.get(&rom_id) {
                    for channel in &before.channels {
                        self.channel_history.remove(&channel.id);
                    }
                }
                self.game_saves.insert(rom_id, result);
                // The screenshots are known now, so the page can ask for them. On the page, the
                // open channel's history is read too, since nothing else will ask for it.
                if !on_page {
                    return Task::none();
                }
                let fetch = match self.open_channel(rom_id) {
                    Some(id) if self.saves_focus.level == crate::sync::game_saves::Level::History => self.load_history(id.to_string(), None),
                    _ => Task::none(),
                };
                Task::batch([fetch, self.fetch_art()])
            }
            Message::SavesChannel(row) => {
                self.saves_focus.show(row);
                self.saves_focus.enter();
                // Asked for only once: walking back into a channel reads the history already held.
                let fetch = match self.open_channel(self.saves_tile()) {
                    Some(id) if !self.channel_history.contains_key(id) => self.load_history(id.to_string(), None),
                    _ => Task::none(),
                };
                Task::batch([fetch, self.scroll_cursor_into_view(), self.fetch_art()])
            }
            Message::SavesRowClicked(row) => {
                self.saves_focus.focus(row);
                Task::none()
            }
            Message::HistoryLoaded(channel_id, result) => {
                // A page behind the first is added to what is held, not put in its place.
                match (self.channel_history.get(&channel_id), result) {
                    (Some(Ok(held)), Ok(page)) if !held.snapshots.is_empty() => {
                        let mut all = (**held).clone();
                        let known: std::collections::HashSet<i64> = all.snapshots.iter().map(|s| s.id).collect();
                        all.snapshots.extend(page.snapshots.iter().filter(|s| !known.contains(&s.id)).cloned());
                        all.more = page.more;
                        self.channel_history.insert(channel_id, Ok(Arc::new(all)));
                    }
                    (_, result) => {
                        self.channel_history.insert(channel_id, result);
                    }
                }
                self.fetch_art()
            }
            Message::PinSnapshot(rom_id) => self.pin_snapshot(rom_id),
            Message::SnapshotPinned(id, result) => {
                match result {
                    // Put back where it was rather than read again: a pin changes nothing else
                    // about the moment, and re-reading the page would lose the cursor's place.
                    Ok(snapshot) => {
                        let pinned = snapshot.is_pinned;
                        for history in self.channel_history.values_mut() {
                            if let Ok(history) = history
                                && let Some(held) = history.snapshots.iter().position(|s| s.id == id)
                            {
                                let mut now = (**history).clone();
                                now.snapshots[held] = (*snapshot).clone();
                                *history = Arc::new(now);
                                break;
                            }
                        }
                        self.say(if pinned {
                            "Pinned. RomM keeps this save however far the playthrough goes past it.".into()
                        } else {
                            "Unpinned. RomM keeps it only as long as the playthrough's retention does.".into()
                        });
                    }
                    Err(why) => self.say(format!("Couldn't change the pin: {why}")),
                }
                Task::none()
            }
            Message::SteamChanged { add, games, restarted, result } => self.steam_changed(add, games, restarted, result),
            Message::PlaythroughStarted(tile, from, result) => {
                match &result {
                    Ok(report) => self.watcher.wrote(&report.written),
                    Err(_) => self.watcher.rebase(),
                }
                self.say(super::browse::started(from, &result));
                // The page reads RomM again: there is a playthrough that was not there before.
                self.load_saves(tile)
            }
            Message::SaveRestored(tile, result) => {
                match &result {
                    Ok(report) => self.watcher.wrote(&report.written),
                    Err(_) => self.watcher.rebase(),
                }
                self.say(match &result {
                    Ok(_) => "Restored. It's the save on this device now, and RomM's newest, so your other devices take it \
                              too. What was here is in save-backups."
                        .into(),
                    Err(why) => format!("Couldn't restore it: {why}"),
                });
                // The page reads RomM again: the restored version is a new record, the newest.
                self.load_saves(tile)
            }
            Message::OpenSearch => {
                let from = match &self.screen {
                    Screen::Browsing(Route::Search { .. }) => return Task::none(),
                    Screen::Browsing(route) => route.clone(),
                    _ => return Task::none(),
                };
                // A new search each time: the last one's query is rarely the next one's.
                self.search_focus = Default::default();
                self.screen = Screen::Browsing(Route::Search { from: Box::new(from) });
                Task::none()
            }
            Message::KeyChar(key, control) => {
                if matches!(self.screen, Screen::Browsing(Route::Search { .. })) && !control {
                    for c in key.chars().flat_map(char::to_lowercase) {
                        if c.is_alphanumeric() || c == ' ' || c == crate::pages::search::BACKSPACE {
                            self.search_focus.type_char(c);
                        }
                    }
                    return Task::batch([self.scroll_cursor_into_view(), self.fetch_art()]);
                }
                match (key.as_str(), control) {
                    // Deckhand's own keyboard convenience: bracket keys step system without
                    // leaving the page, so you can walk a library system by system.
                    ("[", false) => self.update(Message::CycleSystem(-1)),
                    ("]", false) => self.update(Message::CycleSystem(1)),
                    ("/", false) | ("f", true) => self.update(Message::OpenSearch),
                    ("r", false) => self.random_game(),
                    _ => Task::none(),
                }
            }
            Message::SearchKey(key) => {
                self.search_focus.type_char(key);
                self.fetch_art()
            }
            Message::SearchResultClicked(index) => {
                self.search_focus.focus_result(index);
                self.activate()
            }
            Message::FilterSelected(filter) => {
                // Keep the game under the cursor if the new filter still contains it, so narrowing
                // to "unplayed" from a game you were looking at does not also lose your place.
                let anchor = self.focused_rom_id();
                self.filter = filter;
                self.refocus_browse(anchor)
            }
            Message::SortSelected(sort) => {
                let anchor = self.focused_rom_id();
                self.sort = sort;
                self.refocus_browse(anchor)
            }
            Message::JumpToLetter(index) => {
                let Screen::Browsing(Route::Browse { scope }) = &self.screen else {
                    return Task::none();
                };
                let (spec, packing) = self.layout(scope);
                self.browse_focus.focus_index(index, &packing);
                // A letter is a heading, so its first row goes to the top and the games under it
                // fill the page. A step of the cursor, by contrast, moves the page only as far as
                // it has to — see `scroll_cursor_into_view`.
                let y = crate::ui::browse::row_top(&spec, packing.row_of(self.browse_focus.index()));
                self.grid_scroll = y;
                Task::batch([
                    iced::widget::operation::scroll_to(
                        crate::ui::browse::grid_id(),
                        iced::widget::scrollable::AbsoluteOffset { x: 0.0, y },
                    ),
                    self.fetch_art(),
                ])
            }
            Message::DetailAction(action) => self.detail_action(action),
            Message::ViewShot(index) => self.view_shot(index),
            Message::CloseShot => self.close_shot(),
            Message::ToggleAchievements => self.toggle_achievements(),
            Message::DetailClimbed(to) => self.detail_climbed(to),
            Message::TabSelected(tab) => self.select_tab(tab),
            Message::Nav(direction) => self.navigate(direction),
            Message::Resized(width, height) => self.resized(width, height),
            Message::Rescaled => self.ask_window_size(),
            Message::PanelDensity(density) => {
                let density = density.max(0.1);
                if (density - self.panel_density).abs() < 0.01 {
                    return Task::none();
                }
                let denser = density > self.panel_density;
                self.panel_density = density;
                // Art decoded for a coarser panel is short of rows for this one, and would be drawn
                // soft for as long as it stayed held. Dropping it costs a re-decode off the disk
                // cache; keeping it would be a permanently blurry page. The other direction needs
                // nothing — art with pixels to spare looks the same and ages out on its own.
                if denser {
                    self.covers.drop_art();
                    self.art_generation += 1;
                }
                self.fetch_art()
            }
            Message::Scrolled => {
                self.scrolls = self.scrolls.wrapping_add(1);
                Task::none()
            }
            Message::DetailScrolled(offset) => {
                self.scrolls = self.scrolls.wrapping_add(1);
                self.detail_offset = offset.max(0.0);
                Task::none()
            }
            // The mouse in use is the page in use: the bar gives up the cursor.
            Message::PointerUsed => {
                self.chrome = None;
                Task::none()
            }
            Message::DismissBanner => {
                self.banner = None;
                if self.chrome == Some(Chrome::Banner) {
                    self.chrome = Some(Chrome::Tabs);
                }
                Task::none()
            }
            // The cursor on its Dismiss moves to the bar in `update`, as for a banner dismissed.
            Message::BannerTick => {
                self.banner_tick(std::time::Instant::now());
                Task::none()
            }
            Message::GridScrolled(offset) => {
                self.scrolls = self.scrolls.wrapping_add(1);
                let offset = offset.max(0.0);
                // A scroll only changes what is worth fetching when it crosses a row boundary, and
                // it takes several events to cross one. Without this the art pipeline would be
                // re-entered on every scrolled pixel — each one re-deriving the view and spawning a
                // task — to discover it had nothing new to ask for.
                let same_row = self.browse_row_at(self.grid_scroll) == self.browse_row_at(offset);
                self.grid_scroll = offset;
                if same_row {
                    return Task::none();
                }
                self.fetch_art()
            }
            // Nothing to do: arriving at all is the point. iced rebuilds the view after every
            // message, and the view is what reads the fade's current position.
            Message::Redraw => {
                if let Some(log) = &mut self.frame_log {
                    log.tick(std::time::Instant::now());
                }
                Task::none()
            }
            Message::CycleTab(delta) => {
                let Screen::Browsing(route) = &self.screen else { return Task::none() };
                // Every destination, in the bar's order, wrapping — so the shoulders reach Downloads
                // and Settings like everything else.
                let here = Tab::ALL.iter().position(|t| *t == route.tab()).unwrap_or(0);
                let next = (here as isize + delta).rem_euclid(Tab::ALL.len() as isize) as usize;
                self.update(Message::TabSelected(Tab::ALL[next]))
            }
            Message::CycleSystem(delta) => self.cycle_system(delta),
            // Not a reason to take the cursor out of the bar: a card reports the pointer entering it
            // whenever the page moves under a pointer that is resting there — see `PointerUsed`.
            Message::Hovered(card) => {
                self.hovered = Some(card);
                Task::none()
            }
            // Only if it is still the card being left: moving straight from one card to the next
            // can deliver the new card's enter before the old one's exit.
            Message::Unhovered(card) => {
                if self.hovered == Some(card) {
                    self.hovered = None;
                }
                Task::none()
            }
            Message::MainVersionSet { version, result } => self.main_version_set(version, result),
            Message::FavouriteChanged { tile, adding, ids, result } => self.favourite_changed(tile, adding, ids, result),
            Message::HomeCardClicked(shelf, card) => {
                if !matches!(self.screen, Screen::Browsing(Route::Home)) {
                    return Task::none();
                }
                self.chrome = None;
                // A second click on the card the spotlight is on presses it, as Confirm would; the
                // first only puts the spotlight there, which is what a click on a shelf is for.
                if self.focus.is_focused(&self.shelves, shelf, card) {
                    return self.activate();
                }
                self.focus.focus_card(&self.shelves, shelf, card);
                self.scroll_cursor_into_view()
            }
            Message::HomeWheel(delta) => self.home_wheel(delta),
            Message::AwardedLoaded(result) => {
                // A record that cannot be read leaves the spotlight saying only how many there are.
                if let Ok(awarded) = result {
                    self.awarded = awarded;
                }
                Task::none()
            }
            Message::Activate => self.activate(),
            Message::Dismiss => {
                // Back from the tab bar is back down into the page.
                if self.chrome.take().is_some() {
                    return Task::none();
                }
                // Inside a playthrough, back is out to the game's playthroughs: the Saves page has
                // two levels, and leaving it from the second would skip the first.
                if matches!(self.screen, Screen::Browsing(Route::Saves { .. }))
                    && self.saves_focus.level == crate::sync::game_saves::Level::History
                {
                    self.saves_focus.leave();
                    return self.scroll_cursor_into_view();
                }
                // Escape means "get me out of here" before it means "hide that message": from a
                // detail page it goes back, and only dismisses the banner once there is nowhere
                // left to go.
                if matches!(self.screen, Screen::Browsing(Route::Detail { .. } | Route::Search { .. } | Route::Saves { .. } | Route::Sync { .. })) {
                    return self.update(Message::Back);
                }
                // A collection's grid was opened from the Collections page, and that is where back is.
                if matches!(self.screen, Screen::Browsing(Route::Browse { scope: Scope::Collection(_) })) {
                    return self.update(Message::TabSelected(Tab::Collections));
                }
                self.banner = None;
                Task::none()
            }
            Message::SignOut => self.sign_out(),
            Message::SettingsClicked(index) => {
                // No scroll: the row is already under the pointer, and moving the page would slide
                // it out from there.
                self.settings_focus.focus(index);
                self.activate()
            }
            Message::SettingsPick(setting, option) => self.pick_setting(setting, option),
            Message::SettingsSection(section) => {
                self.settings_focus.show(section);
                self.scroll_cursor_into_view()
            }
            Message::SyncNow => self.sync_saves(),
            Message::SyncFilter(filter) => self.show_sync_filter(filter),
            Message::ConnectionTested(result) => {
                self.connection_check = match result {
                    Ok(user) => Check::Reachable(user),
                    Err(error) => Check::Failed(error),
                };
                Task::none()
            }
            Message::ImageCacheMeasured(bytes) => {
                self.image_cache_bytes = Some(bytes);
                Task::none()
            }
            Message::SaveFolderFound(config, folder, pictures) => {
                self.retroarch_found = Some(config);
                self.save_folder = Some(folder);
                self.state_pictures = Some(pictures);
                Task::none()
            }
            Message::StatePicturesFound(pictures) => self.state_pictures_found(pictures),
            Message::StatePicturesChanged(turned, now) => self.state_pictures_changed(turned, now),
            Message::OldRecordsCounted(found) => self.old_records_counted(found),
            Message::HooksRead(status) => {
                self.hooks = Some(status);
                Task::none()
            }
            Message::HooksChanged(result, status) => {
                self.say(match result {
                    Ok(steps) if steps.is_empty() => "ES-DE's hooks were not installed.".into(),
                    Ok(steps) => format!("ES-DE hooks: {}.", steps.join("; ")),
                    Err(why) => format!("ES-DE hooks: {why}."),
                });
                self.hooks = Some(status);
                Task::none()
            }
            Message::Download(rom_id) => self.download_game(rom_id),
            Message::DownloadChoices(tile, details) => self.offer_choices(tile, details),
            Message::FilesLoaded(build, result) => self.files_loaded(build, result),
            Message::ExtraRemoved(build, label, result) => self.extra_removed(build, label, result),
            Message::ClaimInstalls => self.claim_installs(),
            Message::InstallsClaimed(result) => self.on_installs_claimed(result),
            Message::InstallDetail(request, result) => self.on_install_detail(request, result),
            // Answered in `update` while a picker or an entry waits; one arriving with none is stale.
            Message::Picked(_) | Message::EntryKey(_) | Message::Pasted(_) => Task::none(),
            Message::Evicted(title, result) => {
                if let Err(why) = result {
                    self.say(format!("\"{title}\" was taken off the list, but its files could not all be removed: {why}"));
                }
                Task::none()
            }
            Message::LocationSet(result) => {
                match result {
                    Ok(path) => {
                        let default = Settings::default_roms_dir();
                        self.settings.roms_dir = (path != default).then(|| path.clone());
                        self.write_settings();
                        self.say(format!(
                            "New downloads go to {} — games already downloaded stay where they are.",
                            path.display()
                        ));
                        // A folder with games in it already: found and recorded.
                        return self.detect_games();
                    }
                    Err(why) => self.say(why),
                }
                Task::none()
            }
            Message::DownloadEvent(event) => self.on_download_event(event),
            Message::RemoveDownload(rom_id) => self.remove_download(rom_id),
            Message::DismissDownload(rom_id) => {
                self.downloads.dismiss(rom_id);
                self.rebuild_shelves();
                Task::none()
            }
            Message::DownloadRemoved(title, result) => {
                self.say(match result {
                    Ok(0) => format!("\"{title}\" was already gone from this device."),
                    Ok(_) => format!("\"{title}\" removed from this device — press Download to get it back."),
                    Err(why) => format!("\"{title}\" could not be removed: {why}"),
                });
                Task::none()
            }
            Message::LaunchEvent(event) => self.on_launch_event(event),
            Message::RetroDeckLooked(offering, look) => self.offer_retrodeck(offering, look),
            Message::RetroDeckEvent(event) => self.on_retrodeck_event(event),
            Message::EdenLooked(play, scope) => self.offer_eden(play, scope),
            Message::EdenEvent(event) => self.on_eden_event(event),
            Message::StopAsked => self.stop_asked(),
            // Answered in `update`, before dispatch; one arriving with nothing waiting is stale.
            Message::ConflictChosen(_) => Task::none(),
            Message::Readied(rom_id, notes) => {
                // Said only when it did something: a pull that found no save is the common case.
                if !notes.is_empty() {
                    let title = self.title_of(rom_id);
                    let size = self.downloads.installed(rom_id).map(|i| downloads::human_bytes(i.bytes));
                    self.say(match size {
                        Some(size) => format!("\"{title}\" is on this device — {size}; {}.", notes.join("; ")),
                        None => format!("\"{title}\": {}.", notes.join("; ")),
                    });
                }
                Task::none()
            }
            Message::DownloadsClicked(index) => {
                // No scroll: the row is already under the pointer, and moving the page would slide
                // it out from there.
                self.downloads_focus.focus(index);
                self.activate()
            }
            Message::RemoveFocusedDownload => {
                // Bound app-wide, because the subscription cannot express "only on this page" —
                // so this is where it has to be. Delete anywhere else must take nothing away.
                if !matches!(self.screen, Screen::Browsing(Route::Downloads)) {
                    return Task::none();
                }
                let rows = self.download_rows();
                let Some((rom_id, failed)) = rows
                    .get(self.downloads_focus.index(rows.len()))
                    .map(|e| (e.rom_id, matches!(e.state, crate::downloads::SyncState::Failed(_))))
                else {
                    return Task::none();
                };
                // A failed row is a failure to dismiss, even of a game that is here: removing the
                // game for it would take what a failed update or extra never touched.
                if failed {
                    return self.update(Message::DismissDownload(rom_id));
                }
                self.remove_download(rom_id)
            }
            Message::SavesSynced(result) => self.saves_synced(result),
            Message::CheckRelease => self.check_release(),
            Message::GamesFound(found) => {
                let added = self.downloads.adopt(found);
                if added > 0 {
                    self.match_downloads();
                    self.rebuild_shelves();
                    if self.banner.is_none() {
                        self.say(match added {
                            1 => "Found a game already in the downloads folder: it's marked as on this device.".into(),
                            n => format!("Found {n} games already in the downloads folder: they're marked as on this device."),
                        });
                    }
                }
                Task::none()
            }
            Message::WatchTick => self.watch_tick(),
            Message::WatchScanned(found, seen) => {
                self.looking = false;
                if let Some((folders, fingerprint)) = found {
                    self.watch_folders = Some((folders, std::time::Instant::now(), fingerprint));
                }
                let settled = self.watcher.observe(seen, std::time::Instant::now());
                if !settled.is_empty() && self.playing.is_none() && !self.library.is_empty() {
                    return self.sync_saves_of(Some(settled));
                }
                Task::none()
            }
            Message::ReleaseChecked(result) => self.on_release_checked(result),
            Message::ReleaseEvent(event) => self.on_release_event(event),
        }
    }
}
