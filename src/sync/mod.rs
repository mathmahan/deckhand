//! Two-way save sync with RomM. Every game downloaded here has its saves found, packed and put back
//! by argosy-sigil, whatever runs it — see [`units`]; RetroArch's other `.srm` files, of games
//! played here that were not downloaded through this app, sync as the files they are.
//!
//! A game's saves are a **playthrough**: a channel on RomM whose newest snapshot is the save, with
//! that moment's save states beside it as its bank. Every save this app sends goes through one, and
//! the engine that works out what a sync owes is [`channels`]. The rules it keeps:
//!
//! - **What changed is decided by content.** The agreement remembers, for each save, the hash of
//!   the content both sides last held and the snapshot that content was. A local file whose hash
//!   differs has changed here; a channel whose current is another snapshot has moved there. An
//!   mtime says when a file was written, not whether it holds anything new — a core rewriting
//!   unchanged SRAM on exit moves it — and clocks drift between devices.
//! - **A conflict is both sides changing**, and only that reaches a decision. A device that is
//!   merely behind the playthrough is not one: what is here is a moment the channel already holds,
//!   so it takes the newer save without being asked. A real conflict is settled newest-first, the
//!   one place a clock is read, and neither side is lost — RomM keeps the other as a branch of the
//!   playthrough, and a local copy that loses is copied aside before it is overwritten.
//! - **RomM 5.5 or later.** There is no second engine behind this one: a server with no save
//!   channels fails each sync, saying so, and nothing on this device is touched.
//! - **A sweep creates nothing.** [`run`] refreshes or pushes only saves already on this device: a
//!   game with a save on RomM and none here is left alone, because a sweep cannot tell whether that
//!   game is on this device at all. [`sync_game`] can — it is handed the game's content file — so it
//!   is the one that brings a save down to a device that has never had one.
//!
//! Where saves are and which core wrote them comes from [`retroarch`]; which game a save belongs to
//! comes from the library's file stems, so matching costs no request — see [`Matcher`]. The two
//! entry points are the Settings page's sweep and [`crate::cli`]'s launch wrapper.
//!
//! A game's save states go up inside its snapshot, as that moment's bank: a save and the states
//! that belonged with it are one moment, so they travel together and are never half-sent. Every
//! game a sweep syncs whose core it knows is banked, not only the ones a launch brackets, and a
//! state written while the window sat open therefore counts as its game changing — see [`banks`].
//! A standalone emulator's states are not a bank: they are files of the emulator's own naming
//! rather than slots, and go up beside the save through [`states`].
//!
//! A version of a game RomM keeps inside its folder — a hack, a translation — has playthroughs of its
//! own, by its file ([`crate::downloads::patched`]). Where its emulator would keep its save in the same
//! place as the game's, the two take turns there: see [`places`].
//!
//! A conflict is put to a [`Resolver`] when one is in scope — the window's chooser, around a launch
//! ([`with_resolver`]) — and otherwise keeps the newer side.

mod index;
pub mod leftovers;
pub(crate) mod names;
pub mod channels;
pub mod neutral;
pub mod device;
pub mod hash;
pub mod places;
pub mod progress;
pub mod threads;
pub mod standalone;
pub mod states;
pub mod units;
pub use names::{format_timestamp, parse_timestamp};
#[cfg(test)]
#[cfg(test)]
mod scenarios;
pub mod retroarch;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use md5::{Digest, Md5};

use crate::config::Connection;
use crate::library::{Library, Stamp};
use crate::romm::models::ChannelKey;
use crate::romm::{ApiError, RommClient};
use index::{Entry, Index};
use retroarch::{GameSaves, Install, LocalSave};
use threads::{Place, Thread};

/// A save that changed on both sides since they last agreed, as it is put to whoever decides.
#[derive(Debug, Clone)]
pub struct Conflict {
    /// The save's file name — `Golden Tactics (USA).srm`, `Golden Tactics (USA).state2`.
    pub name: String,
    pub local_time: Option<SystemTime>,
    pub remote_time: Option<SystemTime>,
    pub local_bytes: u64,
    /// Which side is newer by the clocks — what is kept when nobody is asked.
    pub newer: Choice,
}

/// Which side of a [`Conflict`] is kept. The other is never lost: RomM keeps its copy in the game's
/// history, and this device's goes to `save-backups/` first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Local,
    Remote,
}

/// Something that answers a [`Conflict`] — the window's chooser, around a launch.
pub type Resolver = std::sync::Arc<dyn Fn(Conflict) -> std::pin::Pin<Box<dyn std::future::Future<Output = Choice> + Send>> + Send + Sync>;

tokio::task_local! {
    /// The resolver for a sync running inside [`with_resolver`]. Everything else — a sweep, the
    /// launch wrapper — keeps the newer side without asking: nobody is there to ask.
    static RESOLVER: Resolver;
}

/// Run `work` with conflicts put to `resolver`.
pub async fn with_resolver<F: std::future::Future>(resolver: Resolver, work: F) -> F::Output {
    RESOLVER.scope(resolver, work).await
}

/// A resolver that keeps RomM's side of every conflict, asking nobody: for a launch of a version whose
/// saves here are another's — see [`places::Taken::borrowed`].
pub fn take_romms() -> Resolver {
    std::sync::Arc::new(|_| Box::pin(async { Choice::Remote }))
}

/// Decide a conflict: the resolver in scope if there is one, else the newer side. Unknown times keep
/// this device's — RomM holds the other in its history regardless.
pub(crate) async fn choose(name: &str, local_time: Option<SystemTime>, remote_time: Option<SystemTime>, local_bytes: u64) -> Choice {
    let newer = if matches!((remote_time, local_time), (Some(r), Some(l)) if r > l) { Choice::Remote } else { Choice::Local };
    let conflict = Conflict { name: name.to_string(), local_time, remote_time, local_bytes, newer };
    match RESOLVER.try_with(|r| r.clone()) {
        Ok(resolver) => resolver(conflict).await,
        Err(_) => newer,
    }
}

/// One build of one game, as a save is matched against it: the rom, the file name RomM holds it
/// under (without extension), and the system it is filed under.
#[derive(Debug, Clone)]
pub struct Build {
    pub rom_id: i64,
    pub stem: String,
    pub system_id: String,
    /// When the rom entered RomM, for a tile's own rom — see [`Stamp::born`].
    pub born: Option<String>,
    /// For a version RomM keeps inside a game's folder, the rom it is inside: `rom_id` is then this
    /// device's own id for it, and `stem` the file here — see [`crate::downloads::patched`].
    pub inside: Option<Inside>,
}

/// The rom a version is inside — what RomM knows it by, and what says it is still there.
#[derive(Debug, Clone, PartialEq)]
pub struct Inside {
    pub rom_id: i64,
    pub stamp: Stamp,
}

impl Build {
    /// Which rom this is — what a save synced as it records, and is held to after. A version is that
    /// file of its rom for as long as the rom is the same one.
    pub fn stamp(&self) -> Stamp {
        match &self.inside {
            Some(inside) => inside.stamp.clone(),
            None => Stamp { stem: self.stem.clone(), born: self.born.clone() },
        }
    }

    /// The rom RomM knows this by.
    pub fn rom(&self) -> i64 {
        self.inside.as_ref().map_or(self.rom_id, |inside| inside.rom_id)
    }
}

/// The stamp of the build `rom_id` among `builds`.
pub fn stamp_of(builds: &[Build], rom_id: i64) -> Option<Stamp> {
    builds.iter().find(|b| b.rom_id == rom_id).map(Build::stamp)
}

/// Every build of every game in `library` — siblings too, since a save made with a regional build
/// belongs to that build's rom, not the tile's — and every version of one among `here`, what is
/// downloaded: only this device knows of those.
pub fn builds<'a>(library: &Library, here: impl IntoIterator<Item = &'a crate::downloads::Installed>) -> Vec<Build> {
    let versions = here.into_iter().filter_map(|installed| {
        Some(Build {
            rom_id: installed.rom_id,
            // The file here, which its saves are named after. RomM's name for it may be another's.
            stem: crate::launch::target(installed).file_stem()?.to_str()?.to_string(),
            system_id: installed.system_id.clone(),
            born: None,
            inside: Some(Inside { rom_id: installed.inside?, stamp: installed.stamp.clone()? }),
        })
    });
    library
        .all_games().iter()
        .flat_map(|game| {
            game.file_stems.iter().map(|(rom_id, stem)| Build {
                rom_id: *rom_id,
                stem: stem.clone(),
                system_id: game.system_id.clone(),
                born: game.created_at.clone().filter(|_| *rom_id == game.rom_id),
                inside: None,
            })
        })
        .chain(versions)
        .collect()
}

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
    /// cannot load, left on RomM — each saying which core — see [`states::Core`].
    pub other_cores: Vec<String>,
    /// RetroArch states sent up with no picture beside them: RetroArch's state pictures are off
    /// (see [`retroarch::StatePictures`]), and RomM shows the state without one.
    pub pictureless: usize,
    /// Anything else worth saying about the run that is not a count — why nothing happened, say.
    pub notes: Vec<String>,
    /// Every file on this device the run wrote or took away. What the window's watcher is told, so
    /// a sync's own writes are not read back as changes to sync again — and only those, leaving a
    /// save a game wrote while the sync ran the news it is. See [`crate::watch::Watcher::wrote`].
    pub written: Vec<PathBuf>,
    /// What happened to each save and state, one entry each, in the order it happened — what the
    /// save sync page lists, game by game. The lists above say the same in a line each.
    pub events: Vec<Event>,
}

/// What happened to one save or state in a run.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// The game whose save it is, where the run knew; None where only its name says — see
    /// [`game_of`].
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

/// The game a save named `name` is the save of, by the library's file stems, as a sweep matches
/// them — for an [`Event`] the run could only name. None for no game, or several.
pub fn game_of(builds: &[Build], name: &str) -> Option<i64> {
    // The longest stem the name starts with, then a dot: a state's name runs on past the save's
    // (`.slot2.retroarch.deckhand.state`), and a name can hold dots of its own (`Vol. 3`).
    let name = name.to_lowercase();
    let named = |b: &&Build| name.strip_prefix(&b.stem.to_lowercase()).is_some_and(|rest| rest.starts_with('.'));
    let longest = builds.iter().filter(named).map(|b| b.stem.len()).max()?;
    let mut found = builds.iter().filter(named).filter(|b| b.stem.len() == longest).map(|b| b.rom_id);
    let first = found.next()?;
    found.all(|other| other == first).then_some(first)
}

impl Report {
    /// Fold another run's outcome into this one — a game's states into its save's report.
    fn absorb(&mut self, other: Report) {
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
    fn held(&mut self, held: &[(i64, String, standalone::HeldBack)]) {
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

/// Find RetroArch and sync every save on this device — the whole of what "Sync now" does: RetroArch's
/// saves, and every game downloaded here, whatever runs it.
///
/// `store` is where the index and the copies of overwritten saves are kept.
///
/// `changed`, when given, narrows it to the games those files are saves of — what the window's
/// watcher asks for after a save was written, rather than every save on the device again.
pub async fn sync_retroarch(
    client: RommClient,
    connection: Connection,
    settings: crate::config::Settings,
    builds: Vec<Build>,
    store: PathBuf,
    changed: Option<Vec<PathBuf>>,
) -> Result<Report, String> {
    let install = retroarch::locate(settings.retroarch_config.as_deref())?.with_content_dirs(crate::downloads::content_dirs(&store));
    let games = games_here(settings, store.clone(), connection.host.clone()).await;
    run(&client, &connection, &install, &builds, &store, &games, changed.as_deref()).await
}

/// Every game downloaded here from `host`, worked out as a launch works it out — which reads ES-DE's
/// tables, so off the async threads.
pub async fn games_here(settings: crate::config::Settings, store: PathBuf, host: String) -> Vec<crate::launch::Plan> {
    tokio::task::spawn_blocking(move || {
        crate::downloads::installed(&store, &host).iter().map(|installed| crate::launch::Plan::new(&settings, installed)).collect()
    })
    .await
    .unwrap_or_default()
}

/// Sync every save `install` holds against RomM, and every save of `games` — the games downloaded
/// here — each through its own playthrough ([`channels`]).
///
/// The downloaded games are what RomM is asked about beyond the saves on disk, so a save one of them
/// has on RomM and not here comes down — into the folder of the core that runs it, or the standalone
/// emulator's own. Each of those games also brings its save states, which go up inside the snapshot
/// as its bank; see [`banks`].
///
/// An error is only for a run that could not start — RetroArch's folder unreadable, RomM's save
/// list unreachable. A single save that fails is reported in the [`Report`] and the run goes on.
pub async fn run(
    client: &RommClient,
    connection: &Connection,
    install: &Install,
    builds: &[Build],
    store: &Path,
    games: &[crate::launch::Plan],
    changed: Option<&[PathBuf]>,
) -> Result<Report, String> {
    let _one_at_a_time = threads::exclusive(store).await?;
    let saves = install.saves();
    let matcher = Matcher::new(builds);
    let index = Index::load(store.join("save-index.json"));
    let mut unmatched = Vec::new();
    // One save per game: RomM pairs a game's save on its slot, and a game played under two cores has
    // a copy in each core's folder. The one played last is the one that syncs.
    let mut chosen: HashMap<i64, &LocalSave> = HashMap::new();
    for save in &saves {
        let Match::One(rom_id) = rom_of(&matcher, &index, save) else {
            unmatched.push(file_name(&save.path));
            continue;
        };
        let newer = |other: &&LocalSave| modified(&save.path) > modified(&other.path);
        if chosen.get(&rom_id).is_none_or(newer) {
            chosen.insert(rom_id, save);
        }
    }
    let mut others = saves.len() - unmatched.len() - chosen.len();
    let mut threads: Vec<Thread> =
        chosen.into_iter().map(|(rom_id, save)| retroarch_thread(rom_id, matcher.stamp(rom_id), save)).collect();

    // The downloaded games, each as its launch runs it: the core's own save over whichever copy the
    // folders turned up, and a standalone emulator's sets.
    let mut notes = Vec::new();
    let mut sets = HashMap::new();
    // Each held to what the library has under its id: a record whose id a rebuilt RomM gave to
    // another game is reconciled when the window loads the library, and until then its saves wait
    // rather than going up as that game's.
    let games: Vec<&crate::launch::Plan> = games.iter().filter(|g| matcher.holds(g)).collect();
    // Games whose saves no engine can be trusted with as they lie — see [`standalone::held_back`]:
    // left alone both ways, RomM not asked about them, and each a failure the player is told of.
    let mut held: Vec<(i64, String, standalone::HeldBack)> = Vec::new();
    let mut apart: Vec<(i64, String, String)> = Vec::new();
    // Nor to be told whose they are, where what says so can't be read — a failure, unlike the rest.
    let mut untold: Vec<(i64, String, String)> = Vec::new();
    for game in &games {
        if let Some(why) = held_back(game) {
            held.push((game.rom_id, game.title.clone(), why));
            continue;
        }
        let stamp = matcher.stamp(game.rom_id).or_else(|| game.stamp.clone());
        // Another version's saves are where this one's would be: not this one's to send, or to write
        // over.
        let left = match away(store, Ok(install), &game.game(), game.rom_id) {
            Ok(None) => None,
            Ok(Some(why)) => Some((&mut apart, why)),
            Err(why) => Some((&mut untold, why)),
        };
        if let Some((list, why)) = left {
            threads.retain(|t| t.rom_id != game.rom_id);
            list.push((game.rom_id, game.title.clone(), why));
            continue;
        }
        // Through sigil, whatever runs it — see [`units`]. The engine before is what a game sigil
        // cannot take keeps.
        let found = runner(game).map(|runner| units::thread(units::Game::of(game, stamp.as_ref()), runner, Ok(install)));
        if let Some(found) = found {
            match found {
                Ok(thread) => {
                    // A copy the folders turned up for this game that is not this unit's — another
                    // core's folder — is set down again, and counted with the rest left as they are.
                    others += threads.iter().filter(|t| t.rom_id == game.rom_id && !thread.covers(&t.paths())).count();
                    threads.retain(|t| t.rom_id != game.rom_id);
                    threads.push(thread);
                    continue;
                }
                Err(why) => notes.push(format!("{}: synced as before sigil, since {why}", game.title)),
            }
        }
        match game.emulator.syncs() {
            Some(core) => {
                let saves = install.for_game(&game.rom, core).game_saves(&game.rom, core);
                if let Some(save) = launched(&saves) {
                    // A copy the folders turned up for this game that the launch would not read —
                    // another core's folder — is set down again, and counted with the rest that are
                    // left as they are rather than disappearing from the run without a word.
                    let elsewhere = |t: &Thread| !matches!(&t.place, Place::File(path) if *path == save.path);
                    others += threads.iter().filter(|t| t.rom_id == game.rom_id).filter(|t| elsewhere(t)).count();
                    threads.retain(|t| t.rom_id != game.rom_id);
                    threads.push(retroarch_thread(game.rom_id, stamp, save));
                }
            }
            None => {
                let crate::launch::Emulator::Other(name) = &game.emulator else { continue };
                let Some(emulator) = standalone::Emulator::for_launch(&game.system, name) else { continue };
                match standalone::threads(emulator, &game.rom, &game.title, game.rom_id, stamp.as_ref()) {
                    Ok(found) => threads.extend(found),
                    Err(why) => notes.push(format!("{}: {why}", game.title)),
                }
                sets.insert(game.rom_id, (emulator, *game, stamp));
            }
        }
    }
    // Each game's save states, to go up inside its snapshot — see [`banks`]. A sweep's bank is
    // keyed by the core the game's launch would run, which is what decides whether a state loads
    // anywhere else; a game whose core nothing names has no bank, and its save goes on alone.
    let banks = banks(install, &games);

    // Only what changed: those games' saves and states, and RomM asked about those games alone. A
    // watcher's sync after one save was written once read, zipped and hashed every save on the
    // device.
    //
    // A state counts as its game changing, the same as a save: the two are one snapshot. A state
    // written while the window is open would otherwise wait for the next launch of its game, and
    // the watcher looks over RetroArch's state folder too.
    if let Some(changed) = changed {
        let touched: HashSet<i64> = threads
            .iter()
            .filter(|t| t.covers(changed) || banks.get(&t.rom_id).is_some_and(|here| here.holds_any(changed)))
            .map(|t| t.rom_id)
            .collect();
        threads.retain(|t| touched.contains(&t.rom_id));
        // A held game is told of again when its own cards were written, not on every change.
        held.retain(|(.., why)| why.cards.iter().any(|card| changed.iter().any(|path| path.starts_with(card))));
        unmatched.clear();
        if threads.is_empty() {
            let mut report = Report { folder: install.saves.clone(), ..Report::default() };
            report.held(&held);
            return Ok(report);
        }
    }
    let others = if changed.is_some() { 0 } else { others };

    // Every save on this device goes through its channel, the same engine a launch uses — a save
    // pushed outside a channel is a save the channel engine would never see again.
    let (of_channel, keyless) = with_channel_keys(client, connection, store, threads, &banks).await;
    let mut report = Report { folder: install.saves.clone(), ..channels::sync(client, connection, store, of_channel).await? };
    for name in &unmatched {
        report.left(None, name, false, NO_GAME.into());
    }
    // Not of a sync after one save changed, which is about that save.
    for (rom_id, title, why) in apart.into_iter().filter(|_| changed.is_none()) {
        report.left(Some(rom_id), &title, false, why);
    }
    for (rom_id, title, why) in untold.into_iter().filter(|_| changed.is_none()) {
        report.fail(Some(rom_id), &title, false, &why);
    }
    report.unmatched = unmatched;
    report.notes.extend(notes);
    report.notes.extend(keyless);
    if others > 0 {
        report.notes.push(format!("{others} older copies kept under another core's folder were left as they are"));
    }
    report.held(&held);
    Ok(report)
}

/// Where each game among `games` keeps its save states, keyed by rom — what a sweep sends as the
/// snapshot's bank.
///
/// Only a game RetroArch runs has one: the bank is one core's, and the core is what a launch of the
/// game would run. A standalone emulator's states are not a bank — they are files of their own,
/// named by the emulator rather than slotted — and go up as they always have.
fn banks(install: &Install, games: &[&crate::launch::Plan]) -> HashMap<i64, channels::Here> {
    let mut banks = HashMap::new();
    for game in games {
        let Some(core) = game.emulator.syncs() else { continue };
        let install = install.for_game(&game.rom, core);
        let (Ok(dir), Some(stem)) = (install.game_states_dir(&game.rom, core), game.rom.file_stem().and_then(|s| s.to_str())) else {
            continue;
        };
        let core = states::Core::of(core, &install).tag().to_string();
        banks.insert(game.rom_id, channels::Here { dir, stem: stem.to_string(), core });
    }
    banks
}

/// What runs `game`, as [`units`] takes it — None for an emulator whose saves are not synced.
fn runner(game: &crate::launch::Plan) -> Option<units::Runner<'_>> {
    runs_on(&game.system, &game.emulator)
}

fn runs_on<'a>(system: &str, emulator: &'a crate::launch::Emulator) -> Option<units::Runner<'a>> {
    match emulator {
        crate::launch::Emulator::Other(name) => standalone::Emulator::for_launch(system, name).map(units::Runner::Standalone),
        emulator => emulator.syncs().map(units::Runner::RetroArch),
    }
}

/// A game a launch worked out, as [`units`] takes it.
fn as_unit(game: &crate::playing::Game, rom_id: i64) -> units::Game<'_> {
    units::Game { rom_id, rom: &game.rom, system: &game.system, title: &game.title, stamp: game.stamp.as_ref() }
}

/// Why the saves where `game` keeps its own are not this build's now, or an error where that can't be
/// told — see [`places::elsewhere`].
pub fn away(store: &Path, install: Result<&Install, &str>, game: &crate::playing::Game, rom_id: i64) -> Result<Option<String>, String> {
    let Some(runner) = runs_on(&game.system, &game.emulator) else { return Ok(None) };
    places::elsewhere(store, as_unit(game, rom_id), runner, install)
}

/// Put `game`'s own saves where its emulator looks for them, where another version of it has its there
/// — see [`places::take`]. Before the game is played, and before a save of it is put back.
pub async fn take_place(
    store: &Path,
    install: Result<&Install, &str>,
    game: &crate::playing::Game,
    rom_id: i64,
) -> Result<places::Taken, String> {
    let Some(runner) = runs_on(&game.system, &game.emulator) else { return Ok(places::Taken::default()) };
    // Saves no engine can be trusted with as they lie are not moved either: the sync says so.
    if let units::Runner::Standalone(emulator) = runner
        && standalone::held_back(emulator, &game.rom).is_some()
    {
        return Ok(places::Taken::default());
    }
    places::take(store, as_unit(game, rom_id), runner, install, game.inside.unwrap_or(rom_id)).await
}

/// Why `game`'s saves are held back from syncing, where they are — see [`standalone::held_back`].
fn held_back(game: &crate::launch::Plan) -> Option<standalone::HeldBack> {
    let crate::launch::Emulator::Other(name) = &game.emulator else { return None };
    standalone::held_back(standalone::Emulator::for_launch(&game.system, name)?, &game.rom)
}

/// The game a local save belongs to: the one it was matched to before, else by its name.
fn rom_of(matcher: &Matcher, index: &Index, save: &LocalSave) -> Match {
    // A save matched once stays with that game: a rename in the library must not move it. Only while
    // the id is still that game, though — a rebuilt RomM gives its ids to whatever it scans first.
    // An entry from before stamps were kept vouches for its id by the save's name, which RetroArch
    // takes from the rom's file.
    let remembered = index.get(&save.path).filter(|e| match (&e.stamp, matcher.build(e.rom_id)) {
        (Some(stamp), Some(build)) => stamp.same_rom(&build.stamp()),
        (None, Some(build)) => keys(&save.stem).iter().zip(keys(&build.stem)).any(|(a, b)| *a == b),
        (_, None) => false,
    });
    remembered.map(|e| Match::One(e.rom_id)).unwrap_or_else(|| matcher.find(&save.stem, save.content_folder.as_deref()))
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The saves a downloaded game has on this device, as a launch of it reads them: its core's battery
/// save, or its standalone emulator's sets.
///
/// `install` is RetroArch's, which only a game RetroArch runs needs — a standalone emulator's game
/// goes on without one.
pub fn threads_of(install: Result<&Install, &str>, game: &crate::launch::Plan) -> Result<Vec<Thread>, String> {
    if let Some(held) = held_back(game) {
        return Err(held.why);
    }
    if let Some(runner) = runner(game)
        && let Ok(thread) = units::thread(units::Game::of(game, game.stamp.as_ref()), runner, install)
    {
        return Ok(vec![thread]);
    }
    match game.emulator.syncs() {
        Some(core) => {
            let install = install.map_err(str::to_string)?;
            let saves = install.for_game(&game.rom, core).game_saves(&game.rom, core);
            Ok(launched(&saves).map(|save| retroarch_thread(game.rom_id, game.stamp.clone(), save)).into_iter().collect())
        }
        None => {
            let crate::launch::Emulator::Other(name) = &game.emulator else { return Ok(Vec::new()) };
            let emulator = standalone::Emulator::for_launch(&game.system, name)
                .ok_or_else(|| format!("{name}'s saves aren't synced by this build"))?;
            standalone::threads(emulator, &game.rom, &game.title, game.rom_id, game.stamp.as_ref())
        }
    }
}

/// Put one snapshot of a channel's history back on this device — the Saves page's "go back to this
/// moment". See [`channels::restore`] for what that does and does not change.
///
/// `game` is the build on this device the snapshot belongs to, which says where its save and states
/// go. A snapshot of a game that is not installed has nowhere to land, so the caller checks that
/// first; here it reads as there being no thread for it.
pub async fn restore_snapshot(
    client: &RommClient,
    connection: &Connection,
    install: Result<&Install, &str>,
    store: &Path,
    game: &crate::launch::Plan,
    channel_id: &str,
    snapshot: &crate::romm::models::Snapshot,
) -> Result<Report, String> {
    let taken = take_place(store, install, &game.game(), game.rom_id).await?;
    if let Some(why) = taken.unknown {
        return Err(format!("its saves can't be told from the game's own: {why}"));
    }
    let job = one_job(client, connection, install, game).await?;
    let mut report = channels::restore(client, connection, store, &job, channel_id, snapshot).await?;
    report.written.extend(taken.written);
    Ok(report)
}

/// Start a playthrough of this game, from the save on this device or from nothing — see
/// [`channels::begin`].
pub async fn start_playthrough(
    client: &RommClient,
    connection: &Connection,
    install: Result<&Install, &str>,
    store: &Path,
    game: &crate::launch::Plan,
    label: &str,
    from: channels::Start,
) -> Result<Report, String> {
    let taken = take_place(store, install, &game.game(), game.rom_id).await?;
    if let Some(why) = taken.unknown {
        return Err(format!("its saves can't be told from the game's own: {why}"));
    }
    let job = one_job(client, connection, install, game).await?;
    let mut report = channels::begin(client, connection, store, &job, label, from).await?;
    report.written.extend(taken.written);
    Ok(report)
}

/// The one job a page's action works on: this game's own save, the channel key it hangs off, and
/// where its states live.
/// The one save a playthrough verb works on, out of what this game keeps on this device.
///
/// A playthrough holds one save. A game that keeps several separate ones — a memory card with a
/// folder per slot, say — has no single save to carry into a playthrough, and taking the first of
/// them would put one slot's progress in the playthrough and leave the rest behind. A sweep leaves
/// such a game alone and says so (`channels::one_save_each`); so does this, before anything is
/// made on RomM.
///
/// A game's saves as sigil reads them are one thread, however many files they are, which is the
/// whole point of a unit — so one is taken where it is there, and several only ever means the
/// separate saves a sweep would leave too.
fn one_thread(threads: &[Thread]) -> Result<&Thread, String> {
    match threads {
        [] => Err("there is no save on this device for this game".to_string()),
        [only] => Ok(only),
        several => several
            .iter()
            .find(|t| matches!(t.place, Place::Sigil(_)))
            .ok_or_else(|| channels::SEVERAL_SAVES.to_string()),
    }
}

async fn one_job(
    client: &RommClient,
    connection: &Connection,
    install: Result<&Install, &str>,
    game: &crate::launch::Plan,
) -> Result<channels::Job, String> {
    let threads = threads_of(install, game)?;
    let thread = one_thread(&threads)?;
    // `save_route` rather than the key alone: it is also the gate that says this RomM has save
    // channels at all, so a server too old to have them is told apart from one that answered 404
    // for a reason of its own.
    let key = save_route(client, connection, thread.rom_id).await?;
    // Where this game's states live here, when it keeps them in slots at all. Keyed by the core's
    // `tag`, exactly as a push keys the bank it sends — a bank read under another name would be a
    // different core's as far as the channel is concerned.
    let states = install.ok().zip(game.emulator.syncs()).and_then(|(install, core)| {
        let dir = install.game_states_dir(&game.rom, core).ok()?;
        let stem = game.rom.file_stem().and_then(|s| s.to_str())?.to_string();
        Some(channels::Here { dir, stem, core: states::Core::of(core, install).tag().to_string() })
    });
    Ok(channels::Job { thread: thread.clone(), key, states })
}

/// A RetroArch battery save as a thread of its game's `autosave` slot — the engine before sigil.
fn retroarch_thread(rom_id: i64, stamp: Option<Stamp>, save: &LocalSave) -> Thread {
    Thread {
        rom_id,
        stamp,
        name: file_name(&save.path),
        emulator: save.emulator.clone(),
        place: Place::File(save.path.clone()),
    }
}

/// Sync the save of one game — the one whose content file is `rom`, run by `core` when the caller
/// knows which. What a launcher calls before the game starts and after it exits.
///
/// Unlike [`run`], this may create a save: being handed the content file is proof the game is on
/// this device, so a save RomM holds for it comes down even when there is none here yet — the first
/// launch on a new device. Where it goes needs the core whenever RetroArch sorts saves by core; see
/// [`Install::game_saves`] for why that is never guessed.
#[allow(clippy::too_many_arguments)]
pub async fn sync_game(
    client: &RommClient,
    connection: &Connection,
    install: &Install,
    builds: &[Build],
    store: &Path,
    rom: &Path,
    core: Option<&str>,
) -> Result<Report, String> {
    let rom_id = find_rom(builds, rom)?;
    let system = builds.iter().find(|b| b.rom_id == rom_id).map(|b| b.system_id.clone()).unwrap_or_default();
    sync_rom(client, connection, install, store, rom, &system, core, rom_id, stamp_of(builds, rom_id).as_ref()).await
}

/// Whether RomM still holds, under `rom_id`, the game `is` recognises — asked of RomM itself before a
/// launch, or a launcher's hook, tells RomM anything under an id kept on this device.
///
/// What a launch goes by may be the library the window last read, days ago, and a RomM rebuilt since
/// gives the id to whatever it scanned into that place. Only another game there says no. A RomM that
/// cannot be asked — this device offline, say — or that has nothing under the id goes on as it would
/// have: there is no other game's slot to put the saves in, and the sync fails on its own if it
/// cannot reach RomM either.
pub async fn still_holds(client: &RommClient, conn: &Connection, rom_id: i64, is: &(dyn Fn(&Stamp) -> bool + Sync)) -> Result<(), String> {
    match client.fetch_rom_stamp(conn, rom_id).await {
        Ok(Some(now)) if !is(&now) => Err(format!(
            "RomM gives this game's id to \"{}\" now, so its saves and playtime stay off RomM — open Deckhand to find the game there again",
            now.stem
        )),
        _ => Ok(()),
    }
}

/// Which rom in the library `rom` is, by its file name and folder — for a caller handed only a file,
/// like a launcher's hook. The ROM's folder is the system's for any game not kept in a folder of its
/// own, which is what tells two games of one name on different systems apart.
pub fn find_rom(builds: &[Build], rom: &Path) -> Result<i64, String> {
    let name = file_name(rom);
    let stem = rom.file_stem().and_then(|s| s.to_str()).ok_or_else(|| format!("{name} is not a game file"))?;
    let folder = rom.parent().and_then(Path::file_name).and_then(|f| f.to_str());
    match Matcher::new(builds).find(stem, folder) {
        Match::One(id) => Ok(id),
        Match::None => Err(format!("{name} is not in the library Deckhand last loaded")),
        Match::Many => Err(format!("{name} matches more than one game in the library")),
    }
}

/// [`sync_game`] for a caller that already knows which rom `rom` is — a launch or a download from
/// the app, which have the rom id in hand. Skips the name match, which is what would otherwise turn
/// a game kept in a folder of its own, or one whose title two systems share, into "not in the
/// library".
///
/// The save goes up as a moment of the game's playthrough, with its save states as that moment's
/// bank ([`channels`]). It opens no RomM sync session, so the play session a launch just ended is
/// the caller's to post. `system` is the game's, ES-DE's name or RomM's: what tells sigil which
/// console's saves these are.
#[allow(clippy::too_many_arguments)]
pub async fn sync_rom(
    client: &RommClient,
    connection: &Connection,
    install: &Install,
    store: &Path,
    rom: &Path,
    system: &str,
    core: Option<&str>,
    rom_id: i64,
    stamp: Option<&Stamp>,
) -> Result<Report, String> {
    let _one_at_a_time = threads::exclusive(store).await?;
    // The game's overrides, if its core has any, decide where its saves and states are.
    let install = &install.for_game(rom, core);
    let name = file_name(rom);
    let saves = install.game_saves(rom, core);
    let folder = saves.target.as_ref().or(saves.existing.first()).and_then(|s| s.path.parent()).unwrap_or(&install.saves);

    let title = rom.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let game = units::Game { rom_id, rom, system, title: &title, stamp };
    let mut notes = Vec::new();
    let (threads, folder): (Vec<Thread>, PathBuf) = match units::thread(game, units::Runner::RetroArch(core), Ok(install)) {
        Ok(thread) => {
            let root = match &thread.place {
                Place::Sigil(unit) => unit.request.root.clone(),
                _ => folder.to_path_buf(),
            };
            (vec![thread], root)
        }
        Err(why) => {
            notes.push(format!("{name}: synced as before sigil, since {why}"));
            (launched(&saves).map(|save| retroarch_thread(rom_id, stamp.cloned(), save)).into_iter().collect(), folder.to_path_buf())
        }
    };
    // Nothing to work on: no save here and nowhere to put one. Worth saying, because the usual
    // cause is fixable — see the note below.
    let nowhere = threads.is_empty() && saves.existing.is_empty() && saves.target.is_none();
    let key = save_route(client, connection, rom_id).await?;
    // A snapshot is a save and a bank at one moment, so the states go up with the save rather than
    // after it. Where the state folder cannot be worked out there is no bank to send, and the note
    // below says so.
    let bank = install.game_states_dir(rom, core).ok().and_then(|dir| {
        let stem = rom.file_stem().and_then(|s| s.to_str())?;
        Some(channels::Here { dir, stem: stem.to_string(), core: states::Core::of(core, install).tag().to_string() })
    });
    // The game's save is a channel's newest snapshot — see [`channels`].
    let of_channel = threads.into_iter().map(|thread| channels::Job { thread, key, states: bank.clone() }).collect();
    let mut report = Report { folder: folder.clone(), ..channels::sync(client, connection, store, of_channel).await? };
    report.notes.extend(notes);
    if nowhere {
        report.notes.push(format!(
            "{name} has no save here yet, and RetroArch files saves by core — without knowing which core \
             runs it there is nowhere to put the playthrough's"
        ));
    }

    // The states went up inside the snapshot, as its bank. Where the state folder could not be
    // worked out there was no bank to send, and that is said here rather than passing in silence.
    if bank.is_none()
        && let Err(why) = install.game_states_dir(rom, core)
    {
        report.notes.push(format!("{name}'s save states are not synced: {why}"));
    }
    Ok(report)
}

/// The channel a game's save goes through, as the key RomM files it by.
///
/// Save sync needs RomM 5.5 or later, where a game's save is a channel's newest snapshot. A server
/// before that has no channels at all, and there is no second engine behind this one any more: the
/// sync fails, saying so, and nothing on this device is touched.
///
/// The key is the game's as RomM files it: one of its files, chosen by RomM's own rule, or the game
/// itself for a physical one — see [`crate::romm::models::RomDetail::channel_key`]. A game RomM
/// holds no file for and does not call physical has nowhere to hang a channel, which is a failure
/// too: there is nothing left to write such a save to.
///
/// One `GET /api/roms/{id}` per sync, which a launch can afford. A whole-device sweep cannot — it
/// would be one per game — so it takes the channel from [`channels::Agreed`] where a game has
/// synced before, and asks only about the games that have not; see [`with_channel_keys`].
async fn save_route(client: &RommClient, conn: &Connection, rom_id: i64) -> Result<ChannelKey, String> {
    needs_channels(client, conn).await?;
    channel_key_of(client, conn, rom_id)
        .await?
        .ok_or_else(|| "RomM holds no file of this game for its save channel to hang off".to_string())
}

/// What a sync says when RomM is too old for save channels.
pub const NEEDS_5_5: &str =
    "Save sync needs RomM 5.5 or later, where a game's saves are a playthrough's. This server has no \
     save channels, so nothing was sent or changed here.";

/// That this RomM has save channels, from the one block that says so — the gate every sync passes.
async fn needs_channels(client: &RommClient, conn: &Connection) -> Result<(), String> {
    let sync = client
        .save_sync(conn)
        .await
        .map_err(|e| format!("Could not ask RomM what its save sync can do: {}", describe(&e)))?;
    sync.map(|_| ()).ok_or_else(|| NEEDS_5_5.to_string())
}

/// The channel key for one game, asked of RomM. None for a game RomM holds no file of and does not
/// call physical, which has nowhere to hang a channel.
async fn channel_key_of(client: &RommClient, conn: &Connection, rom_id: i64) -> Result<Option<ChannelKey>, String> {
    // A version is one file, and its id says which.
    if let Some(key) = crate::downloads::patched::key_of(rom_id) {
        return Ok(Some(key));
    }
    Ok(client
        .fetch_rom_detail(conn, rom_id)
        .await
        .map_err(|e| format!("Could not read the game on RomM: {}", describe(&e)))?
        .channel_key())
}

/// Each of `threads` with the channel key for its game, and a note for any game that has none.
///
/// A channel hangs off one of a game's files, and only `GET /api/roms/{id}` says which files a game
/// has — so a sweep that asked after every game would be one request per game, every time. It does
/// not have to: the key is kept with the agreement a sync records
/// ([`channels::Agreed::key`]), so once a game has synced through its channel the answer is on
/// disk. Only a game that has not is asked about, a few at a time.
async fn with_channel_keys(
    client: &RommClient,
    conn: &Connection,
    store: &Path,
    threads: Vec<Thread>,
    banks: &HashMap<i64, channels::Here>,
) -> (Vec<channels::Job>, Vec<String>) {
    use futures::StreamExt;

    let memory = channels::Memory::load(store.join(channels::MEMORY_FILE));
    let mut known: HashMap<i64, ChannelKey> = HashMap::new();
    for thread in &threads {
        if let Some(key) = memory.of(thread).and_then(|a| a.key_for(thread.rom_id, thread.stamp.as_ref())) {
            known.insert(thread.rom_id, key);
        }
    }
    let mut ask: Vec<i64> = threads.iter().map(|t| t.rom_id).filter(|id| !known.contains_key(id)).collect();
    ask.sort_unstable();
    ask.dedup();
    let found: Vec<(i64, Result<Option<ChannelKey>, String>)> = futures::stream::iter(ask)
        .map(|rom_id| async move { (rom_id, channel_key_of(client, conn, rom_id).await) })
        .buffer_unordered(crate::romm::FETCH_PARALLELISM)
        .collect()
        .await;

    let mut notes = Vec::new();
    for (rom_id, key) in found {
        match key {
            Ok(Some(key)) => {
                known.insert(rom_id, key);
            }
            Ok(None) => notes.push(format!("rom {rom_id}: RomM holds no file of it for its save channel to hang off")),
            Err(why) => notes.push(format!("rom {rom_id}: {why}")),
        }
    }
    let mut of_channel = Vec::with_capacity(threads.len());
    for thread in threads {
        match known.get(&thread.rom_id) {
            Some(key) => {
                let states = banks.get(&thread.rom_id).cloned();
                of_channel.push(channels::Job { thread, key: *key, states });
            }
            // Its game has a note above already; the save stays as it is rather than going up
            // outside every channel.
            None => continue,
        }
    }
    (of_channel, notes)
}

/// The save a launch syncs: the file the core about to run reads, when it is on disk; else the one
/// played last; else where the core will look, for RomM's to go.
fn launched(saves: &GameSaves) -> Option<&LocalSave> {
    let target = saves.target.as_ref();
    target
        .filter(|t| t.path.is_file())
        .or_else(|| saves.existing.iter().max_by_key(|s| modified(&s.path)))
        .or(target)
}

/// One run's state: the connection, the index it updates, and the report it fills.
struct Run<'a> {
    client: &'a RommClient,
    connection: &'a Connection,
    index: Index,
    backups: PathBuf,
    report: Report,
    /// Which rom the game whose saves these are is — see [`Entry::follows`]. None in a run over
    /// several games' that has not been told.
    stamp: Option<Stamp>,
}

impl<'a> Run<'a> {
    /// A run over its own index — states keep theirs apart from saves', since a slot and a save
    /// are different files with different histories on RomM.
    fn with_index(client: &'a RommClient, connection: &'a Connection, store: &Path, folder: PathBuf, index: &str) -> Self {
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
    fn stamped(mut self, stamp: Option<Stamp>) -> Self {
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
    fn reaffirm(&mut self, key: &Path, rom_id: i64) {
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
    fn back_up(&mut self, path: &Path, bytes: &[u8], name: &str) -> Option<PathBuf> {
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

/// Which game a save belongs to, by its name against every build's file name.
struct Matcher<'a> {
    builds: &'a [Build],
    /// Each build's place in `builds`, by rom id.
    roms: HashMap<i64, usize>,
    /// The same builds keyed three ways, tried in order, each looser than the last.
    forms: [HashMap<String, Vec<usize>>; 3],
}

enum Match {
    One(i64),
    None,
    Many,
}

impl<'a> Matcher<'a> {
    fn new(builds: &'a [Build]) -> Self {
        let mut forms: [HashMap<String, Vec<usize>>; 3] = Default::default();
        for (i, build) in builds.iter().enumerate() {
            for (form, key) in forms.iter_mut().zip(keys(&build.stem)) {
                form.entry(key).or_default().push(i);
            }
        }
        Self { builds, roms: builds.iter().enumerate().map(|(i, b)| (b.rom_id, i)).collect(), forms }
    }

    fn build(&self, rom_id: i64) -> Option<&Build> {
        self.roms.get(&rom_id).map(|&i| &self.builds[i])
    }

    fn stamp(&self, rom_id: i64) -> Option<Stamp> {
        self.build(rom_id).map(Build::stamp)
    }

    /// Whether `game`'s id is not another game's in the library — see
    /// [`crate::downloads::Installed::is`]. An id the library does not have at all is no sign of one:
    /// a system that failed to load says nothing about the games on it.
    fn holds(&self, game: &crate::launch::Plan) -> bool {
        self.build(game.rom_id).is_none_or(|b| game.is(&b.stamp()))
    }

    /// The exact name first, then without a disc tag, then without punctuation. A looser form is
    /// only tried because the stricter one named no game at all, so an exact match always wins.
    ///
    /// The same name on two systems is settled by `folder` — the content folder a save was sorted
    /// under, or a launched ROM's own folder, either of which is the system's for most games — and
    /// otherwise left unmatched rather than guessed.
    fn find(&self, stem: &str, folder: Option<&str>) -> Match {
        for (form, key) in self.forms.iter().zip(keys(stem)) {
            let Some(hits) = form.get(&key) else { continue };
            let roms = |filter: &dyn Fn(&Build) -> bool| {
                let mut ids: Vec<i64> =
                    hits.iter().map(|&i| &self.builds[i]).filter(|b| filter(b)).map(|b| b.rom_id).collect();
                ids.sort_unstable();
                ids.dedup();
                ids
            };
            let all = roms(&|_| true);
            if let [id] = all[..] {
                return Match::One(id);
            }
            if let Some(folder) = folder
                && let [id] = roms(&|b| b.system_id.eq_ignore_ascii_case(folder))[..]
            {
                return Match::One(id);
            }
            return Match::Many;
        }
        Match::None
    }
}

/// A name in the three forms [`Matcher`] compares.
fn keys(stem: &str) -> [String; 3] {
    [stem.to_lowercase(), names::without_disc(stem).to_lowercase(), names::punctuation_free(stem)]
}

/// A request failure, as one save's line in the report.
///
/// The client's messages are written for pairing, where a 404 means a stale code; here it means
/// RomM refused this save, and saying anything about pairing would send the user the wrong way.
pub(crate) fn describe(error: &ApiError) -> String {
    match error.status {
        400 | 404 | 422 => format!("RomM refused it (HTTP {})", error.status),
        _ => error.message.clone(),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn md5_hex(bytes: &[u8]) -> String {
    Md5::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Write `bytes` to `path` through a temporary file beside it, so a crash mid-write never leaves a
/// half-written save — or index — where the whole one was.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut temp = path.as_os_str().to_owned();
    temp.push(".deckhand-part");
    let temp = PathBuf::from(temp);
    // On the disk before it replaces the old copy: a rename that lands before the data would leave
    // an empty save after a power cut — a Deck's battery running out mid-sync, say.
    let mut file = fs::File::create(&temp)?;
    std::io::Write::write_all(&mut file, bytes)?;
    file.sync_all()?;
    drop(file);
    move_over(&temp, path).inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

/// Move the file `from`, whole and on the disk, over `to` beside it in one step.
pub(crate) fn move_over(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)?;
    // The rename on the disk too, not only the bytes it points at. A save whose rename is still in
    // the air when a Deck's battery goes flat comes back as the old file — while the index entry
    // written just after it, in another folder and so another batch of the journal, can be there
    // saying the new one is. The next sync would read the old save as progress made here and push it
    // over the newer one on RomM. A filesystem that will not open a directory for this (Windows)
    // is left as it was.
    if let Some(dir) = to.parent() {
        let _ = fs::File::open(dir).and_then(|dir| dir.sync_all());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stub_server;

    /// A playthrough holds one save, so a game that keeps several separate ones has none to carry
    /// into one — the same refusal a sweep gives it, before anything is made on RomM.
    #[test]
    fn a_playthrough_verb_takes_one_save_and_refuses_a_game_that_keeps_several() {
        let thread = |name: &str, place: Place| Thread {
            rom_id: 1,
            stamp: None,
            name: name.to_string(),
            emulator: "pcsx2".into(),
            place,
        };
        let file = |name: &str| thread(name, Place::File(PathBuf::from(name)));

        assert!(one_thread(&[]).unwrap_err().contains("no save on this device"));
        assert_eq!(one_thread(std::slice::from_ref(&file("a.srm"))).unwrap().name, "a.srm");
        assert_eq!(one_thread(&[file("a.srm"), file("b.srm")]).unwrap_err(), channels::SEVERAL_SAVES);
    }

    #[test]
    fn a_save_only_named_finds_its_game_by_the_librarys_stems() {
        let builds = [build(1, "Golden Tactics (USA)", "snes"), build(2, "Twin", "snes"), build(3, "Twin", "n64"), build(4, "Vol. 3", "nes"), build(5, "Vol", "nes")];
        assert_eq!(game_of(&builds, "Golden Tactics (USA).srm"), Some(1));
        assert_eq!(game_of(&builds, "golden tactics (usa).slot2.retroarch.deckhand.state"), Some(1), "a state's name, any case");
        assert_eq!(game_of(&builds, "Twin.srm"), None, "two games named alike: neither");
        assert_eq!(game_of(&builds, "Homebrew Thing.srm"), None);
        assert_eq!(game_of(&builds, "Vol. 3.srm"), Some(4), "a name with a dot of its own, over a shorter one");
    }

    fn build(rom_id: i64, stem: &str, system: &str) -> Build {
        Build { rom_id, stem: stem.into(), system_id: system.into(), born: None, inside: None }
    }

    fn found(matcher: &Matcher, stem: &str, folder: Option<&str>) -> Option<i64> {
        match matcher.find(stem, folder) {
            Match::One(id) => Some(id),
            Match::None | Match::Many => None,
        }
    }

    #[test]
    fn a_save_finds_its_build_by_name_including_a_sibling_build() {
        let builds = [build(1, "Golden Tactics (USA)", "snes"), build(2, "Golden Tactics (Japan)", "snes")];
        let matcher = Matcher::new(&builds);
        assert_eq!(found(&matcher, "Golden Tactics (USA)", None), Some(1));
        assert_eq!(found(&matcher, "golden tactics (japan)", None), Some(2));
        assert_eq!(found(&matcher, "Sunken Harbour (USA)", None), None);
    }

    const REBUILT: &str = "2026-10-12T19:00:00+00:00";
    const BEFORE: &str = "2026-08-01T22:26:48+00:00";

    fn born(rom_id: i64, stem: &str, at: &str) -> Build {
        Build { born: Some(at.into()), ..build(rom_id, stem, "n64") }
    }

    #[test]
    fn a_save_remembered_under_an_id_a_rebuilt_romm_gave_to_another_game_goes_by_its_name_again() {
        let builds = [born(1, "Zephyr (Japan)", REBUILT), born(12, "Bramble Kingdom (USA)", REBUILT), born(3, "New Name", BEFORE)];
        let matcher = Matcher::new(&builds);
        let dir = std::env::temp_dir().join(format!("deckhand-rom-of-{}", std::process::id()));
        let mut index = Index::load(dir.join("save-index.json"));
        let save = |stem: &str| LocalSave {
            path: dir.join(format!("{stem}.srm")),
            stem: stem.into(),
            content_folder: None,
            emulator: "mupen64plus_next".into(),
        };
        let remembered = |rom_id: i64, stamp: Option<Stamp>| Entry { rom_id, hash: "h".into(), save_id: 5, stamp, ..Default::default() };
        let of = |index: &Index, stem: &str| match rom_of(&matcher, index, &save(stem)) {
            Match::One(id) => Some(id),
            Match::None | Match::Many => None,
        };

        let bramble = Stamp { stem: "Bramble Kingdom (USA)".into(), born: Some(BEFORE.into()) };
        index.set(&save("Bramble Kingdom (USA)").path, remembered(1, Some(bramble))).unwrap();
        assert_eq!(of(&index, "Bramble Kingdom (USA)"), Some(12), "not Zephyr, which has its number now");
        index.set(&save("Bramble Kingdom (USA)").path, remembered(1, None)).unwrap();
        assert_eq!(of(&index, "Bramble Kingdom (USA)"), Some(12), "an entry from before stamps goes by the save's name");
        index.set(&save("Bramble Kingdom (USA)").path, remembered(12, None)).unwrap();
        assert_eq!(of(&index, "Bramble Kingdom (USA)"), Some(12));

        // Renamed in RomM since it was matched: the same row, so the save stays with it.
        let renamed = Stamp { stem: "Old Name".into(), born: Some(BEFORE.into()) };
        index.set(&save("Old Name").path, remembered(3, Some(renamed))).unwrap();
        assert_eq!(of(&index, "Old Name"), Some(3));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_downloaded_game_is_synced_by_a_sweep_unless_its_id_holds_another_game() {
        let game = |stamp: Option<Stamp>| crate::launch::Plan {
            rom_id: 1,
            inside: None,
            title: "Bramble Kingdom".into(),
            rom: PathBuf::from("Bramble Kingdom (USA).z64"),
            system: "n64".into(),
            platform_id: None,
            launcher: Err("not needed".into()),
            emulator: crate::launch::Emulator::RetroArch,
            stamp,
            names: vec!["Bramble Kingdom (USA)".into()],
        };
        let bramble = Some(Stamp { stem: "Bramble Kingdom (USA)".into(), born: Some(BEFORE.into()) });
        assert!(!Matcher::new(&[born(1, "Zephyr (Japan)", REBUILT)]).holds(&game(bramble.clone())));
        assert!(!Matcher::new(&[born(1, "Zephyr (Japan)", REBUILT)]).holds(&game(None)), "nor by its files' names");
        assert!(Matcher::new(&[born(1, "Bramble Kingdom (USA)", REBUILT)]).holds(&game(bramble.clone())), "the same file, scanned again");
        assert!(Matcher::new(&[]).holds(&game(bramble)), "a library without the id says nothing against it");
    }

    #[tokio::test]
    async fn romm_is_asked_whether_an_id_is_still_the_game_and_only_another_game_there_says_no() {
        let zipang = serde_json::json!({ "id": 1, "fs_name_no_ext": "Zephyr (Japan)" }).to_string();
        let old_server = serde_json::json!({ "id": 2, "fs_name": "Golden Tactics (USA).sfc", "fs_extension": "sfc", "files": [] }).to_string();
        let host = stub_server::start(vec![
            ("GET /api/roms/1/simple", 200, zipang),
            ("GET /api/roms/2/simple", 404, "{}".into()),
            ("GET /api/roms/2", 200, old_server),
        ])
        .await;
        let (client, conn) = (RommClient::new().unwrap(), connection(host));
        let is = |stem: &'static str| move |now: &Stamp| now.stem == stem;

        let refused = still_holds(&client, &conn, 1, &is("Bramble Kingdom (USA)")).await.unwrap_err();
        assert!(refused.contains("\"Zephyr (Japan)\""), "{refused}");
        assert!(still_holds(&client, &conn, 1, &is("Zephyr (Japan)")).await.is_ok());
        assert!(still_holds(&client, &conn, 2, &is("Golden Tactics (USA)")).await.is_ok(), "a RomM before `/simple` answers with the whole rom");
        assert!(still_holds(&client, &conn, 2, &is("Bramble Kingdom (USA)")).await.is_err());
        assert!(still_holds(&client, &conn, 3, &is("Bramble Kingdom (USA)")).await.is_ok(), "nothing under the id is no other game");
    }

    #[test]
    fn a_looser_form_is_tried_only_when_the_exact_name_names_nothing() {
        let builds = [
            build(1, "Lantern Legend VII (USA)", "psx"),
            build(2, "Amber Tales (USA) (CGB+SGB Enhanced)", "gb"),
        ];
        let matcher = Matcher::new(&builds);
        // One disc of the set, against the set.
        assert_eq!(found(&matcher, "Lantern Legend VII (USA) (Disc 2)", None), Some(1));
        // A name an uploader stripped of punctuation.
        assert_eq!(found(&matcher, "Amber Tales (USA) (CGBSGB Enhanced)", None), Some(2));
    }

    #[test]
    fn the_same_name_on_two_systems_is_settled_by_the_content_folder_or_not_at_all() {
        let builds = [
            build(1, "007 - The World Is Not Enough (USA)", "psx"),
            build(2, "007 - The World Is Not Enough (USA)", "n64"),
        ];
        let matcher = Matcher::new(&builds);
        assert_eq!(found(&matcher, "007 - The World Is Not Enough (USA)", Some("n64")), Some(2));
        assert_eq!(found(&matcher, "007 - The World Is Not Enough (USA)", None), None);
    }

    #[test]
    fn the_summary_names_only_what_happened() {
        let report = Report {
            in_sync: 3,
            pushed: vec!["a.srm".into()],
            unmatched: vec!["b.srm".into(), "c.srm".into()],
            ..Default::default()
        };
        assert_eq!(report.summary(), "1 pushed · 3 in sync · 2 not in the library");
        assert_eq!(Report::default().summary(), "no saves found");
    }

    // --- Against a server --------------------------------------------------------------------

    /// A flat RetroArch install with saves, and a store for the index, under the temp directory.
    struct Device {
        root: PathBuf,
    }

    impl Device {
        fn new(name: &str) -> Self {
            Self::with_config(name, "savefile_directory = \":/saves\"\n")
        }

        /// Stock RetroDECK's layout: saves sorted by content folder, then by core.
        fn sorted(name: &str) -> Self {
            let device = Self::with_config(
                name,
                "savefile_directory = \":/saves\"\n\
                 libretro_info_path = \":/info\"\n\
                 sort_savefiles_by_content_enable = \"true\"\n\
                 sort_savefiles_enable = \"true\"\n",
            );
            fs::create_dir_all(device.root.join("ra/info")).unwrap();
            fs::write(device.root.join("ra/info/snes9x_libretro.info"), "corename = \"Snes9x\"\n").unwrap();
            device
        }

        fn with_config(name: &str, config: &str) -> Self {
            let root = std::env::temp_dir().join(format!("deckhand-sync-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("ra/saves")).unwrap();
            fs::write(root.join("ra/retroarch.cfg"), config).unwrap();
            Self { root }
        }

        /// A launch of `rom` (a path under `roms/`) through `core`, as `deckhand pre` runs one.
        async fn launch(&self, host: String, rom: &str, core: Option<&str>) -> Result<Report, String> {
            let install = retroarch::read(&self.root.join("ra/retroarch.cfg")).unwrap();
            let rom = self.root.join("roms").join(rom);
            sync_game(&RommClient::new().unwrap(), &connection(host), &install, &golden(), &self.store(), &rom, core).await
        }

        fn save(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.root.join("ra/saves").join(name);
            fs::write(&path, contents).unwrap();
            path
        }

        fn store(&self) -> PathBuf {
            self.root.join("store")
        }

        async fn sync(&self, host: String, builds: &[Build]) -> Report {
            self.sync_changed(host, builds, None).await
        }

        async fn sync_changed(&self, host: String, builds: &[Build], changed: Option<&[PathBuf]>) -> Report {
            let install = retroarch::read(&self.root.join("ra/retroarch.cfg")).unwrap();
            run(&RommClient::new().unwrap(), &connection(host), &install, builds, &self.store(), &[], changed).await.unwrap()
        }
    }

    fn connection(host: String) -> Connection {
        Connection { host, token: "rmm_test".into(), insecure: false, token_id: None, token_name: None, device_id: None }
    }

    impl Drop for Device {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    const GOLDEN: &str = "Golden Tactics (USA)";

    fn golden() -> Vec<Build> {
        vec![build(1, GOLDEN, "snes")]
    }

    #[tokio::test]
    async fn a_sync_for_what_changed_takes_up_a_save_state_written_since() {
        // A game started from ES-DE without the hooks, which saved a state while the window sat
        // open: no launch of ours brackets it, so the watcher's sync is what has to carry it. Its
        // save file never changed, so only the bank says this game has anything to send.
        let server = crate::fake_romm::FakeRomm::start().await;
        let device = Device::new("changed-state");
        device.save(&format!("{GOLDEN}.srm"), "progress");
        let roms = device.root.join("roms/snes");
        fs::create_dir_all(&roms).unwrap();
        fs::write(roms.join(format!("{GOLDEN}.sfc")), "rom").unwrap();
        // This config names no savestate_directory, so RetroArch keeps states beside the games.
        let state = roms.join(format!("{GOLDEN}.state"));
        fs::write(&state, "a state saved outside Deckhand").unwrap();

        let install = retroarch::read(&device.root.join("ra/retroarch.cfg")).unwrap();
        let plan = crate::launch::Plan {
            rom_id: 1,
            inside: None,
            title: GOLDEN.into(),
            rom: roms.join(format!("{GOLDEN}.sfc")),
            system: "snes".into(),
            platform_id: None,
            launcher: Err("not needed to sync".into()),
            emulator: crate::launch::Emulator::Core("snes9x".into()),
            stamp: None,
            names: Vec::new(),
        };
        let report = run(
            &RommClient::new().unwrap(),
            &as_device(server.host.clone(), "changed-state"),
            &install,
            &golden(),
            &device.store(),
            std::slice::from_ref(&plan),
            Some(&[state]),
        )
        .await
        .unwrap();

        // One snapshot, carrying the game's save and the state in its bank: a moment is both.
        assert_eq!(report.pushed, vec![format!("{GOLDEN}.srm")], "{report:?}");
        assert_eq!(server.current_save(1).as_deref(), Some(b"progress".as_slice()), "{report:?}");
        let bank = server.current_bank(1);
        assert_eq!(
            bank.values().flat_map(|slots| slots.values()).collect::<Vec<_>>(),
            [b"a state saved outside Deckhand".as_slice()],
            "the state the window wrote: {bank:?}"
        );
    }

    #[tokio::test]
    async fn a_save_no_game_is_named_for_is_reported_and_left_alone() {
        let device = Device::new("unmatched");
        device.save("Homebrew Thing.srm", "progress");
        let host = stub_server::start(vec![("GET /api/saves", 200, "[]".into())]).await;
        let report = device.sync(host, &golden()).await;
        assert_eq!(report.unmatched, vec!["Homebrew Thing.srm".to_string()]);
    }

    // --- Around a launch ---------------------------------------------------------------------

    #[tokio::test]
    async fn a_launched_game_the_library_does_not_have_is_an_error() {
        let device = Device::sorted("not-in-library");
        let error = device.launch("http://127.0.0.1:9".into(), "snes/Homebrew Thing.sfc", Some("snes9x")).await;
        assert!(error.unwrap_err().contains("not in the library"));
    }

    /// What a RomM with save channels answers the heartbeat with. The `SAVE_SYNC` block's presence
    /// is the whole test — RomM 5.5 reports it and nothing before it does — so a stub that serves
    /// this is a server a save can be synced to at all, and one that does not is a server every
    /// sync fails against.
    const CHANNEL_HEARTBEAT: &str =
        r#"{"SYSTEM":{"VERSION":"5.5.2"},"SAVE_SYNC":{"SNAPSHOT_RETENTION":10,"SNAPSHOT_BRANCH_LIFETIME_DAYS":30}}"#;

    /// The game as `GET /api/roms/{id}` gives it: one file, which is what its channel hangs off.
    fn rom_with_one_file() -> String {
        serde_json::json!({
            "id": 1,
            "files": [{ "id": 7, "file_name": format!("{GOLDEN}.sfc"), "category": "game" }],
        })
        .to_string()
    }

    /// A snapshot holding `bytes` as its save, as RomM describes one.
    fn server_snapshot(id: i64, bytes: &str) -> String {
        serde_json::json!({
            "id": id,
            "digest": format!("sha256:{id}"),
            "kind": "channel",
            "channel_id": "01a265ed-0000-7000-8000-000000000001",
            "created_at": "2026-07-01T10:00:00+00:00",
            "save": {
                "id": 5,
                "file_name": format!("{GOLDEN} [2026-07-01_10-00-00-000].srm"),
                "file_size_bytes": bytes.len(),
                "content_hash": hash::file(bytes.as_bytes()),
                "shape": "SINGLE",
                "format": "native",
                "download_path": "/api/saves/5/content",
            },
            "states": {},
        })
        .to_string()
    }

    fn as_device(host: String, device: &str) -> Connection {
        Connection { device_id: Some(device.to_string()), ..connection(host) }
    }

    /// [`Device::launch`] against a server with save channels, as this device.
    async fn launch_as(device: &Device, conn: &Connection, core: Option<&str>) -> Result<Report, String> {
        let install = retroarch::read(&device.root.join("ra/retroarch.cfg")).unwrap();
        let rom = device.root.join("roms").join(format!("snes/{GOLDEN}.sfc"));
        sync_game(&RommClient::new().unwrap(), conn, &install, &golden(), &device.store(), &rom, core).await
    }

    #[tokio::test]
    async fn on_a_server_with_channels_a_new_save_goes_up_as_a_snapshot_and_not_as_a_slot_version() {
        let device = Device::sorted("channel-push");
        let save = device.root.join("ra/saves/snes/Snes9x").join(format!("{GOLDEN}.srm"));
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, "progress").unwrap();

        let (host, requests) = stub_server::start_recording(vec![
            ("GET /api/heartbeat", 200, CHANNEL_HEARTBEAT.into()),
            ("GET /api/roms/", 200, rom_with_one_file()),
            // No channel yet, so the push names the key and the label and RomM makes `default`.
            ("GET /api/channels", 200, "[]".into()),
            ("POST /api/snapshots", 201, server_snapshot(1, "progress")),
            ("GET /api/states", 200, "[]".into()),
        ])
        .await;
        let conn = as_device(host, "this-deck");
        let report = launch_as(&device, &conn, Some("snes9x")).await.unwrap();

        assert_eq!(report.pushed, vec![format!("{GOLDEN}.srm")], "{report:?}");
        let asked = requests.lock().unwrap().clone();
        assert!(asked.iter().any(|r| r.starts_with("POST /api/snapshots")), "{asked:?}");
        assert!(!asked.iter().any(|r| r.starts_with("POST /api/saves")), "and never as a row of its own: {asked:?}");

        // The agreement is kept against the channel RomM answered with, not against a slot.
        let agreed = channels::Memory::load(device.store().join(channels::MEMORY_FILE));
        let kept = agreed.get(&save).expect("an agreement for the save");
        assert_eq!((kept.snapshot_id, kept.channel_id.as_str()), (1, "01a265ed-0000-7000-8000-000000000001"));
        assert_eq!(kept.hash, hash::file(b"progress"), "and against the content that went up");
    }

    #[tokio::test]
    async fn a_channels_snapshot_comes_down_to_where_the_core_will_read_it_and_romm_is_told_so() {
        // A device that has never had this save: the channel's current is what it takes.
        let device = Device::sorted("channel-pull");
        let channel = serde_json::json!([{
            "id": "01a265ed-0000-7000-8000-000000000001",
            "label": "default",
            "is_own": true,
            "current_snapshot_id": 9,
            "rom_file_id": 7,
            "snapshot_count": 1,
            "current": serde_json::from_str::<serde_json::Value>(&server_snapshot(9, "progress from the other device")).unwrap(),
        }])
        .to_string();

        let (host, requests) = stub_server::start_recording(vec![
            ("GET /api/heartbeat", 200, CHANNEL_HEARTBEAT.into()),
            ("GET /api/roms/", 200, rom_with_one_file()),
            ("GET /api/channels", 200, channel),
            // Ahead of any other `/api/saves` route, which this prefix would otherwise match.
            ("GET /api/saves/5/content", 200, "progress from the other device".into()),
            ("GET /api/snapshots/9", 200, server_snapshot(9, "progress from the other device")),
            ("GET /api/states", 200, "[]".into()),
        ])
        .await;
        let conn = as_device(host, "this-deck");
        let report = launch_as(&device, &conn, Some("snes9x")).await.unwrap();

        assert_eq!(report.pulled, vec![format!("{GOLDEN}.srm")], "{report:?}");
        let save = device.root.join("ra/saves/snes/Snes9x").join(format!("{GOLDEN}.srm"));
        assert_eq!(fs::read_to_string(&save).unwrap(), "progress from the other device");

        let asked = requests.lock().unwrap().clone();
        assert!(
            asked.iter().any(|r| r.contains("/api/snapshots/9") && r.contains("hold=true") && r.contains("device_id=this-deck")),
            "applying a snapshot records this device as playing from it: {asked:?}"
        );
        let agreed = channels::Memory::load(device.store().join(channels::MEMORY_FILE));
        assert_eq!(agreed.get(&save).expect("an agreement").snapshot_id, 9);
    }

    #[tokio::test]
    async fn an_empty_channel_starts_from_the_save_romm_already_held_rather_than_from_this_device() {
        // What every channel looks like on a server that has just migrated: filed against the
        // game's save, but holding no snapshot of it. This device's copy must not become the
        // channel's first snapshot without that save being in it.
        let device = Device::sorted("channel-seed");
        let save = device.root.join("ra/saves/snes/Snes9x").join(format!("{GOLDEN}.srm"));
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, "progress made here").unwrap();

        let empty = serde_json::json!([{
            "id": "01a265ed-0000-7000-8000-000000000001",
            "label": "default",
            "is_own": true,
            "current_snapshot_id": null,
            "rom_file_id": 7,
            "snapshot_count": 0,
            "current": null,
        }])
        .to_string();
        let migrated = serde_json::json!([{
            "id": 11,
            "rom_id": 1,
            "file_name": format!("{GOLDEN} [2026-07-01_10-00-00].srm"),
            "emulator": "snes9x",
            "updated_at": "2026-07-01T10:00:00Z",
            "channel_id": "01a265ed-0000-7000-8000-000000000001",
        }])
        .to_string();

        let (host, requests) = stub_server::start_recording(vec![
            ("GET /api/heartbeat", 200, CHANNEL_HEARTBEAT.into()),
            ("GET /api/roms/", 200, rom_with_one_file()),
            ("GET /api/channels", 200, empty),
            ("GET /api/saves/5/content", 200, "progress from the other device".into()),
            ("GET /api/saves", 200, migrated),
            ("POST /api/snapshots", 201, server_snapshot(9, "progress from the other device")),
            ("GET /api/snapshots/9", 200, server_snapshot(9, "progress from the other device")),
            ("GET /api/states", 200, "[]".into()),
        ])
        .await;
        let conn = as_device(host, "this-deck");
        let report = launch_as(&device, &conn, Some("snes9x")).await.unwrap();

        let asked = requests.lock().unwrap().clone();
        let pushes: Vec<&String> = asked.iter().filter(|r| r.starts_with("POST /api/snapshots")).collect();
        assert!(!pushes.is_empty(), "the channel is seeded from the save RomM held: {asked:?}");
        assert!(
            report.notes.iter().any(|n| n.contains("starts from the save RomM already had")),
            "and says so: {report:?}"
        );
    }

    /// A channel holding `snapshot` as its current, as `GET /api/channels` lists one.
    fn server_channel(snapshot: Option<String>) -> String {
        serde_json::json!([{
            "id": "01a265ed-0000-7000-8000-000000000001",
            "label": "default",
            "is_own": true,
            "current_snapshot_id": snapshot.as_ref().map(|_| 9),
            "rom_file_id": 7,
            "snapshot_count": i64::from(snapshot.is_some()),
            "current": snapshot.map(|s| serde_json::from_str::<serde_json::Value>(&s).unwrap()),
        }])
        .to_string()
    }

    #[tokio::test]
    async fn a_sweep_on_a_channel_server_uses_the_key_it_remembers_rather_than_asking_for_it_again() {
        let device = Device::new("channel-sweep");
        let save = device.save(&format!("{GOLDEN}.srm"), "newer progress");
        // What an earlier sync left behind: the channel, the key, and the content both sides held.
        let mut memory = channels::Memory::load(device.store().join(channels::MEMORY_FILE));
        memory
            .set(
                &save,
                channels::Agreed {
                    rom_id: 1,
                    channel_id: "01a265ed-0000-7000-8000-000000000001".into(),
                    snapshot_id: 9,
                    digest: "sha256:9".into(),
                    hash: hash::file(b"older progress"),
                    key: Some(ChannelKey::RomFile(7)),
                    ..Default::default()
                },
            )
            .unwrap();

        let (host, requests) = stub_server::start_recording(vec![
            ("GET /api/heartbeat", 200, CHANNEL_HEARTBEAT.into()),
            ("GET /api/channels", 200, server_channel(Some(server_snapshot(9, "older progress")))),
            ("POST /api/snapshots", 201, server_snapshot(10, "newer progress")),
        ])
        .await;
        let report = device.sync(host, &golden()).await;

        assert_eq!(report.pushed, vec![format!("{GOLDEN}.srm")], "{report:?}");
        let asked = requests.lock().unwrap().clone();
        assert!(
            !asked.iter().any(|r| r.starts_with("GET /api/roms")),
            "a sweep does not ask after a game whose channel key it already has: {asked:?}"
        );
        assert!(asked.iter().any(|r| r.contains("rom_file_id=7")), "and it keys the listing by it: {asked:?}");
        assert!(!asked.iter().any(|r| r.starts_with("POST /api/sync/negotiate")), "and asks RomM for no sync session: {asked:?}");
    }

    #[tokio::test]
    async fn a_sweep_asks_once_for_the_key_of_a_game_it_has_never_synced_through_a_channel() {
        let device = Device::new("channel-sweep-cold");
        device.save(&format!("{GOLDEN}.srm"), "progress");

        let (host, requests) = stub_server::start_recording(vec![
            ("GET /api/heartbeat", 200, CHANNEL_HEARTBEAT.into()),
            ("GET /api/roms/", 200, rom_with_one_file()),
            ("GET /api/channels", 200, server_channel(None)),
            // The empty channel is offered the save RomM already holds first; it holds none.
            ("GET /api/saves", 200, "[]".into()),
            ("POST /api/snapshots", 201, server_snapshot(1, "progress")),
        ])
        .await;
        let report = device.sync(host, &golden()).await;

        assert_eq!(report.pushed, vec![format!("{GOLDEN}.srm")], "{report:?}");
        let asked = requests.lock().unwrap().clone();
        assert_eq!(
            asked.iter().filter(|r| r.starts_with("GET /api/roms")).count(),
            1,
            "once for the game, not once per save: {asked:?}"
        );
        // And the answer is on disk, so the next sweep asks nothing.
        let kept = channels::Memory::load(device.store().join(channels::MEMORY_FILE));
        let save = device.root.join("ra/saves").join(format!("{GOLDEN}.srm"));
        assert_eq!(kept.get(&save).and_then(|a| a.key), Some(ChannelKey::RomFile(7)));
    }

    /// A conflict chooser that always answers `choice`, and remembers what it was asked.
    fn chooser(choice: Choice) -> (Resolver, std::sync::Arc<std::sync::Mutex<Vec<Conflict>>>) {
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let resolver: Resolver = std::sync::Arc::new(move |conflict: Conflict| {
            seen.lock().unwrap().push(conflict);
            Box::pin(async move { choice })
        });
        (resolver, asked)
    }

    /// A sharer that answers the once-a-game slots question with `share`, and records what it was
    /// asked — see [`channels::with_sharer`].
    fn sharer(share: bool) -> (channels::Sharer, std::sync::Arc<std::sync::Mutex<Vec<Vec<String>>>>) {
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        let sharer: channels::Sharer = std::sync::Arc::new(move |new: channels::NewSlots| {
            seen.lock().unwrap().push(new.slots);
            Box::pin(async move { share })
        });
        (sharer, asked)
    }

    /// Saves big enough that a request carrying one is unmistakable beside one that only names it:
    /// what "no bytes travel twice" is read from.
    fn mine() -> String {
        "mine".repeat(512)
    }

    fn theirs() -> String {
        "theirs".repeat(512)
    }

    /// A channel whose current is `snapshot`, as `GET /api/channels` lists one.
    fn channel_holding(snapshot: i64, bytes: &str) -> String {
        serde_json::json!([{
            "id": "01a265ed-0000-7000-8000-000000000001",
            "label": "default",
            "is_own": true,
            "current_snapshot_id": snapshot,
            "rom_file_id": 7,
            "snapshot_count": 1,
            "current": serde_json::from_str::<serde_json::Value>(&server_snapshot(snapshot, bytes)).unwrap(),
        }])
        .to_string()
    }

    /// RomM's 409: the push went in as a branch, and `current` is the snapshot it missed.
    fn branched_onto(current: i64, current_bytes: &str, branch: i64, reason: &str) -> String {
        serde_json::json!({
            "current": serde_json::from_str::<serde_json::Value>(&server_snapshot(current, current_bytes)).unwrap(),
            "branch": serde_json::from_str::<serde_json::Value>(&server_snapshot(branch, &mine())).unwrap(),
            "reason": reason,
        })
        .to_string()
    }

    /// A device whose save has moved on since its channel agreement, so a sync pushes it.
    fn device_owing(name: &str) -> (Device, PathBuf) {
        let device = Device::sorted(name);
        let save = device.root.join("ra/saves/snes/Snes9x").join(format!("{GOLDEN}.srm"));
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, mine()).unwrap();
        let mut memory = channels::Memory::load(device.store().join(channels::MEMORY_FILE));
        memory
            .set(
                &save,
                channels::Agreed {
                    rom_id: 1,
                    channel_id: "01a265ed-0000-7000-8000-000000000001".into(),
                    snapshot_id: 9,
                    digest: "sha256:9".into(),
                    hash: hash::file(b"what both sides had"),
                    key: Some(ChannelKey::RomFile(7)),
                    device: Some("this-deck".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        (device, save)
    }

    /// The body size of each `POST /api/snapshots`, in order — [`stub_server::Requests`] records it.
    ///
    /// A push's first lap is the manifest alone; RomM answers what it lacks and the second lap
    /// carries it. So a lap of a few hundred bytes named the save and a lap of thousands sent it.
    fn push_bodies(asked: &[String]) -> Vec<usize> {
        asked
            .iter()
            .filter(|r| r.starts_with("POST /api/snapshots"))
            .filter_map(|r| r.rsplit_once("body=").and_then(|(_, n)| n.parse().ok()))
            .collect()
    }

    /// The `manifest` part of each `POST /api/snapshots`, in order.
    ///
    /// A push is multipart, and the manifest is the JSON part of it. Read as text, so a test can
    /// say what the push claimed — which current it expected, which channel it named.
    fn pushed_manifests(asked: &[String], bodies: &[String]) -> Vec<String> {
        asked
            .iter()
            .zip(bodies)
            .filter(|(request, _)| request.starts_with("POST /api/snapshots"))
            .map(|(_, body)| {
                let from = body.find('{').expect("a manifest in the push");
                let to = body.rfind('}').expect("a manifest in the push");
                body[from..=to].to_string()
            })
            .collect()
    }

    /// What RomM answers a push that names content it does not hold.
    const WANTS_THE_SAVE: &str = r#"{"missing": ["save"]}"#;

    #[tokio::test]
    async fn keeping_this_devices_copy_of_a_branch_moves_the_channel_rather_than_sending_it_again() {
        let (device, save) = device_owing("branch-keep-mine");
        let (host, requests, bodies) = stub_server::start_scripted(vec![
            ("GET /api/heartbeat", vec![(200, CHANNEL_HEARTBEAT.into())]),
            ("GET /api/roms/", vec![(200, rom_with_one_file())]),
            // The channel reads as holding 9, which is what this device last agreed on.
            ("GET /api/channels", vec![(200, channel_holding(9, "what both sides had"))]),
            (
                "POST /api/snapshots",
                vec![
                    (400, WANTS_THE_SAVE.into()),
                    // The save is stored — and only then is the push found stale, because another
                    // device got 10 in first. So the bytes are on RomM, as branch 11.
                    (409, branched_onto(10, &theirs(), 11, "moved")),
                    // The same manifest, now expecting 10, becomes the channel's current.
                    (201, server_snapshot(12, &mine())),
                ],
            ),
            ("GET /api/states", vec![(200, "[]".into())]),
        ])
        .await;

        let conn = as_device(host, "this-deck");
        let (resolver, put_to_player) = chooser(Choice::Local);
        let report = with_resolver(resolver, launch_as(&device, &conn, Some("snes9x"))).await.unwrap();

        assert_eq!(put_to_player.lock().unwrap().len(), 1, "the branch is put to the player once: {report:?}");
        assert!(report.failed.is_empty(), "and settling it is not a failure: {report:?}");
        assert!(report.conflicts.iter().any(|c| c.contains("kept this device's copy")), "{:?}", report.conflicts);

        // Keeping this device's copy moves a pointer: the last lap names the save RomM already has.
        let asked = requests.lock().unwrap().clone();
        let sizes = push_bodies(&asked);
        assert_eq!(sizes.len(), 3, "three laps, not a fourth: {asked:?}");
        assert!(sizes[1] > mine().len(), "the second lap carried the save: {sizes:?}");
        assert!(sizes[2] < sizes[1] - mine().len(), "and the third did not carry it again: {sizes:?}");

        // The first two laps expect the current the listing showed; the third expects the one the
        // 409 named, which is what stops RomM filing it aside a second time.
        let said = pushed_manifests(&asked, &bodies.lock().unwrap());
        assert!(said[0].contains(r#""expected_current_id":9"#), "{}", said[0]);
        assert!(said[1].contains(r#""expected_current_id":9"#), "{}", said[1]);
        assert!(said[2].contains(r#""expected_current_id":10"#), "the re-post expects what beat it: {}", said[2]);
        assert!(
            said[2].contains(r#""channel_id":"01a265ed-0000-7000-8000-000000000001""#),
            "and names the channel rather than asking for a new one: {}",
            said[2]
        );
        assert!(!said[2].contains(r#""label""#), "{}", said[2]);
        assert!(!said[2].contains(r#""approve_hardcore_downgrade":true"#), "nothing is waved through: {}", said[2]);

        // And the agreement now names the snapshot the channel points at.
        let agreed = channels::Memory::load(device.store().join(channels::MEMORY_FILE));
        let kept = agreed.get(&save).expect("an agreement");
        assert_eq!(kept.snapshot_id, 12);
        assert_eq!(kept.hash, hash::file(mine().as_bytes()));
        assert_eq!(fs::read_to_string(&save).unwrap(), mine(), "nothing came down over it");
    }

    #[tokio::test]
    async fn keeping_romms_copy_of_a_branch_takes_it_down_and_puts_this_devices_aside() {
        let (device, save) = device_owing("branch-keep-theirs");
        let (host, requests, bodies) = stub_server::start_scripted(vec![
            ("GET /api/heartbeat", vec![(200, CHANNEL_HEARTBEAT.into())]),
            ("GET /api/roms/", vec![(200, rom_with_one_file())]),
            ("GET /api/channels", vec![(200, channel_holding(9, "what both sides had"))]),
            (
                "POST /api/snapshots",
                vec![(400, WANTS_THE_SAVE.into()), (409, branched_onto(10, &theirs(), 11, "moved"))],
            ),
            ("GET /api/saves/5/content", vec![(200, theirs())]),
            ("GET /api/snapshots/10", vec![(200, server_snapshot(10, &theirs()))]),
            ("GET /api/states", vec![(200, "[]".into())]),
        ])
        .await;

        let conn = as_device(host, "this-deck");
        let (resolver, put_to_player) = chooser(Choice::Remote);
        let report = with_resolver(resolver, launch_as(&device, &conn, Some("snes9x"))).await.unwrap();

        assert_eq!(put_to_player.lock().unwrap().len(), 1, "{report:?}");
        assert_eq!(fs::read_to_string(&save).unwrap(), theirs(), "RomM's copy is what the core will read");
        // This device's own copy is kept here, and the branch holds it on RomM besides.
        let kept = report.conflicts.iter().find(|c| c.contains("kept RomM's copy")).unwrap_or_else(|| panic!("{report:?}"));
        let aside = kept.rsplit_once(" at ").expect("where it went").1;
        assert_eq!(fs::read_to_string(aside).unwrap(), mine());

        let asked = requests.lock().unwrap().clone();
        assert_eq!(push_bodies(&asked).len(), 2, "keeping RomM's copy pushes nothing more: {asked:?}");
        let said = pushed_manifests(&asked, &bodies.lock().unwrap());
        assert!(said.iter().all(|m| m.contains(r#""expected_current_id":9"#)), "and re-posts nothing: {said:?}");
        assert!(
            asked.iter().any(|r| r.contains("/api/snapshots/10") && r.contains("hold=true")),
            "and this device now plays from the channel's current: {asked:?}"
        );
    }

    #[tokio::test]
    async fn a_channel_that_moves_twice_leaves_the_copy_as_a_branch_rather_than_racing_it() {
        let (device, save) = device_owing("branch-twice");
        let (host, requests, bodies) = stub_server::start_scripted(vec![
            ("GET /api/heartbeat", vec![(200, CHANNEL_HEARTBEAT.into())]),
            ("GET /api/roms/", vec![(200, rom_with_one_file())]),
            ("GET /api/channels", vec![(200, channel_holding(9, "what both sides had"))]),
            (
                "POST /api/snapshots",
                vec![
                    (400, WANTS_THE_SAVE.into()),
                    (409, branched_onto(10, &theirs(), 11, "moved")),
                    // Moved again between the 409 and the re-post.
                    (409, branched_onto(13, &theirs(), 14, "moved")),
                ],
            ),
            ("GET /api/states", vec![(200, "[]".into())]),
        ])
        .await;

        let conn = as_device(host, "this-deck");
        let (resolver, _) = chooser(Choice::Local);
        let report = with_resolver(resolver, launch_as(&device, &conn, Some("snes9x"))).await.unwrap();

        let asked = requests.lock().unwrap().clone();
        assert_eq!(push_bodies(&asked).len(), 3, "three laps, and no race after");
        let said = pushed_manifests(&asked, &bodies.lock().unwrap());
        assert!(said[2].contains(r#""expected_current_id":10"#), "the one re-post was made: {}", said[2]);
        assert!(
            !said.iter().any(|m| m.contains(r#""expected_current_id":13"#)),
            "and the second 409 is not chased: {said:?}"
        );
        let said = report.failed.first().unwrap_or_else(|| panic!("{report:?}"));
        assert!(said.contains("stays beside the channel"), "{said}");
        assert_eq!(fs::read_to_string(&save).unwrap(), mine(), "and the copy here is untouched");
        // Nothing new is agreed, so the next sync reads the channel afresh rather than from a guess.
        let agreed = channels::Memory::load(device.store().join(channels::MEMORY_FILE));
        assert_eq!(agreed.get(&save).map(|a| a.snapshot_id), Some(9), "the old agreement stands");
    }

    #[tokio::test]
    async fn a_hardcore_channel_is_not_written_over_by_a_sync() {
        let (device, save) = device_owing("hardcore");
        let (host, requests, bodies) = stub_server::start_scripted(vec![
            ("GET /api/heartbeat", vec![(200, CHANNEL_HEARTBEAT.into())]),
            ("GET /api/roms/", vec![(200, rom_with_one_file())]),
            ("GET /api/channels", vec![(200, channel_holding(9, "what both sides had"))]),
            (
                "POST /api/snapshots",
                vec![(400, WANTS_THE_SAVE.into()), (409, r#"{"hardcore_downgrade": true}"#.into())],
            ),
            ("GET /api/states", vec![(200, "[]".into())]),
        ])
        .await;

        let conn = as_device(host, "this-deck");
        let (resolver, put_to_player) = chooser(Choice::Local);
        let report = with_resolver(resolver, launch_as(&device, &conn, Some("snes9x"))).await.unwrap();

        assert_eq!(put_to_player.lock().unwrap().len(), 0, "this is a refusal, not a conflict to settle");
        let said = report.failed.first().unwrap_or_else(|| panic!("{report:?}"));
        assert!(said.contains("hardcore"), "{said}");
        let asked = requests.lock().unwrap().clone();
        assert_eq!(push_bodies(&asked).len(), 2, "and it is not tried again");
        let said = pushed_manifests(&asked, &bodies.lock().unwrap());
        assert!(
            said.iter().all(|m| !m.contains("approve_hardcore_downgrade")),
            "a sync never asks RomM to allow it: {said:?}"
        );
        assert_eq!(fs::read_to_string(&save).unwrap(), mine());
    }

    #[tokio::test]
    async fn a_branch_romm_names_no_current_for_is_reported_rather_than_settled() {
        let (device, _) = device_owing("branch-headless");
        let (host, _requests, bodies) = stub_server::start_scripted(vec![
            ("GET /api/heartbeat", vec![(200, CHANNEL_HEARTBEAT.into())]),
            ("GET /api/roms/", vec![(200, rom_with_one_file())]),
            ("GET /api/channels", vec![(200, channel_holding(9, "what both sides had"))]),
            // A branch with no current: there is nothing to put to the player and nothing to take.
            (
                "POST /api/snapshots",
                vec![(400, WANTS_THE_SAVE.into()), (409, r#"{"reason": "moved_from_older"}"#.into())],
            ),
            ("GET /api/states", vec![(200, "[]".into())]),
        ])
        .await;

        let conn = as_device(host, "this-deck");
        let (resolver, put_to_player) = chooser(Choice::Local);
        let report = with_resolver(resolver, launch_as(&device, &conn, Some("snes9x"))).await.unwrap();

        assert_eq!(put_to_player.lock().unwrap().len(), 0, "{report:?}");
        let said = report.failed.first().unwrap_or_else(|| panic!("{report:?}"));
        assert!(said.contains("behind the channel's current"), "the reason RomM gave is the one reported: {said}");
        assert!(said.contains("did not say what to"), "{said}");
        assert_eq!(bodies.lock().unwrap().iter().filter(|b| b.contains("expected_current_id")).count(), 2, "nothing is re-posted");
    }

    #[tokio::test]
    async fn a_conflict_the_player_already_settled_is_not_put_to_them_twice_when_the_channel_moves_again() {
        // Both sides moved since the agreement, so this is a conflict before it is ever a branch.
        let (device, save) = device_owing("branch-after-settling");
        let (host, requests, bodies) = stub_server::start_scripted(vec![
            ("GET /api/heartbeat", vec![(200, CHANNEL_HEARTBEAT.into())]),
            ("GET /api/roms/", vec![(200, rom_with_one_file())]),
            ("GET /api/channels", vec![(200, channel_holding(10, &theirs()))]),
            (
                "POST /api/snapshots",
                vec![
                    (400, WANTS_THE_SAVE.into()),
                    // And moved again to 15 while the player's answer was being carried out.
                    (409, branched_onto(15, "a third copy", 16, "moved")),
                    (201, server_snapshot(17, &mine())),
                ],
            ),
            ("GET /api/states", vec![(200, "[]".into())]),
        ])
        .await;

        let conn = as_device(host, "this-deck");
        let (resolver, put_to_player) = chooser(Choice::Local);
        let report = with_resolver(resolver, launch_as(&device, &conn, Some("snes9x"))).await.unwrap();

        assert_eq!(
            put_to_player.lock().unwrap().len(),
            1,
            "the standing answer is honoured rather than asked again, since no copy is destroyed: {report:?}"
        );
        let asked = requests.lock().unwrap().clone();
        let said = pushed_manifests(&asked, &bodies.lock().unwrap());
        assert!(said[1].contains(r#""expected_current_id":10"#), "{}", said[1]);
        assert!(said[2].contains(r#""expected_current_id":15"#), "and the re-post expects the third copy: {}", said[2]);
        assert_eq!(fs::read_to_string(&save).unwrap(), mine(), "which is this device's, kept");
        assert!(report.failed.is_empty(), "{report:?}");
    }

    /// A snapshot holding `bytes` as its save and `bank` as its states.
    fn snapshot_with_bank(id: i64, bytes: &str, bank: serde_json::Value) -> String {
        let mut value: serde_json::Value = serde_json::from_str(&server_snapshot(id, bytes)).unwrap();
        value["states"] = bank;
        value.to_string()
    }

    /// One state in a snapshot's bank, as RomM describes it.
    fn server_state(id: i64, bytes: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "file_name": format!("{GOLDEN}.state"),
            "file_size_bytes": bytes.len(),
            "content_hash": hash::file(bytes.as_bytes()),
            "download_path": format!("/api/states/{id}/content"),
        })
    }

    #[tokio::test]
    async fn a_launchs_save_states_go_up_inside_the_snapshot_as_its_bank() {
        let device = Device::sorted("bank-push");
        let save = device.root.join("ra/saves/snes/Snes9x").join(format!("{GOLDEN}.srm"));
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, "progress").unwrap();
        // With no savestate directory configured, RetroArch keeps states beside the game.
        fs::create_dir_all(device.root.join("roms/snes")).unwrap();
        let state = device.root.join("roms/snes").join(format!("{GOLDEN}.state"));
        fs::write(&state, "a state").unwrap();

        let (host, requests, bodies) = stub_server::start_scripted(vec![
            ("GET /api/heartbeat", vec![(200, CHANNEL_HEARTBEAT.into())]),
            ("GET /api/roms/", vec![(200, rom_with_one_file())]),
            ("GET /api/channels", vec![(200, "[]".into())]),
            (
                "POST /api/snapshots",
                vec![
                    // RomM has neither the save nor the state, and names both.
                    (400, r#"{"missing": ["save", "state:snes9x:0"]}"#.into()),
                    (201, server_snapshot(1, "progress")),
                ],
            ),
        ])
        .await;
        let conn = as_device(host, "this-deck");
        let report = launch_as(&device, &conn, Some("snes9x")).await.unwrap();

        assert_eq!(report.pushed, vec![format!("{GOLDEN}.srm")], "{report:?}");
        let asked = requests.lock().unwrap().clone();
        let said = pushed_manifests(&asked, &bodies.lock().unwrap());
        assert!(
            said[0].contains(&format!(r#""states":{{"snes9x":{{"0":"{}"}}}}"#, hash::file(b"a state"))),
            "the bank names the slot and its hash: {}",
            said[0]
        );
        // And nothing files the same state as a row of its own as well.
        assert!(
            !asked.iter().any(|r| r.starts_with("POST /api/states") || r.starts_with("GET /api/states")),
            "the states went up inside the snapshot, not beside it: {asked:?}"
        );
        // Both parts were asked for, and both were carried on the second lap.
        let sizes = push_bodies(&asked);
        assert!(sizes[1] > sizes[0], "the second lap carried the content: {sizes:?}");
    }

    #[tokio::test]
    async fn going_back_to_a_moment_writes_its_save_and_its_bank_holds_it_and_pushes_nothing() {
        let device = Device::sorted("snapshot-restore");
        let save = device.root.join("ra/saves/snes/Snes9x").join(format!("{GOLDEN}.srm"));
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, "chapter 2").unwrap();
        fs::create_dir_all(device.root.join("roms/snes")).unwrap();
        let state = device.root.join("roms/snes").join(format!("{GOLDEN}.state"));
        fs::write(&state, "a later state").unwrap();

        // The moment being gone back to: its own save, and the state that stood beside it.
        let bank = serde_json::json!({ "snes9x": { "0": server_state(44, "an older state") } });
        let older: crate::romm::models::Snapshot = serde_json::from_str(&snapshot_with_bank(3, "chapter 1", bank)).unwrap();

        let (host, requests) = stub_server::start_recording(vec![
            ("GET /api/heartbeat", 200, CHANNEL_HEARTBEAT.into()),
            ("GET /api/roms/", 200, rom_with_one_file()),
            ("GET /api/saves/5/content", 200, "chapter 1".into()),
            ("GET /api/states/44/content", 200, "an older state".into()),
            ("GET /api/snapshots/3", 200, server_snapshot(3, "chapter 1")),
        ])
        .await;
        let conn = as_device(host, "this-deck");
        let install = retroarch::read(&device.root.join("ra/retroarch.cfg")).unwrap();
        let plan = crate::launch::Plan {
            rom_id: 1,
            inside: None,
            title: GOLDEN.into(),
            rom: device.root.join("roms/snes").join(format!("{GOLDEN}.sfc")),
            system: "snes".into(),
            platform_id: None,
            launcher: Err("not needed to put a moment back".into()),
            emulator: crate::launch::Emulator::Core("snes9x".into()),
            stamp: None,
            names: Vec::new(),
        };
        let report = restore_snapshot(
            &RommClient::new().unwrap(),
            &conn,
            Ok(&install),
            &device.store(),
            &plan,
            "01a265ed-0000-7000-8000-000000000001",
            &older,
        )
        .await
        .unwrap();

        // The whole moment: the save and the slot that belonged with it.
        assert_eq!(fs::read_to_string(&save).unwrap(), "chapter 1", "{report:?}");
        assert_eq!(fs::read_to_string(&state).unwrap(), "an older state", "{report:?}");
        // What was on this device is beside it, not gone.
        let backups: Vec<String> = fs::read_dir(device.store().join("save-backups"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_file())
            .filter_map(|e| fs::read_to_string(e.path()).ok())
            .collect();
        assert_eq!(backups, ["chapter 2"], "what it replaced is kept");

        let asked = requests.lock().unwrap().clone();
        // RomM is told this device plays from that moment now — the whole point of going back.
        assert!(
            asked.iter().any(|r| r.contains("GET /api/snapshots/3?hold=true&device_id=this-deck")),
            "the moment is held: {asked:?}"
        );
        // And nothing is pushed: the channel is not wound back for everyone, only this device is.
        assert!(!asked.iter().any(|r| r.starts_with("POST /api/snapshots")), "going back pushes nothing: {asked:?}");

        // The agreement names that moment and the bank now on disk, so the next sync carries on
        // from it rather than reading the replaced save as this device's own new progress.
        let memory = channels::Memory::load(device.store().join(channels::MEMORY_FILE));
        let agreed = memory.get(&save).expect("recorded");
        assert_eq!(agreed.snapshot_id, 3);
        assert_eq!(agreed.hash, hash::file(b"chapter 1"));
        let expected: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>> =
            [("snes9x".to_string(), [("0".to_string(), hash::file(b"an older state"))].into_iter().collect())].into_iter().collect();
        assert_eq!(agreed.bank, expected);
    }

    #[tokio::test]
    async fn a_first_sync_asks_once_whether_this_devices_own_slots_join_the_bank_and_remembers_the_answer() {
        let device = Device::sorted("bank-ask");
        let save = device.root.join("ra/saves/snes/Snes9x").join(format!("{GOLDEN}.srm"));
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, "progress").unwrap();
        fs::create_dir_all(device.root.join("roms/snes")).unwrap();
        // A slot here the channel's bank has nothing to say about, and no agreement to settle it.
        let state = device.root.join("roms/snes").join(format!("{GOLDEN}.state"));
        fs::write(&state, "only on this device").unwrap();

        let bank = serde_json::json!({ "snes9x": { "3": server_state(44, "their state") } });
        let channel = serde_json::json!([{
            "id": "01a265ed-0000-7000-8000-000000000001",
            "label": "default",
            "is_own": true,
            "current_snapshot_id": 9,
            "rom_file_id": 7,
            "snapshot_count": 1,
            "current": serde_json::from_str::<serde_json::Value>(&snapshot_with_bank(9, "progress", bank)).unwrap(),
        }])
        .to_string();

        let (host, requests, bodies) = stub_server::start_scripted(vec![
            ("GET /api/heartbeat", vec![(200, CHANNEL_HEARTBEAT.into())]),
            ("GET /api/roms/", vec![(200, rom_with_one_file())]),
            ("GET /api/channels", vec![(200, channel)]),
            ("GET /api/states/44/content", vec![(200, "their state".into())]),
            ("POST /api/snapshots", vec![(201, snapshot_with_bank(10, "progress", serde_json::json!({})))]),
        ])
        .await;
        let conn = as_device(host, "this-deck");
        // Answered "leave them here".
        let (sharer, asked_about) = sharer(false);
        let report = channels::with_sharer(sharer, launch_as(&device, &conn, Some("snes9x"))).await.unwrap();

        assert_eq!(*asked_about.lock().unwrap(), vec![vec!["0".to_string()]], "asked about this device's own slot: {report:?}");
        // The answer is honoured: the push does not put slot 0 into the bank.
        let asked = requests.lock().unwrap().clone();
        let said = pushed_manifests(&asked, &bodies.lock().unwrap());
        assert!(!said.is_empty(), "something was pushed: {asked:?}");
        assert!(said.iter().all(|m| !m.contains(r#""0":"#)), "slot 0 stayed off the bank: {said:?}");
        // And it is remembered, so the next sync of this game does not ask again.
        let memory = channels::Memory::load(device.store().join(channels::MEMORY_FILE));
        assert_eq!(memory.get(&save).and_then(|a| a.shares_new_slots), Some(false));
    }

    #[tokio::test]
    async fn a_slot_in_the_channels_bank_that_this_device_has_never_had_comes_down_to_it() {
        let device = Device::sorted("bank-pull");
        let save = device.root.join("ra/saves/snes/Snes9x").join(format!("{GOLDEN}.srm"));
        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::write(&save, "progress").unwrap();
        fs::create_dir_all(device.root.join("roms/snes")).unwrap();
        // An agreement on snapshot 9 with an empty bank: the save agrees and the slot is new.
        let mut memory = channels::Memory::load(device.store().join(channels::MEMORY_FILE));
        memory
            .set(
                &save,
                channels::Agreed {
                    rom_id: 1,
                    channel_id: "01a265ed-0000-7000-8000-000000000001".into(),
                    snapshot_id: 9,
                    digest: "sha256:9".into(),
                    hash: hash::file(b"progress"),
                    key: Some(ChannelKey::RomFile(7)),
                    device: Some("this-deck".into()),
                    ..Default::default()
                },
            )
            .unwrap();

        let bank = serde_json::json!({ "snes9x": { "3": server_state(44, "their state") } });
        let channel = serde_json::json!([{
            "id": "01a265ed-0000-7000-8000-000000000001",
            "label": "default",
            "is_own": true,
            "current_snapshot_id": 9,
            "rom_file_id": 7,
            "snapshot_count": 1,
            "current": serde_json::from_str::<serde_json::Value>(&snapshot_with_bank(9, "progress", bank)).unwrap(),
        }])
        .to_string();

        let (host, requests, bodies) = stub_server::start_scripted(vec![
            ("GET /api/heartbeat", vec![(200, CHANNEL_HEARTBEAT.into())]),
            ("GET /api/roms/", vec![(200, rom_with_one_file())]),
            ("GET /api/channels", vec![(200, channel)]),
            ("GET /api/states/44/content", vec![(200, "their state".into())]),
            ("POST /api/snapshots", vec![(200, snapshot_with_bank(9, "progress", serde_json::json!({})))]),
        ])
        .await;
        let conn = as_device(host, "this-deck");
        let report = launch_as(&device, &conn, Some("snes9x")).await.unwrap();

        let landed = device.root.join("roms/snes").join(format!("{GOLDEN}.state3"));
        assert_eq!(fs::read_to_string(&landed).unwrap(), "their state", "{report:?}");
        // The save already agrees, so this is the bank moving on its own.
        let asked = requests.lock().unwrap().clone();
        assert!(asked.iter().any(|r| r.contains("/api/states/44/content")), "{asked:?}");
        // And the push that follows keeps the slot in the bank rather than dropping it.
        let said = pushed_manifests(&asked, &bodies.lock().unwrap());
        assert!(
            said.iter().all(|m| !m.contains(r#""states":{"snes9x":{}}"#)),
            "a core is never emptied by a device that simply did not have its slots: {said:?}"
        );
    }
}
