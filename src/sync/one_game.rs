//! One game's saves: around its launch, and as the Saves page's verbs move them.

use std::path::{Path, PathBuf};

use super::channel_keys::save_route;
use super::retroarch::{GameSaves, Install, LocalSave};
use super::threads::{Place, Thread};
use super::{Build, Report, channels, file_name, find_rom, modified, places, stamp_of, standalone, states, threads, units};
use crate::config::Connection;
use crate::library::Stamp;
use crate::romm::RommClient;

/// Sync the save of one game — the one whose content file is `rom`, run by `core` when the caller
/// knows which. What a launcher calls before the game starts and after it exits.
///
/// Unlike [`super::run`], this may create a save: being handed the content file is proof the game is on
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

/// Why the saves where `game` keeps its own are not this build's now, or an error where that can't be
/// told — see [`places::elsewhere`].
pub fn away(store: &Path, install: Result<&Install, &str>, game: &crate::emulators::Game, rom_id: i64) -> Result<Option<String>, String> {
    let Some(runner) = runs_on(&game.system, &game.emulator) else { return Ok(None) };
    places::elsewhere(store, as_unit(game, rom_id), runner, install)
}

/// Put `game`'s own saves where its emulator looks for them, where another version of it has its there
/// — see [`places::take`]. Before the game is played, and before a save of it is put back.
pub async fn take_place(
    store: &Path,
    install: Result<&Install, &str>,
    game: &crate::emulators::Game,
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

/// The saves a downloaded game has on this device, as a launch of it reads them: its core's battery
/// save, or its standalone emulator's sets.
///
/// `install` is RetroArch's, which only a game RetroArch runs needs — a standalone emulator's game
/// goes on without one.
pub fn threads_of(install: Result<&Install, &str>, game: &crate::emulators::Plan) -> Result<Vec<Thread>, String> {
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
            let crate::emulators::Emulator::Other(name) = &game.emulator else { return Ok(Vec::new()) };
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
    game: &crate::emulators::Plan,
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
    game: &crate::emulators::Plan,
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
pub(super) fn one_thread(threads: &[Thread]) -> Result<&Thread, String> {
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
    game: &crate::emulators::Plan,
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

/// What runs `game`, as [`units`] takes it — None for an emulator whose saves are not synced.
pub(super) fn runner(game: &crate::emulators::Plan) -> Option<units::Runner<'_>> {
    runs_on(&game.system, &game.emulator)
}

fn runs_on<'a>(system: &str, emulator: &'a crate::emulators::Emulator) -> Option<units::Runner<'a>> {
    match emulator {
        crate::emulators::Emulator::Other(name) => standalone::Emulator::for_launch(system, name).map(units::Runner::Standalone),
        emulator => emulator.syncs().map(units::Runner::RetroArch),
    }
}

/// A game a launch worked out, as [`units`] takes it.
fn as_unit(game: &crate::emulators::Game, rom_id: i64) -> units::Game<'_> {
    units::Game { rom_id, rom: &game.rom, system: &game.system, title: &game.title, stamp: game.stamp.as_ref() }
}

/// Why `game`'s saves are held back from syncing, where they are — see [`standalone::held_back`].
pub(super) fn held_back(game: &crate::emulators::Plan) -> Option<standalone::HeldBack> {
    let crate::emulators::Emulator::Other(name) = &game.emulator else { return None };
    standalone::held_back(standalone::Emulator::for_launch(&game.system, name)?, &game.rom)
}

/// A RetroArch battery save as a thread of its game's `autosave` slot — the engine before sigil.
pub(super) fn retroarch_thread(rom_id: i64, stamp: Option<Stamp>, save: &LocalSave) -> Thread {
    Thread {
        rom_id,
        stamp,
        name: file_name(&save.path),
        emulator: save.emulator.clone(),
        place: Place::File(save.path.clone()),
    }
}

/// The save a launch syncs: the file the core about to run reads, when it is on disk; else the one
/// played last; else where the core will look, for RomM's to go.
pub(super) fn launched(saves: &GameSaves) -> Option<&LocalSave> {
    let target = saves.target.as_ref();
    target
        .filter(|t| t.path.is_file())
        .or_else(|| saves.existing.iter().max_by_key(|s| modified(&s.path)))
        .or(target)
}
