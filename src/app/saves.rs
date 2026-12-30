//! The Saves page, playthrough choices and snapshot history.

use super::*;
use crate::pages::saves::{Level, SavesFocus};
use crate::romm::models::Snapshot;
use crate::sync::game_saves::{GameChannels, History};
use crate::ui::picker::Row;

#[derive(Default)]
pub(super) struct SavesPage {
    /// Each game's save channels as RomM last answered, by tile rom id: asked for when its detail
    /// page opens, so the counts there and its Saves page are ready by the time they are looked at.
    games: HashMap<i64, Result<Arc<GameChannels>, String>>,
    /// Each channel's history as RomM last answered, by channel id. Kept across pages so walking
    /// back into a channel does not ask again, and dropped with the game's channels.
    histories: HashMap<String, Result<Arc<History>, String>>,
    pub(super) focus: SavesFocus,
}

impl SavesPage {
    pub(super) fn channels(&self, tile: i64) -> Option<&Result<Arc<GameChannels>, String>> {
        self.games.get(&tile)
    }

    pub(super) fn history(&self, channel: &str) -> Option<&Result<Arc<History>, String>> {
        self.histories.get(channel)
    }

    /// The game's next read may include new snapshots or omit ones RomM has pruned.
    pub(super) fn invalidate(&mut self, tile: i64) {
        if let Some(Ok(before)) = self.games.remove(&tile) {
            for channel in &before.channels {
                self.histories.remove(&channel.id);
            }
        }
    }

    pub(super) fn set_channels(&mut self, tile: i64, result: Result<Arc<GameChannels>, String>) {
        self.invalidate(tile);
        self.games.insert(tile, result);
    }

    /// Keep the newest page first, even if the next page overlaps it.
    pub(super) fn add_history(&mut self, channel: String, result: Result<Arc<History>, String>) {
        if let (Some(Ok(held)), Ok(page)) = (self.histories.get_mut(&channel), &result)
            && !held.snapshots.is_empty()
        {
            let held = Arc::make_mut(held);
            let known: std::collections::HashSet<_> = held.snapshots.iter().map(|s| s.id).collect();
            held.snapshots.extend(page.snapshots.iter().filter(|s| !known.contains(&s.id)).cloned());
            held.more = page.more;
        } else {
            self.histories.insert(channel, result);
        }
    }

    pub(super) fn replace_snapshot(&mut self, id: i64, snapshot: Snapshot) {
        for history in self.histories.values_mut().flatten() {
            if let Some(row) = history.snapshots.iter().position(|s| s.id == id) {
                Arc::make_mut(history).snapshots[row] = snapshot;
                break;
            }
        }
    }

    /// How many rows the list the Saves page's cursor is in has.
    pub(super) fn rows(&self, rom_id: i64) -> usize {
        let Some(Ok(channels)) = self.games.get(&rom_id) else { return 0 };
        match self.focus.level {
            Level::Channels => channels.channels.len(),
            Level::History => self
                .open_channel(rom_id)
                .and_then(|id| self.histories.get(id))
                .and_then(|h| h.as_ref().ok())
                .map_or(0, |h| h.snapshots.len()),
        }
    }

    /// Reserve the next page when the cursor approaches the end of the current one.
    /// Further steps must wait for the reply before asking again.
    fn next_page(&mut self, tile: i64) -> Option<(String, i64)> {
        if self.focus.level != Level::History {
            return None;
        }
        let channel = self.open_channel(tile)?.to_owned();
        let history = self.histories.get_mut(&channel)?.as_mut().ok()?;
        let rows = history.snapshots.len();
        if !history.more || self.focus.row(rows) + 3 < rows {
            return None;
        }
        let oldest = history.snapshots.last()?.id;
        Arc::make_mut(history).more = false;
        Some((channel, oldest))
    }

    /// The id of the channel the Saves page has open, when its channels are known.
    pub(super) fn open_channel(&self, rom_id: i64) -> Option<&str> {
        let Some(Ok(channels)) = self.games.get(&rom_id) else { return None };
        channels.get(self.focus.channel(channels.channels.len())).map(|c| c.id.as_str())
    }
}

impl App {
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

    /// A or Enter on a row of the Saves page. On a channel it opens that channel's history; on a
    /// snapshot it offers to put that moment back on this device.
    pub(super) fn press_save(&mut self, tile: i64) -> Task<Message> {
        let Some(Ok(channels)) = self.saves.channels(tile) else { return Task::none() };
        if self.saves.focus.level == Level::Channels {
            let row = self.saves.focus.row(channels.channels.len());
            return self.update(Message::SavesChannel(row));
        }
        let Some(channel) = channels.get(self.saves.focus.channel(channels.channels.len())) else { return Task::none() };
        let Some(Ok(history)) = self.saves.history(&channel.id) else { return Task::none() };
        let rows = history.snapshots.len();
        let Some(snapshot) = history.snapshots.get(self.saves.focus.row(rows)).cloned() else { return Task::none() };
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
        let Some(Ok(channels)) = self.saves.channels(tile) else { return Task::none() };
        let Some(channel) = channels.get(self.saves.focus.channel(channels.channels.len())) else { return Task::none() };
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
        let version = self.saves.channels(tile).and_then(|saves| saves.as_ref().ok()).and_then(|saves| saves.version_of(channel));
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
            let version = self.saves.channels(tile).and_then(|saves| saves.as_ref().ok()).and_then(|saves| saves.version_of(channel));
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
        let Some(connection) = self.settings.connection.clone() else {
            self.say("Not paired with a RomM server.".into());
            return Task::none();
        };
        if self.saves.focus.level == Level::Channels {
            return self.switch_playthrough(tile);
        }
        let Some(Ok(channels)) = self.saves.channels(tile) else { return Task::none() };
        let Some(channel) = channels.get(self.saves.focus.channel(channels.channels.len())) else { return Task::none() };
        let Some(Ok(history)) = self.saves.history(&channel.id) else { return Task::none() };
        let rows = history.snapshots.len();
        let Some(snapshot) = history.snapshots.get(self.saves.focus.row(rows)) else { return Task::none() };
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
        let moving = self.saves.channels(tile).and_then(|loaded| loaded.as_ref().ok()).is_some_and(|loaded| {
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

    pub(super) fn more_history(&mut self, rom_id: i64) -> Task<Message> {
        let Some((channel, before)) = self.saves.next_page(rom_id) else { return Task::none() };
        self.load_history(channel, Some(before))
    }

    /// The game whose Saves page is open, when one is.
    pub(super) fn saves_tile(&self) -> i64 {
        match &self.screen {
            Screen::Browsing(Route::Saves { rom_id, .. }) => *rom_id,
            _ => 0,
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::romm::models::Channel;

    fn page(ids: &[i64], more: bool) -> Arc<History> {
        let snapshots = ids.iter().map(|&id| Snapshot { id, ..Default::default() }).collect();
        Arc::new(History { snapshots, more })
    }

    #[test]
    fn overlapping_pages_keep_the_newest_copy_and_the_last_pages_more_flag() {
        let mut saves = SavesPage::default();
        let first = page(&[3, 2], true);
        saves.add_history("a".into(), Ok(first.clone()));
        saves.add_history("a".into(), Ok(page(&[2, 1], false)));
        let history = saves.history("a").unwrap().as_ref().unwrap();
        assert_eq!(history.snapshots.iter().map(|s| s.id).collect::<Vec<_>>(), [3, 2, 1]);
        assert!(!history.more);
        assert!(first.more);
        assert_eq!(first.snapshots.len(), 2);
    }

    #[test]
    fn only_one_request_is_made_near_the_end_of_each_page() {
        let mut saves = SavesPage::default();
        let channels = vec![Channel { id: "a".into(), ..Default::default() }];
        saves.set_channels(1, Ok(Arc::new(GameChannels { channels, ..Default::default() })));
        saves.add_history("a".into(), Ok(page(&[5, 4, 3, 2], true)));
        assert_eq!(saves.next_page(1), None);
        saves.focus.enter();
        assert_eq!(saves.next_page(1), None, "still at the top");
        saves.focus.focus(3);
        assert_eq!(saves.next_page(1), Some(("a".into(), 2)));
        assert_eq!(saves.next_page(1), None, "already in flight");
        saves.add_history("a".into(), Ok(page(&[1], false)));
        assert_eq!(saves.next_page(1), None, "no more pages");
    }

    #[test]
    fn refreshing_a_game_drops_only_its_previous_channels_histories() {
        let mut saves = SavesPage::default();
        let channels = vec![Channel { id: "a".into(), ..Default::default() }];
        saves.set_channels(1, Ok(Arc::new(GameChannels { channels, ..Default::default() })));
        saves.add_history("a".into(), Ok(page(&[2], false)));
        saves.add_history("b".into(), Ok(page(&[1], false)));
        saves.set_channels(1, Ok(Arc::new(GameChannels::default())));
        assert!(saves.history("a").is_none());
        assert!(saves.history("b").is_some());
    }
}
