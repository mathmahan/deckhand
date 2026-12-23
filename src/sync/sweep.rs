//! Every save on this device in one go: what *Sync now* and the window's watcher do.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::builds::{Match, Matcher, keys};
use super::channel_keys::with_channel_keys;
use super::index::Index;
use super::one_game::{held_back, launched, retroarch_thread, runner};
use super::report::NO_GAME;
use super::retroarch::{Install, LocalSave};
use super::threads::{Place, Thread};
use super::{Build, Report, away, channels, file_name, modified, retroarch, standalone, states, threads, units};
use crate::config::Connection;
use crate::romm::RommClient;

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
pub async fn games_here(settings: crate::config::Settings, store: PathBuf, host: String) -> Vec<crate::emulators::Plan> {
    tokio::task::spawn_blocking(move || {
        crate::downloads::installed(&store, &host).iter().map(|installed| crate::emulators::Plan::new(&settings, installed)).collect()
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
    games: &[crate::emulators::Plan],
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
    let games: Vec<&crate::emulators::Plan> = games.iter().filter(|g| matcher.holds(g)).collect();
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
                let crate::emulators::Emulator::Other(name) = &game.emulator else { continue };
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
fn banks(install: &Install, games: &[&crate::emulators::Plan]) -> HashMap<i64, channels::Here> {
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

/// The game a local save belongs to: the one it was matched to before, else by its name.
pub(super) fn rom_of(matcher: &Matcher, index: &Index, save: &LocalSave) -> Match {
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
