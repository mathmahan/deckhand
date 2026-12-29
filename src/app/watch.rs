//! Checking local save folders for changes between games.

use std::path::PathBuf;

use super::*;

/// What the watched folders were worked out from: the RetroArch config chosen, and the games here.
pub(super) type WatchFingerprint = (Option<PathBuf>, u64);

/// How long the watched folders are kept before they are worked out again.
const WATCH_FOLDERS_FOR: std::time::Duration = std::time::Duration::from_secs(60);

pub(super) struct SaveWatch {
    /// What the save folders held when last looked over, and what is waiting to settle — see
    /// [`crate::sync::watch`].
    watcher: crate::sync::watch::Watcher,
    /// The folders the watcher looks over, when they were worked out, and from what — see
    /// `WatchTick`.
    folders: Option<(Vec<PathBuf>, std::time::Instant, WatchFingerprint)>,
    /// `watch.lock`, held while this is the Deckhand on the device that watches. None when another
    /// one does, or in fixture mode.
    lock: Option<crate::locked::Locked>,
    /// A look over the save folders is under way.
    pub(super) looking: bool,
}

impl SaveWatch {
    pub(super) fn new(real: bool) -> Self {
        Self {
            watcher: crate::sync::watch::Watcher::default(),
            folders: None,
            lock: real.then(|| crate::sync::watch::claim(&Settings::config_dir())).flatten(),
            looking: false,
        }
    }

    pub(super) fn holds_lock(&self) -> bool {
        self.lock.is_some()
    }

    pub(super) fn reset(&mut self) {
        self.watcher = Default::default();
    }

    pub(super) fn rebase(&mut self) {
        self.watcher.rebase();
    }

    /// Ignore files written by this sync. Without a report, start from a fresh scan.
    pub(super) fn after_sync(&mut self, result: &Result<crate::sync::Report, String>) {
        match result {
            Ok(report) => self.watcher.wrote(&report.written),
            Err(_) => self.rebase(),
        }
    }

    pub(super) fn scanned(
        &mut self,
        found: Option<(Vec<PathBuf>, WatchFingerprint)>,
        seen: crate::sync::watch::Snapshot,
    ) -> Vec<PathBuf> {
        self.looking = false;
        let now = std::time::Instant::now();
        if let Some((folders, fingerprint)) = found {
            self.folders = Some((folders, now, fingerprint));
        }
        self.watcher.observe(seen, now)
    }
}

impl App {
    /// The save watcher's tick: look over the save folders for changes, unless a look, a game or a
    /// sync is under way.
    pub(super) fn watch_tick(&mut self) -> Task<Message> {
        if self.watch.looking || self.playback.rom_id.is_some() || self.sync.running() {
            return Task::none();
        }
        self.watch.looking = true;
        // Which folders to look over is worked out from RetroArch's config and the download
        // records — read off the disk, so kept for a minute rather than read every tick, and
        // read again sooner when the config chosen or the games here change.
        let fingerprint = (self.settings.retroarch_config.clone(), self.downloads.installed_fingerprint());
        let known = self.watch.folders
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
