//! Downloading a game from RomM onto this device, and remembering what is here.
//!
//! A port of `browse/data/DownloadQueue.kt`, with the parts that only exist to feed RetroDECK left
//! out. What is here is the queue's own shape, which is what makes a download feel like one:
//!
//! - **The badge is optimistic.** A press marks the game *Downloading* before any request is made,
//!   so pressing it is obviously acknowledged even when the tile is not in view.
//! - **Two at a time.** [`CONCURRENCY`] workers, the same gate the Kotlin queue uses. More does not
//!   make a link faster, and it makes every bar crawl at once.
//! - **Progress is throttled to ~4 Hz.** A chunk arrives hundreds of times a second and every
//!   report rebuilds the page; 250 ms is as often as a percentage is worth redrawing.
//! - **The queue survives a restart.** Whatever was queued or in flight is written to
//!   `downloads.json` and asked for again on the next launch. A rom is re-fetched from the start:
//!   the partial file was removed when its worker died, because a `.part` of unknown age is worse
//!   than no file at all.
//! - **Nothing is marked installed until it is on disk under its real name.** Each file is streamed
//!   to `<name>.part` and renamed — see [`crate::romm::RommClient::download_file`].
//!
//! What a finished download leaves behind is recorded in `installed.json` rather than re-derived by
//! walking the rom folders: that record is what the *installed* filter, the Downloads page and
//! removal all read, and three answers derived three ways would disagree. Removal is reversible on
//! purpose — the files go, the record goes, and one press downloads the game again.
//!
//! Around it: what Download offers when a game has discs or other builds ([`choice`]), the builds that
//! are files inside another ([`patched`]), unpacking a
//! game that came as an archive ([`extract`]), and the space it all takes — the drive it goes on,
//! a budget, and what makes room ([`storage`]). Not here: ES-DE publishing, which belongs to a
//! feature this build does not have.

pub mod choice;
pub mod detect;
pub mod extract;
pub mod layout;
pub mod patched;
pub mod storage;

mod fetch;
mod queue;
mod record;

pub use fetch::{Phase, fetch};
pub use queue::{Downloads, QueueItem};
pub use record::{Installed, content_dirs, delete, holds, installed, shed};

/// How many downloads run at once. The Kotlin queue's own gate: a second request keeps the link
/// busy while the first is waiting on the server, and a third only divides the same bandwidth into
/// more bars that each move slower.
pub const CONCURRENCY: usize = 2;

/// Per-game download status, as the tiles, the hero and the detail page render it.
///
/// `Downloading` carries 0.0-1.0 of the total bytes the server said the rom is; `Unpacking` the same
/// of an archive's contents.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum SyncState {
    #[default]
    RemoteOnly,
    Downloading(f32),
    Unpacking(f32),
    Installed,
    /// On this device, and RomM's copy has changed since it was downloaded.
    ///
    /// Told honestly: not by comparing what is on disk with what RomM holds — an unpacked archive or
    /// a generated playlist never adds up to the server's figures — but by RomM's own fingerprint of
    /// the rom (its size and content hash), recorded when it was downloaded, against the one it gives
    /// now.
    UpdateAvailable,
    /// The download stopped, carrying why. Kept on the game rather than only in a banner: the reason
    /// is what decides whether a retry is worth pressing.
    Failed(String),
}

impl SyncState {
    /// On this device, current or not.
    pub fn is_here(&self) -> bool {
        matches!(self, SyncState::Installed | SyncState::UpdateAvailable)
    }

    /// A worker has it, fetching or unpacking.
    pub fn is_busy(&self) -> bool {
        matches!(self, SyncState::Downloading(_) | SyncState::Unpacking(_))
    }
}

/// What a running download sends back. One stream per worker, so a message can only ever be about
/// the game that worker has.
#[derive(Debug, Clone)]
pub enum Event {
    Progress(i64, f32),
    /// Unpacking an archive that arrived, 0.0-1.0 of its contents.
    Unpacking(i64, f32),
    /// Boxed because this is the one large variant of a message enum that is cloned on every send.
    Finished(i64, Result<Box<Installed>, String>),
}

/// "412 MB", "1.2 GB" — a figure read at a glance, not accounted to the byte.
pub fn human_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let bytes = bytes as f64;
    if bytes >= 1024.0 * 1024.0 * MB {
        format!("{:.1} TB", bytes / (1024.0 * 1024.0 * MB))
    } else if bytes >= 1024.0 * MB {
        format!("{:.1} GB", bytes / (1024.0 * MB))
    } else if bytes >= MB {
        format!("{:.0} MB", bytes / MB)
    } else {
        format!("{:.0} KB", (bytes / 1024.0).max(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_at_a_glance() {
        assert_eq!(human_bytes(300), "1 KB");
        assert_eq!(human_bytes(412 * 1024 * 1024), "412 MB");
        assert_eq!(human_bytes(1288 * 1024 * 1024), "1.3 GB");
    }
}
