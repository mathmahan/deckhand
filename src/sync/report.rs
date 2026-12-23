//! What a sync did, save by save.

use std::path::PathBuf;

use super::standalone;
use crate::romm::ApiError;

/// What one run did.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// The folder the saves were read from.
    pub folder: PathBuf,
    pub in_sync: usize,
    pub pushed: Vec<String>,
    pub pulled: Vec<String>,
    /// Saves that changed on both sides, each naming the side that was kept.
    pub conflicts: Vec<String>,
    /// Saves no game in the library is named for, or that several games are.
    pub unmatched: Vec<String>,
    /// Pushes RomM put off. The next run tries them again.
    pub deferred: Vec<String>,
    /// Local copies of saves RomM removed, each saying where the copy was set aside.
    pub removed: Vec<String>,
    /// Saves RomM offered that this device has nowhere to put — no core known to file one under.
    pub homeless: Vec<String>,
    pub failed: Vec<String>,
    /// Save states newer than any this device's core has, which another core made and this one
    /// cannot load, left on RomM — each saying which core — see [`super::states::Core`].
    pub other_cores: Vec<String>,
    /// RetroArch states sent up with no picture beside them: RetroArch's state pictures are off
    /// (see [`super::retroarch::StatePictures`]), and RomM shows the state without one.
    pub pictureless: usize,
    /// Anything else worth saying about the run that is not a count — why nothing happened, say.
    pub notes: Vec<String>,
    /// Every file on this device the run wrote or took away. What the window's watcher is told, so
    /// a sync's own writes are not read back as changes to sync again — and only those, leaving a
    /// save a game wrote while the sync ran the news it is. See [`crate::sync::watch::Watcher::wrote`].
    pub written: Vec<PathBuf>,
    /// What happened to each save and state, one entry each, in the order it happened — what the
    /// save sync page lists, game by game. The lists above say the same in a line each.
    pub events: Vec<Event>,
}

/// What happened to one save or state in a run.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// The game whose save it is, where the run knew; None where only its name says — see
    /// [`super::game_of`].
    pub rom_id: Option<i64>,
    /// Its name: the file here, or what it goes up to RomM as.
    pub name: String,
    /// A save state, rather than the game's own save.
    pub state: bool,
    pub happened: Happened,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Happened {
    /// Sent up to RomM.
    Up,
    /// Brought down from RomM.
    Down,
    /// The same on both sides already.
    InSync,
    /// Changed here and on RomM: which side was kept, and where this device's went when RomM's was.
    Settled { kept_here: bool, aside: Option<PathBuf> },
    /// Left as it is, and why.
    LeftAlone(String),
    /// Could not be synced, and why.
    Failed(String),
}

/// What a save no game in the library is named for is left with.
pub const NO_GAME: &str = "No game in the library is named for it";

impl Report {
    /// Fold another run's outcome into this one — a game's states into its save's report.
    pub(super) fn absorb(&mut self, other: Report) {
        self.in_sync += other.in_sync;
        self.pushed.extend(other.pushed);
        self.pulled.extend(other.pulled);
        self.conflicts.extend(other.conflicts);
        self.unmatched.extend(other.unmatched);
        self.deferred.extend(other.deferred);
        self.removed.extend(other.removed);
        self.homeless.extend(other.homeless);
        self.failed.extend(other.failed);
        self.other_cores.extend(other.other_cores);
        self.pictureless += other.pictureless;
        self.notes.extend(other.notes);
        self.written.extend(other.written);
        self.events.extend(other.events);
    }

    fn saw(&mut self, rom_id: Option<i64>, name: &str, state: bool, happened: Happened) {
        self.events.push(Event { rom_id, name: name.to_string(), state, happened });
    }

    /// A save sent up.
    pub(crate) fn up(&mut self, rom_id: Option<i64>, name: &str, state: bool) {
        self.pushed.push(name.to_string());
        self.saw(rom_id, name, state, Happened::Up);
    }

    /// A save brought down.
    pub(crate) fn down(&mut self, rom_id: Option<i64>, name: &str, state: bool) {
        self.pulled.push(name.to_string());
        self.saw(rom_id, name, state, Happened::Down);
    }

    /// A save the same on both sides.
    pub(crate) fn agreed(&mut self, rom_id: Option<i64>, name: &str, state: bool) {
        self.in_sync += 1;
        self.saw(rom_id, name, state, Happened::InSync);
    }

    /// A save that could not be synced, and why.
    pub(crate) fn fail(&mut self, rom_id: Option<i64>, name: &str, state: bool, why: impl std::fmt::Display) {
        let why = why.to_string();
        self.failed.push(format!("{name}: {why}"));
        self.saw(rom_id, name, state, Happened::Failed(why));
    }

    /// Games whose saves were held back, each by its id and title — see [`standalone::held_back`].
    pub(super) fn held(&mut self, held: &[(i64, String, standalone::HeldBack)]) {
        for (rom_id, title, why) in held {
            self.fail(Some(*rom_id), title, false, &why.why);
        }
    }

    /// A save changed on both sides, settled — `said` in a line, for [`Report::conflicts`].
    pub(crate) fn settled(&mut self, rom_id: Option<i64>, name: &str, state: bool, kept_here: bool, aside: Option<PathBuf>, said: String) {
        self.conflicts.push(said);
        self.saw(rom_id, name, state, Happened::Settled { kept_here, aside });
    }

    /// A save left as it is, and why.
    pub(crate) fn left(&mut self, rom_id: Option<i64>, name: &str, state: bool, why: String) {
        self.saw(rom_id, name, state, Happened::LeftAlone(why));
    }

    /// One line, for the Settings row: only what happened, in the order it matters.
    pub fn summary(&self) -> String {
        let parts: Vec<String> = [
            (self.failed.len(), "failed"),
            (self.conflicts.len(), "settled"),
            (self.pushed.len(), "pushed"),
            (self.pulled.len(), "pulled"),
            (self.removed.len(), "removed"),
            (self.deferred.len(), "waiting on RomM"),
            (self.in_sync, "in sync"),
            (self.unmatched.len(), "not in the library"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        if parts.is_empty() { "no saves found".to_string() } else { parts.join(" · ") }
    }
}

/// A request failure, as one save's line in the report.
///
/// The client's messages are written for pairing, where a 404 means a stale code; here it means
/// RomM refused this save, and saying anything about pairing would send the user the wrong way.
pub fn describe(error: &ApiError) -> String {
    match error.status {
        400 | 404 | 422 => format!("RomM refused it (HTTP {})", error.status),
        _ => error.message.clone(),
    }
}
