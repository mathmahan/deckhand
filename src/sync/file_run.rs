//! One run of the engine before channels, which standalone emulators' save states still go through.

use std::path::{Path, PathBuf};

use super::index::{Entry, Index};
use super::{Report, threads};
use crate::config::Connection;
use crate::library::Stamp;
use crate::romm::RommClient;

/// One run's state: the connection, the index it updates, and the report it fills.
pub(super) struct Run<'a> {
    pub(super) client: &'a RommClient,
    pub(super) connection: &'a Connection,
    pub(super) index: Index,
    pub(super) backups: PathBuf,
    pub(super) report: Report,
    /// Which rom the game whose saves these are is — see [`Entry::follows`]. None in a run over
    /// several games' that has not been told.
    pub(super) stamp: Option<Stamp>,
}

impl<'a> Run<'a> {
    /// A run over its own index — states keep theirs apart from saves', since a slot and a save
    /// are different files with different histories on RomM.
    pub(super) fn with_index(client: &'a RommClient, connection: &'a Connection, store: &Path, folder: PathBuf, index: &str) -> Self {
        Self {
            client,
            connection,
            index: Index::load(store.join(index)),
            backups: store.join("save-backups"),
            report: Report { folder, ..Default::default() },
            stamp: None,
        }
    }

    /// The run, for the one game the rom stamped `stamp` is.
    pub(super) fn stamped(mut self, stamp: Option<Stamp>) -> Self {
        self.stamp = stamp;
        self
    }

    /// The agreement on `key` this run has just found still holds, brought up to date: the device it
    /// is for ([`Entry::device`]), and the rom's stamp where it has none. What lets the Saves page
    /// count an entry written before either was kept, which a save nobody touches would otherwise
    /// never be again.
    ///
    /// Nothing else changes, and the index is written only when this does. Not news when that write
    /// fails: the sync stands, and the next one tries again.
    pub(super) fn reaffirm(&mut self, key: &Path, rom_id: i64) {
        let Some(entry) = self.index.agreed(key, rom_id, self.stamp.as_ref()) else { return };
        let renewed = Entry {
            device: self.connection.device_id.clone().or_else(|| entry.device.clone()),
            stamp: entry.stamp.clone().or_else(|| self.stamp.clone()),
            ..entry.clone()
        };
        let _ = self.index.set(key, renewed);
    }

    /// Copy a save that is about to be overwritten into the backups folder — see
    /// [`threads::back_up`], which names the copies so they sort by when they were made and never
    /// writes over one already there.
    pub(super) fn back_up(&mut self, path: &Path, bytes: &[u8], name: &str) -> Option<PathBuf> {
        match threads::back_up(&self.backups, name, bytes) {
            Ok(kept) => Some(kept),
            Err(e) => {
                // Without the copy the overwrite would lose the only one, so it does not happen.
                self.report.fail(None, name, false, format!("could not keep a copy of {} ({e})", path.display()));
                None
            }
        }
    }
}
