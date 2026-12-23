//! Starting a downloaded game, and what has to happen around it.
//!
//! A port of the Kotlin app's `GameLauncher`, kept to its launch order:
//!
//! 1. **BIOS**, so a system that will not boot without one has it — see [`crate::bios`].
//! 2. **The save comes down**, so progress made on another device is what the game opens.
//! 3. **The game runs**, tracked rather than detached: waiting on it is what tells the app when to
//!    come back, and when the save it wrote is ready to go up.
//! 4. **The save goes up**, so the next device starts from here.
//!
//! What runs it is RetroDECK, handed the file and the system: `flatpak run net.retrodeck.retrodeck
//! -s <system> <rom>`. One command for every system, because RetroDECK's own launcher then picks
//! the emulator from ES-DE's configuration — the user's per-system and per-game choices made in
//! ES-DE apply here unchanged. The `-s` is what lets a game live outside RetroDECK's `roms/` tree:
//! without it RetroDECK reads the system out of a `roms/<system>/` segment in the path, which a game
//! under `~/Games/Deckhand` does not have. A command of the player's own, set in Settings ▸ Playing,
//! replaces all of it.
//!
//! Which file, which system and which emulator — and so which saves — is worked out before any of
//! this, as a [`Plan`]: see [`crate::emulators`].
//!
//! Steps 1, 2 and 4 are best-effort. None of them is worth not playing over, so each one that fails
//! becomes a line in the banner afterwards and the launch goes on.
//!
//! A launch can be cut short. Steam's *Exit game* — a signal to `deckhand play`, or to the window — is
//! a [`Stop`]: the game is asked to close where it runs, the way its own Quit would, and step 4
//! follows once it has. Whatever ends Deckhand before step 4 is done — a second signal, a crash, a
//! dead battery — leaves the game's marker, and the next Deckhand to start does step 4 for it
//! ([`finish_left`]; see [`crate::playing`]).
//!
//! Step 2 alone is also what a download ends with ([`ready`]): a game's existing progress is laid out
//! before its first launch, which is what makes "download it here, carry on from where I was" work
//! without a launch in between.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use crate::config::{Connection, Settings};
use crate::downloads::Installed;
use crate::emulators::{Access, Emulator, Launcher, Plan, with_access};
use crate::romm::{RommClient, HEARTBEAT_LASTS};
use crate::romm::models::PlaySession;
use crate::sync::{self, Report};

/// What the BIOS and save steps need from the app: the pairing, and where its own records live.
#[derive(Clone)]
pub struct Context {
    pub client: RommClient,
    pub connection: Option<Connection>,
    pub retroarch_config: Option<PathBuf>,
    pub store: PathBuf,
}

/// Steps 1 and 2: the platform's BIOS, then the game's save down from RomM. What a launch does first
/// and what a finished download does. Answers what is worth telling the user — usually nothing.
pub async fn ready(ctx: &Context, plan: &Plan) -> Vec<String> {
    let Some(conn) = &ctx.connection else { return Vec::new() };
    let mut notes = Vec::new();

    // Only the platform's id finds its firmware, and a record written before it was kept has none,
    // so that costs one request for the rom's own.
    let platform_id = match plan.platform_id {
        Some(id) => Some(id),
        None => ctx.client.fetch_rom_detail(conn, plan.rom()).await.ok().and_then(|d| d.platform_id),
    };
    // A RetroArch without a BIOS folder, or a RomM with no firmware, is the common case and not news.
    let bios = sync::retroarch::bios_dir(ctx.retroarch_config.as_deref());
    if let (Some(platform_id), Ok(dir)) = (platform_id, &bios)
        && let Ok(fetched) = crate::bios::sync(&ctx.client, conn, platform_id, dir).await
        && !fetched.is_empty()
    {
        notes.push(BIOS_SYNCED.into());
    }
    // A Switch emulator of its own takes RomM's keys and firmware into its own folders, from where
    // the BIOS sync put them — or a folder of Deckhand's, with no RetroArch to have one. Before the
    // save sync, which reads the keys to tell the game.
    if let (Some(platform_id), Some(target)) = (platform_id, crate::switch_firmware::target(plan)) {
        let source = match bios {
            Ok(dir) => dir,
            Err(_) => {
                let own = ctx.store.join("firmware/switch");
                let _ = crate::bios::sync(&ctx.client, conn, platform_id, &own).await;
                own
            }
        };
        if let Ok(firmware) = ctx.client.fetch_firmware(conn, platform_id).await {
            let store = ctx.store.clone();
            // Unknown reads as running: a firmware waits for later rather than going in under an
            // emulator that has it open.
            let put = tokio::task::spawn_blocking(move || {
                crate::switch_firmware::install(&target, &source, &firmware, &store, |name| crate::processes::running(name).unwrap_or(true))
            });
            notes.extend(put.await.unwrap_or_default());
        }
    }

    notes.extend(sync_any(ctx, conn, plan.rom_id, &plan.game(), true).await.notes);
    said(notes)
}

/// Hand the place the game keeps its saves in over to it — see [`sync::places`].
async fn take_place(ctx: &Context, plan: &Plan) -> Result<sync::places::Taken, String> {
    let install = sync::retroarch::locate(ctx.retroarch_config.as_deref());
    sync::take_place(&ctx.store, install.as_ref().map_err(String::as_str), &plan.game(), plan.rom_id).await
}

/// Step 4: the save the session wrote, up to RomM, with the play session it ends.
pub async fn settle(ctx: &Context, plan: &Plan) -> Synced {
    match &ctx.connection {
        Some(conn) => sync_any(ctx, conn, plan.rom_id, &plan.game(), false).await,
        None => Synced { notes: Vec::new(), whole: true, report: None },
    }
}

/// What a sync of one game's saves did.
pub struct Synced {
    /// What is worth saying.
    pub notes: Vec<String>,
    /// Whether every save that could move did — nothing failed, and RomM was there to ask. A game
    /// whose saves this build does not sync has nothing to fail.
    pub whole: bool,
    /// What the sync did, when it ran.
    pub report: Option<Box<Report>>,
}

/// The game's saves, whichever emulator keeps them: RetroArch's battery saves and states, or a
/// standalone emulator's own. `before` says so once, before play, for one this build cannot sync.
async fn sync_any(ctx: &Context, conn: &Connection, rom_id: i64, game: &crate::emulators::Game, before: bool) -> Synced {
    // A download is not a launch, and one more version of a game played here takes nothing from the one
    // that was: its save comes down when it is played.
    let install = sync::retroarch::locate(ctx.retroarch_config.as_deref());
    match sync::away(&ctx.store, install.as_ref().map_err(String::as_str), game, rom_id) {
        Ok(None) => {}
        Ok(Some(why)) => {
            let mut report = Report::default();
            report.left(Some(rom_id), &game.title, false, why);
            return Synced { notes: Vec::new(), whole: true, report: Some(Box::new(report)) };
        }
        Err(why) => return reported(Err(why), "saves not synced"),
    }
    if let Some(core) = game.emulator.syncs() {
        return sync_save(ctx, conn, rom_id, game, core).await;
    }
    let Emulator::Other(name) = &game.emulator else { return Synced { notes: Vec::new(), whole: true, report: None } };
    let Some(emulator) = sync::standalone::Emulator::for_launch(&game.system, name) else {
        let notes = if before { vec![format!("it runs on {name}, whose saves this build doesn't sync")] } else { Vec::new() };
        return Synced { notes, whole: true, report: None };
    };
    let result = sync::standalone::sync(&ctx.client, conn, &ctx.store, emulator, &game.rom, &game.title, rom_id, game.stamp.as_ref()).await;
    reported(result, &format!("{name} saves not synced"))
}

async fn sync_save(ctx: &Context, conn: &Connection, rom_id: i64, game: &crate::emulators::Game, core: Option<&str>) -> Synced {
    let install = match sync::retroarch::locate(ctx.retroarch_config.as_deref()) {
        Ok(install) => install,
        Err(why) => return Synced { notes: vec![format!("saves not synced: {why}")], whole: false, report: None },
    };
    let result = sync::sync_rom(&ctx.client, conn, &install, &ctx.store, &game.rom, &game.system, core, rom_id, game.stamp.as_ref()).await;
    reported(result, "saves not synced")
}

/// A sync's result as [`Synced`], `failed` heading the reason it gave up.
fn reported(result: Result<Report, String>, failed: &str) -> Synced {
    match result {
        Ok(report) => Synced {
            notes: save_notes(&report),
            whole: report.failed.is_empty(),
            report: Some(Box::new(report)),
        },
        Err(why) => Synced { notes: vec![format!("{failed}: {why}")], whole: false, report: None },
    }
}

/// Finish every game whose closing was never seen through — Deckhand ended along with it, or RomM
/// was out of reach as it closed (see [`crate::playing`]): its saves synced, and its time played sent
/// with them. One RomM still cannot take stays for the next time. Answers how many were finished.
pub async fn finish_left(ctx: &Context) -> usize {
    let left = crate::playing::left(&ctx.store);
    // RetroArch's own setting first, RomM or not: putting it back needs nothing else.
    for game in &left {
        if let Some(laid) = game.auto_load() {
            laid.put_back();
            game.auto_load_put_back();
        }
    }
    let Some(conn) = &ctx.connection else { return 0 };
    let mut finished = 0;
    for left in left {
        let Some(rom_id) = left.rom_id() else {
            left.done();
            continue;
        };
        let play = left.session();
        let synced = match left.game() {
            Some(game) => sync_any(ctx, conn, rom_id, game, false).await,
            None => Synced { notes: Vec::new(), whole: true, report: None },
        };
        let taken = match &play {
            Some(play) => ctx.client.post_play_session(conn, play).await.is_ok(),
            None => true,
        };
        match (synced.whole, taken) {
            (true, true) => {
                left.done();
                finished += 1;
            }
            (false, true) => left.sent(),
            _ => {}
        }
    }
    finished
}

/// What a note says of a BIOS fetched, whichever files it was.
const BIOS_SYNCED: &str = "BIOS synced";
/// What a note says of saves or states moved, either way, however many and whichever they were.
const SAVES_SYNCED: &str = "saves synced";

/// A sync's report, cut to what a banner should say: that saves moved, and what went wrong — never
/// "in sync", and never which saves: the game they are is the banner's own subject.
fn save_notes(report: &Report) -> Vec<String> {
    let mut notes = Vec::new();
    // A save changed on both sides is one that moved too: one side of it is now on the other. The
    // player chose which, or it was the newer.
    if !(report.pulled.is_empty() && report.pushed.is_empty() && report.conflicts.is_empty()) {
        notes.push(SAVES_SYNCED.into());
    }
    notes.extend(report.other_cores.iter().cloned());
    notes.extend(report.removed.iter().cloned());
    notes.extend(report.failed.iter().map(|f| format!("save sync failed: {f}")));
    notes
}

/// `notes` with the BIOS and the saves said once, in one line where the first of them was: "BIOS
/// and saves synced" for a launch that fetched a BIOS, pulled a save before play and pushed one
/// after.
fn said(notes: Vec<String>) -> Vec<String> {
    let bios = notes.iter().any(|n| n == BIOS_SYNCED);
    let saves = notes.iter().any(|n| n == SAVES_SYNCED);
    let line = match (bios, saves) {
        (true, true) => "BIOS and saves synced",
        (true, false) => BIOS_SYNCED,
        (false, true) => SAVES_SYNCED,
        (false, false) => return notes,
    };
    let mut out = Vec::with_capacity(notes.len());
    for note in notes {
        if note != BIOS_SYNCED && note != SAVES_SYNCED {
            out.push(note);
        } else if !out.iter().any(|n| n == line) {
            out.push(line.into());
        }
    }
    out
}

/// What a launch sends back.
#[derive(Debug, Clone)]
pub enum Event {
    /// The BIOS and the save are in place and the game is starting.
    Running(i64),
    /// The game has closed, and its save is on its way up to RomM.
    Saving(i64),
    /// It is over — the game closed and its save went up, or it never started, and why.
    Ended(i64, Result<Session, String>),
    /// A save changed both here and on RomM: which to keep. The sync waits on the answer.
    Conflict(i64, sync::Conflict, Reply),
    /// This game's first sync through its channel found slots here the channel's bank has not: ask
    /// once whether they join it. See [`crate::sync::channels::NewSlots`].
    NewSlots(i64, crate::sync::channels::NewSlots, SharerReply),
}

/// Where a [`Event::Conflict`]'s answer goes — sent once; an event is cloned, an answer is not.
#[derive(Clone)]
pub struct Reply(std::sync::Arc<std::sync::Mutex<Option<futures::channel::oneshot::Sender<sync::Choice>>>>);

impl Reply {
    pub fn new(sender: futures::channel::oneshot::Sender<sync::Choice>) -> Self {
        Reply(std::sync::Arc::new(std::sync::Mutex::new(Some(sender))))
    }

    /// Answer. A second answer, or one nobody waits for any more, goes nowhere.
    pub fn send(&self, choice: sync::Choice) {
        if let Some(sender) = self.0.lock().ok().and_then(|mut s| s.take()) {
            let _ = sender.send(choice);
        }
    }
}

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Reply")
    }
}

/// Where the answer to the once-a-game "share these slots?" goes — see
/// [`crate::sync::channels::NewSlots`]. Separate from [`Reply`] because it answers yes or no rather
/// than which side to keep.
#[derive(Clone)]
pub struct SharerReply(std::sync::Arc<std::sync::Mutex<Option<futures::channel::oneshot::Sender<bool>>>>);

impl SharerReply {
    pub fn new(sender: futures::channel::oneshot::Sender<bool>) -> Self {
        SharerReply(std::sync::Arc::new(std::sync::Mutex::new(Some(sender))))
    }

    /// Answer. A second answer, or one nobody waits for any more, goes nowhere.
    pub fn send(&self, share: bool) {
        if let Some(sender) = self.0.lock().ok().and_then(|mut s| s.take()) {
            let _ = sender.send(share);
        }
    }
}

impl std::fmt::Debug for SharerReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharerReply")
    }
}

/// A finished play session.
#[derive(Debug, Clone)]
pub struct Session {
    pub exit: Exit,
    /// When the game closed, if it ran long enough to count as play — see [`MIN_SESSION`].
    pub played_at: Option<String>,
    /// What the steps around it did that is worth saying — a BIOS fetched, a save moved.
    pub notes: Vec<String>,
    /// What the sync after it did, when one ran: where the window's saves icon stands from then on.
    pub report: Option<Box<Report>>,
}

/// Where a launch has got to, for whoever started it to show — see [`play`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Step 3: the game is starting.
    Running,
    /// Step 4: the game has closed, and its save is going up to RomM.
    Saving,
}

/// The whole of a launch, steps 1 to 4. `tell` hears [`Stage::Running`] once, just before the game
/// starts, and [`Stage::Saving`] once after it closes — only when its save goes anywhere.
///
/// An error is a game that never started: no launcher, files gone, a command that would not run.
/// Anything that goes wrong around a game that did start is a note instead.
pub async fn play(ctx: Context, settings: Settings, installed: Installed, stop: Stop, mut tell: impl FnMut(Stage)) -> Result<Session, String> {
    let resume = settings.resume_state;
    let plan = tokio::task::spawn_blocking(move || Plan::new(&settings, &installed))
        .await
        .map_err(|e| e.to_string())?;
    let launcher = plan.launcher.clone()?;
    if !plan.rom.exists() {
        return Err(format!("{} is gone — remove the game and download it again", plan.rom.display()));
    }
    // The game's id held to RomM before anything goes there under it — a Steam shortcut can start
    // a game long after the library was last read, and a RomM rebuilt since keeps another game
    // there. Then the game plays and RomM hears nothing of it: not its save, not that it is being
    // played, not for how long, all of which would land on that other game.
    let mut notes = Vec::new();
    let ctx = match &ctx.connection {
        Some(conn) => match sync::still_holds(&ctx.client, conn, plan.rom(), &|now| plan.is(now)).await {
            Ok(()) => ctx,
            Err(why) => {
                notes.push(why);
                Context { connection: None, ..ctx }
            }
        },
        None => ctx,
    };
    // A game an earlier launch never saw close — Deckhand ended along with it, or RomM out of reach
    // as it closed. Before this one's marker can take the place of the game's own.
    finish_left(&ctx).await;
    // Its own saves where it will look for them, RomM or not: another version of the game may have
    // left its there. What it had to leave is no progress of this one's, so what RomM has of this one
    // wins over it unasked.
    //
    // Not started when that fails: it would play on another version's saves, and write over them.
    let taken = take_place(&ctx, &plan).await.map_err(|why| format!("its saves could not be kept apart from another version's: {why}"))?;
    notes.extend(taken.notes);
    notes.extend(taken.unknown.map(|why| format!("its saves can't be told from the game's own, so they aren't synced: {why}")));
    let borrowed = taken.borrowed;
    notes.extend(match borrowed {
        true => sync::with_resolver(sync::take_romms(), ready(&ctx, &plan)).await,
        false => ready(&ctx, &plan).await,
    });
    // Into the newest state when asked to, from the start when not, whatever RetroArch's own Auto
    // Load State says — see [`start_in`]. The save sync has just brought down any newer state from
    // elsewhere.
    let here = states_here(&ctx, &plan);
    let start = here.as_ref().map_or_else(Start::default, |h| start_in(resume, h.newest, h.auto, h.install.loads_auto_state()));
    let laid = start.auto_load.zip(here.as_ref()).and_then(|(on, h)| AutoLoad::lay(&ctx.store, h.install.config(), on));
    let mut extra = Vec::new();
    if let Some(slot) = start.slot {
        extra.extend(["--entryslot".to_string(), slot.to_string()]);
    }
    if laid.is_some() {
        extra.extend(["--appendconfig".to_string(), auto_load_file(&ctx.store).to_string_lossy().into_owned()]);
    }
    let special = (!extra.is_empty()).then(|| launcher.retroarch_command(&plan.system, &plan.rom, &extra)).flatten();
    // Laid over RetroArch's own only when the command carries it.
    let laid = laid.filter(|_| special.is_some());
    let resumed = match start {
        Start { slot: Some(_), .. } => special.is_some(),
        Start { auto_load: Some(on), .. } => on && laid.is_some(),
        // RetroArch starts in the auto slot's state by itself.
        Start { .. } => resume && here.as_ref().is_some_and(|h| h.newest == Some(Resume::Auto)),
    };
    if resumed {
        notes.push("resumed from the newest save state".into());
    }
    let mut command = special.unwrap_or_else(|| launcher.command(&plan.system, &plan.rom));
    // A Flatpak of the player's own sees only what it was granted: the game's folder, and the config
    // laid over RetroArch's, for this launch — see [`with_access`]. RetroDECK sees every folder.
    if matches!(launcher, Launcher::Custom(_)) {
        let folder = plan.rom.parent().map(|dir| (dir.to_path_buf(), Access::ReadWrite));
        let config = laid.is_some().then(|| (auto_load_file(&ctx.store), Access::Read));
        command = with_access(command, &folder.into_iter().chain(config).collect::<Vec<_>>());
    }
    // Asked to stop before the game is up — Steam closing the shortcut while its save came down — so
    // it is not started only to be closed again.
    if stop.asked() {
        return Err("asked to stop before it started".into());
    }
    tell(Stage::Running);
    // On disk for as long as the game runs, so what its closing owes outlives this process — see
    // `crate::playing`.
    let held = crate::playing::hold(&ctx.store, plan.rom_id, plan.game(), laid.clone());
    let start = held.as_ref().map_or_else(SystemTime::now, crate::playing::Held::start);
    let pid = Arc::new(AtomicU32::new(0));
    let game = tokio::task::spawn_blocking({
        let pid = pid.clone();
        move || run(&command, &pid)
    });
    let exit = match while_playing(&ctx, plan.rom(), held.as_ref(), unless_stopped(&stop, &pid, GRACE, game)).await {
        Some(ran) => match ran.map_err(|e| e.to_string()).and_then(|ran| ran) {
            Ok(exit) => exit,
            Err(why) => {
                // It never started, so there is nothing its closing owes.
                if let Some(held) = held {
                    held.end();
                }
                return Err(why);
            }
        },
        None => {
            // Asked to stop, and the game did not close in time. Its saves and time played wait in its
            // marker for the next Deckhand to start.
            if let Some(held) = &held {
                held.touch();
            }
            let exit = Exit { success: false, code: None, last_line: None };
            return Ok(Session { exit, played_at: None, notes: vec![NOT_CLOSED.into()], report: None });
        }
    };
    // When it closed, for a sync this process does not live to finish.
    if let Some(held) = &held {
        held.touch();
    }
    if let Some(laid) = &laid {
        laid.put_back();
        if let Some(held) = &held {
            held.auto_load_put_back();
        }
    }
    let play = play_session(plan.rom(), start, SystemTime::now());
    if ctx.connection.is_some() {
        tell(Stage::Saving);
    }
    let synced = settle(&ctx, &plan).await;
    notes.extend(synced.notes);
    let (played_at, owed) = record_session(&ctx, play, &mut notes).await;
    // Saves that did not all go, or a session RomM could not take, keep the marker, unheld, for the
    // next Deckhand to finish — saying so when it is only the saves, so the session never goes twice.
    match held {
        Some(held) if synced.whole && !owed => held.end(),
        Some(held) if !owed => held.sent(),
        _ => {}
    }
    Ok(Session { exit, played_at, notes: said(notes), report: synced.report })
}

/// What a launch says of a game asked to stop that did not close within [`GRACE`].
const NOT_CLOSED: &str = "asked to stop, it had not closed in time — its saves and playtime go to RomM the next time Deckhand starts";

/// A request for a running game to close, from whatever started it: a signal to `deckhand play`
/// (Steam's *Exit game*), or the window being asked to close. A clone is the same request.
#[derive(Debug, Clone)]
pub struct Stop(Arc<tokio::sync::watch::Sender<bool>>);

impl Default for Stop {
    fn default() -> Self {
        Stop(Arc::new(tokio::sync::watch::channel(false).0))
    }
}

impl Stop {
    pub fn ask(&self) {
        self.0.send_replace(true);
    }

    pub fn asked(&self) -> bool {
        *self.0.borrow()
    }

    async fn wait(&self) {
        let _ = self.0.subscribe().wait_for(|asked| *asked).await;
    }
}

/// Every SIGTERM, SIGHUP and SIGINT this process gets from the first poll on: how Steam's *Exit game*,
/// the session ending or a terminal's Ctrl+C asks it to stop. Listening replaces dying on the spot,
/// so whoever listens decides what stopping means.
pub fn stop_signals() -> impl futures::Stream<Item = ()> {
    use futures::StreamExt;
    // Set up on the first poll, which is inside the runtime the listeners need.
    futures::stream::once(async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let kinds = [SignalKind::terminate(), SignalKind::hangup(), SignalKind::interrupt()];
            let each = kinds
                .into_iter()
                .filter_map(|kind| signal(kind).ok())
                .map(|mut listener| futures::stream::poll_fn(move |cx| listener.poll_recv(cx)).boxed());
            futures::stream::select_all(each).boxed()
        }
        #[cfg(not(unix))]
        futures::stream::pending::<()>().boxed()
    })
    .flatten()
}

/// How long a game asked to stop is given to close: an emulator writing its saves as it quits takes
/// a moment, and whoever asked will not wait for ever. Past it, its closing is left to its marker.
const GRACE: Duration = Duration::from_secs(10);

/// How often a running game's processes are looked over, so a request to stop can still find them
/// once the process Deckhand started has gone — see [`crate::processes`].
const LOOK_OVER: Duration = Duration::from_secs(2);

/// `game` to its end — unless `stop` is asked while it runs. Then every process of the game is asked
/// to close (`pid`, the one Deckhand started, and what is under it) and given `grace` — [`GRACE`] —
/// to: the game has closed once all of them have, those its launcher left behind included. None when
/// they did not in time.
async fn unless_stopped<T>(stop: &Stop, pid: &AtomicU32, grace: Duration, game: impl Future<Output = T>) -> Option<T> {
    let mut game = std::pin::pin!(game);
    let mut tree = crate::processes::Tree::default();
    let mut looks = tokio::time::interval(LOOK_OVER);
    loop {
        tokio::select! {
            out = &mut game => return Some(out),
            _ = looks.tick() => tree.look(pid.load(Ordering::Relaxed)),
            () = stop.wait() => break,
        }
    }
    tree.look(pid.load(Ordering::Relaxed));
    tree.ask_to_close();
    let closed = async {
        let out = game.await;
        while !tree.gone() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        out
    };
    tokio::time::timeout(grace, closed).await.ok()
}

/// How often RomM hears that a game is still running: a third of [`HEARTBEAT_LASTS`], so one lost on
/// the way does not show the game as stopped.
const HEARTBEAT: Duration = Duration::from_secs(HEARTBEAT_LASTS.as_secs() / 3);

/// Await `game` while telling RomM, every [`HEARTBEAT`], that this device is playing `rom_id`, so its
/// web app shows the game as being played here — and, once it ends, that it has stopped. `held`, the
/// game's marker, is touched every [`crate::playing::TICK`] meanwhile, RomM or not.
///
/// Best effort, like every step around a game. A RomM that has no such thing (before 5.4), does not
/// know this device or does not let it say so is not asked again this session; any other failure is
/// one heartbeat missed, and the next goes as usual.
async fn while_playing<T>(ctx: &Context, rom_id: i64, held: Option<&crate::playing::Held>, game: impl Future<Output = T>) -> T {
    // Each of these runs until the game ends, so each ends in waiting forever. That wait is the
    // block's last word rather than something returned: `return` of a wait that never finishes is
    // dead code, and Rust 1.100 says so.
    let ticks = async {
        if let Some(held) = held {
            loop {
                tokio::time::sleep(crate::playing::TICK).await;
                held.touch();
            }
        }
        std::future::pending::<std::convert::Infallible>().await
    };
    let Some((conn, device)) = ctx.connection.as_ref().and_then(|c| Some((c, c.device_id.as_deref()?))) else {
        return tokio::select! {
            out = game => out,
            never = ticks => match never {},
        };
    };
    let beats = async {
        loop {
            if let Err(e) = ctx.client.heartbeat(conn, device, rom_id).await
                && matches!(e.status, 401 | 403 | 404 | 405 | 422)
            {
                break;
            }
            tokio::time::sleep(HEARTBEAT).await;
        }
        std::future::pending::<std::convert::Infallible>().await
    };
    let out = tokio::select! {
        out = game => out,
        never = beats => match never {},
        never = ticks => match never {},
    };
    let _ = ctx.client.clear_heartbeat(conn, device).await;
    out
}

/// Where a resumed game starts: in RetroArch's state slot N, or in the auto slot's state, which
/// RetroArch loads by itself on start when its Auto Load State is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resume {
    Slot(u32),
    Auto,
}

/// A game RetroArch runs, as far as starting it in a state goes.
struct Here {
    /// Its newest save state on this device that RetroArch can start in: any numbered slot
    /// `--entryslot` takes, or the auto slot.
    newest: Option<Resume>,
    /// It has a state in the auto slot, which RetroArch's Auto Load State would start it in.
    auto: bool,
    /// RetroArch as the game sees it, its overrides laid over.
    install: sync::retroarch::Install,
}

/// The game's save states on this device, if RetroArch runs it and they can be found.
fn states_here(ctx: &Context, plan: &Plan) -> Option<Here> {
    let core = plan.emulator.syncs()?;
    let install = sync::retroarch::locate(ctx.retroarch_config.as_deref()).ok()?.for_game(&plan.rom, core);
    let dir = install.game_states_dir(&plan.rom, core).ok()?;
    let stem = plan.rom.file_stem()?.to_string_lossy().into_owned();
    let mut states = sync::states::on_disk(&dir, &stem);
    states.sort_by_key(|(_, written)| std::cmp::Reverse(*written));
    let auto = states.iter().any(|(slot, _)| *slot == sync::states::Slot::Auto);
    let newest = states.into_iter().find_map(|(slot, _)| match slot {
        // `--entryslot` takes 0 to 999.
        sync::states::Slot::Number(n) => (n <= 999).then_some(Resume::Slot(n)),
        sync::states::Slot::Auto => Some(Resume::Auto),
    });
    Some(Here { newest, auto, install })
}

/// How RetroArch is started: in a numbered state slot, and with its own Auto Load State laid over
/// for this launch alone — None leaves it as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Start {
    slot: Option<u32>,
    auto_load: Option<bool>,
}

/// How a game RetroArch runs starts, so that *Resume from the newest state* (`resume`) decides
/// whether it resumes — not RetroArch's own Auto Load State (`loads_auto`), which on its own loads
/// the auto slot's state (`auto`) at every start, whatever Deckhand asked.
///
/// Resuming, a numbered slot is named, which RetroArch loads instead of the auto slot's state; the
/// auto slot's state, when it is the newest (`newest`), needs RetroArch's Auto Load State on. Not
/// resuming, it needs it off where there is an auto state to load. Either is laid over RetroArch's
/// own only where it differs, so a launch where nothing would load is left as it always was. Only
/// into a state that is there: RetroArch refuses to start at all over a missing one.
fn start_in(resume: bool, newest: Option<Resume>, auto: bool, loads_auto: bool) -> Start {
    match (resume, newest) {
        (true, Some(Resume::Slot(slot))) => Start { slot: Some(slot), auto_load: None },
        (true, Some(Resume::Auto)) => Start { slot: None, auto_load: (!loads_auto).then_some(true) },
        (false, _) if auto && loads_auto => Start { slot: None, auto_load: Some(false) },
        _ => Start::default(),
    }
}

/// The config a launch lays over RetroArch's own: its Auto Load State, one line.
fn auto_load_file(store: &Path) -> PathBuf {
    store.join("retroarch-auto-load.cfg")
}

/// RetroArch's own Auto Load State in `config`, which a launch laid `set` over for itself
/// (`--appendconfig`), `was` before — put back once the game has closed. RetroArch, saving its
/// settings as it quits, writes what was laid over them into its own config; a launch's marker
/// carries this, so it is put back even when Deckhand did not see the game close.
///
/// A core's or a game's own override that sets it goes over what a launch lays, and RetroArch then
/// saves nothing as it quits: such a game starts the way its override says.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AutoLoad {
    config: PathBuf,
    was: bool,
    set: bool,
}

impl AutoLoad {
    /// Write the config that turns RetroArch's Auto Load State `set` for a launch. None when it
    /// cannot be written: the launch then leaves RetroArch's setting as it is.
    fn lay(store: &Path, config: &Path, set: bool) -> Option<AutoLoad> {
        let line = format!("{} = \"{set}\"\n", sync::retroarch::AUTO_LOAD);
        crate::files::write_atomic(&auto_load_file(store), line.as_bytes()).ok()?;
        let was = sync::retroarch::setting(config, sync::retroarch::AUTO_LOAD).is_some_and(|v| v.eq_ignore_ascii_case("true"));
        Some(AutoLoad { config: config.to_path_buf(), was, set })
    }

    /// Put RetroArch's own setting back where it is what the launch laid over it. Anything else there
    /// is the player's doing since, and stays.
    pub fn put_back(&self) {
        let key = sync::retroarch::AUTO_LOAD;
        let now = sync::retroarch::setting(&self.config, key).map(|v| v.eq_ignore_ascii_case("true"));
        if self.was != self.set && now == Some(self.set) {
            let _ = sync::retroarch::set_setting(&self.config, key, if self.was { "true" } else { "false" });
        }
    }
}

/// A session shorter than this is a game that crashed on boot or was closed from its menu, not play.
pub const MIN_SESSION: Duration = Duration::from_secs(20);

/// The time between `start` and `end` as a play session of `rom_id`, if it was long enough to be one.
pub fn play_session(rom_id: i64, start: SystemTime, end: SystemTime) -> Option<PlaySession> {
    let duration = end.duration_since(start).unwrap_or_default();
    (duration >= MIN_SESSION).then(|| PlaySession {
        rom_id: Some(rom_id),
        save_slot: Some(sync::threads::AUTOSAVE.into()),
        start_time: crate::timestamps::format_timestamp(start),
        end_time: crate::timestamps::format_timestamp(end),
        duration_ms: duration.as_millis() as u64,
    })
}

/// Make sure RomM has the session, answering when it ended if it counted as play, and whether it is
/// still owed to RomM — which could not be reached, so the session waits in its marker for next time.
///
/// It goes on its own: a save goes up as a moment of the game's playthrough now, which opens no
/// RomM sync session for a play session to close with. RomM is what keeps `last_played`, which
/// orders *Continue playing* on every device, and the playtime. Whether or not RomM took it, the answer is still the end time: the game was
/// played here, and Home should say so now rather than after the next library sync.
async fn record_session(ctx: &Context, play: Option<PlaySession>, notes: &mut Vec<String>) -> (Option<String>, bool) {
    let Some(play) = play else { return (None, false) };
    let mut owed = false;
    if let Some(conn) = &ctx.connection
        && let Err(e) = ctx.client.post_play_session(conn, &play).await
    {
        notes.push(format!("playtime not recorded on RomM yet: {e}"));
        owed = true;
    }
    (Some(play.end_time), owed)
}

/// Steps 1 and 2 for a game that has just finished downloading, so its first launch — here or from
/// anywhere else that opens these files — starts from the progress RomM already holds.
pub async fn after_download(ctx: Context, settings: Settings, installed: Installed) -> Vec<String> {
    match tokio::task::spawn_blocking(move || Plan::new(&settings, &installed)).await {
        Ok(plan) => ready(&ctx, &plan).await,
        Err(_) => Vec::new(),
    }
}

/// How a game's process ended.
#[derive(Debug, Clone)]
pub struct Exit {
    pub success: bool,
    pub code: Option<i32>,
    /// The last thing it printed, for a launch that failed — usually the reason.
    pub last_line: Option<String>,
}

/// Step 3: run `command` and wait for it. Blocking — the caller puts it on a thread of its own.
///
/// Both outputs are drained as they come, because a child whose pipe fills stops, and only the last
/// line of each is kept: an emulator can print every frame for hours. Stderr's wins, since that is
/// where a launcher says why it gave up.
pub fn run(command: &[String], pid: &AtomicU32) -> Result<Exit, String> {
    let (program, args) = command.split_first().ok_or("the launch command is empty")?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start {program}: {e}"))?;
    pid.store(child.id(), Ordering::Relaxed);
    let stdout = child.stdout.take().map(last_line);
    let stderr = child.stderr.take().map(last_line);
    let status = child.wait().map_err(|e| format!("lost track of {program}: {e}"))?;
    let joined = |reader: Option<std::thread::JoinHandle<Option<String>>>| reader.and_then(|r| r.join().ok().flatten());
    let (stderr, stdout) = (joined(stderr), joined(stdout));
    Ok(Exit { success: status.success(), code: status.code(), last_line: stderr.or(stdout) })
}

/// Read `pipe` to the end on a thread of its own, keeping its last non-blank line.
fn last_line(pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<Option<String>> {
    std::thread::spawn(move || {
        use std::io::BufRead;
        let mut last = None;
        for line in std::io::BufReader::new(pipe).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line).trim().to_string();
            if !line.is_empty() {
                last = Some(line);
            }
        }
        last
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Stamp;
    use std::fs;

    fn installed(files: &[&str]) -> Installed {
        Installed {
            host: String::new(),
            rom_id: 1,
            title: "Game".into(),
            system_id: "psx".into(),
            platform_id: None,
            dir: PathBuf::from("/g/psx"),
            files: files.iter().map(|f| f.to_string()).collect(),
            bytes: 0,
            ..Default::default()
        }
    }

    #[test]
    fn the_resume_setting_decides_whether_a_game_resumes_whatever_retroarch_s_own_says() {
        let (slot, auto) = (Some(Resume::Slot(3)), Some(Resume::Auto));
        let start = |slot: Option<u32>, auto_load: Option<bool>| Start { slot, auto_load };
        // Resuming: a numbered slot is named, which RetroArch loads instead of the auto state.
        assert_eq!(start_in(true, slot, true, true), start(Some(3), None));
        assert_eq!(start_in(true, slot, false, false), start(Some(3), None));
        // The auto state, by RetroArch's own Auto Load State — turned on for this launch if it is off.
        assert_eq!(start_in(true, auto, true, true), start(None, None));
        assert_eq!(start_in(true, auto, true, false), start(None, Some(true)));
        assert_eq!(start_in(true, None, false, false), start(None, None), "nothing to resume from");
        // Not resuming: RetroArch's Auto Load State is turned off where it would load something.
        assert_eq!(start_in(false, auto, true, true), start(None, Some(false)));
        assert_eq!(start_in(false, slot, true, true), start(None, Some(false)), "the auto state, older or not");
        assert_eq!(start_in(false, slot, false, true), start(None, None), "no auto state to load");
        assert_eq!(start_in(false, auto, true, false), start(None, None), "RetroArch would not load it anyway");
    }

    /// A downloaded game, a RetroArch to play it with, and a RomM holding its BIOS and a save from
    /// another device — then a launch that writes new progress.
    #[tokio::test]
    async fn a_download_gets_its_bios_and_save_and_a_launch_sends_the_new_save_back() {
        const GOLDEN: &str = "Golden Tactics (USA)";
        let root = std::env::temp_dir().join(format!("deckhand-launch-play-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("ra")).unwrap();
        fs::create_dir_all(root.join("games/snes")).unwrap();
        fs::write(root.join(format!("games/snes/{GOLDEN}.sfc")), "rom").unwrap();
        fs::write(
            root.join("ra/retroarch.cfg"),
            format!(
                "savefile_directory = \"{0}/saves\"\nsystem_directory = \"{0}/bios\"\n\
                 sort_savefiles_by_content_enable = \"true\"\nsort_savefiles_enable = \"false\"\n",
                root.display()
            ),
        )
        .unwrap();
        let save = root.join(format!("saves/snes/{GOLDEN}.srm"));
        // A RomM with the game's BIOS, and a playthrough another device has already played through.
        let server = crate::fake_romm::FakeRomm::start().await;
        server.name_rom(1, GOLDEN);
        server.firmware(7, "bios.bin", b"BIOS");
        server.played_elsewhere(1, b"from the other device");

        let settings = Settings {
            retroarch_config: Some(root.join("ra/retroarch.cfg")),
            // A RetroArch command line in shape — `-L` names the core — that "plays" by writing a save.
            launch_command: Some(vec![
                "sh".into(),
                "-c".into(),
                format!(
                    "printf 'played here' > '{}'; ls '{}' > '{}'",
                    save.display(),
                    root.join("store/playing").display(),
                    root.join("seen").display()
                ),
                "-L".into(),
                "/cores/snes9x_libretro.so".into(),
            ]),
            ..Settings::default()
        };
        let ctx = Context {
            client: RommClient::new().unwrap(),
            connection: Some(Connection {
                host: server.host.clone(),
                token: "t".into(),
                insecure: false,
                token_id: None,
                token_name: None,
                device_id: Some("launch-deck".into()),
            }),
            retroarch_config: settings.retroarch_config.clone(),
            store: root.join("store"),
        };
        let mut game = installed(&[&format!("{GOLDEN}.sfc")]);
        game.system_id = "snes".into();
        game.platform_id = Some(7);
        game.dir = root.join("games/snes");

        let notes = after_download(ctx.clone(), settings.clone(), game.clone()).await;
        assert_eq!(notes, ["BIOS and saves synced"], "said, not named");
        assert_eq!(fs::read_to_string(root.join("bios/bios.bin")).unwrap(), "BIOS");
        assert_eq!(fs::read_to_string(&save).unwrap(), "from the other device");

        let mut stages = Vec::new();
        let session = play(ctx.clone(), settings.clone(), game.clone(), Stop::default(), |stage| stages.push(stage)).await.unwrap();
        assert!(session.exit.success, "{session:?}");
        assert_eq!(stages, [Stage::Running, Stage::Saving]);
        assert_eq!(session.notes, ["saves synced"], "nothing new to pull before, the new save after");
        let seen = fs::read_to_string(root.join("seen")).unwrap();
        assert!(seen.trim().ends_with(".start") && seen.lines().count() == 1, "its marker, while it ran: {seen:?}");
        assert_eq!(fs::read_dir(root.join("store/playing")).unwrap().count(), 0, "and gone once it closed");

        // Asked to resume, it does only once there is a state in slot 0 to boot into: RetroArch will
        // not start at all over a missing one.
        let resuming = Settings { resume_state: true, ..settings.clone() };
        let session = play(ctx.clone(), resuming.clone(), game.clone(), Stop::default(), |_| {}).await.unwrap();
        assert!(!session.notes.iter().any(|n| n.contains("resumed")), "{:?}", session.notes);
        let plan = Plan::new(&resuming, &game);
        let states = sync::retroarch::locate(resuming.retroarch_config.as_deref()).unwrap().game_states_dir(&plan.rom, Some("snes9x")).unwrap();
        fs::create_dir_all(&states).unwrap();
        fs::write(states.join(format!("{GOLDEN}.state")), "state").unwrap();
        let session = play(ctx, resuming, game, Stop::default(), |_| {}).await.unwrap();
        assert!(session.notes.iter().any(|n| n.contains("resumed from the newest save state")), "{:?}", session.notes);
        assert_eq!(server.current_save(1).as_deref(), Some(b"played here".as_slice()), "what it played is the playthrough's now");
        let _ = fs::remove_dir_all(&root);
    }

    /// RetroArch's Auto Load State on, a game with an auto state, and Deckhand asked not to resume: the
    /// launch turns it off for itself, and puts RetroArch's own back after — which RetroArch, saving
    /// its settings as it quits, overwrote.
    #[tokio::test]
    async fn a_launch_not_resuming_keeps_retroarch_from_loading_the_auto_state_and_puts_its_setting_back() {
        const GAME: &str = "Golden Tactics (USA)";
        let root = std::env::temp_dir().join(format!("deckhand-launch-auto-load-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("ra")).unwrap();
        fs::create_dir_all(root.join("games/snes")).unwrap();
        fs::write(root.join(format!("games/snes/{GAME}.sfc")), "rom").unwrap();
        let config = root.join("ra/retroarch.cfg");
        fs::write(
            &config,
            format!(
                "savefile_directory = \"{0}/saves\"\nsavestate_directory = \"{0}/states\"\n\
                 savestate_auto_load = \"true\"\nconfig_save_on_exit = \"true\"\n",
                root.display()
            ),
        )
        .unwrap();
        fs::create_dir_all(root.join("states")).unwrap();
        fs::write(root.join(format!("states/{GAME}.state.auto")), "state").unwrap();

        // RetroArch in shape: what it was handed noted, and what was laid over its config saved into
        // it as it quits.
        let args = root.join("args");
        let script = format!(
            "printf '%s\\n' \"$@\" > '{args}'; for a; do last=$a; done; case \"$last\" in *.cfg) \
             grep -v '^savestate_auto_load' '{cfg}' > '{cfg}.new'; cat \"$last\" >> '{cfg}.new'; mv '{cfg}.new' '{cfg}';; esac",
            args = args.display(),
            cfg = config.display()
        );
        let settings = Settings {
            retroarch_config: Some(config.clone()),
            launch_command: Some(vec!["sh".into(), "-c".into(), script, "-L".into(), "/cores/snes9x_libretro.so".into()]),
            ..Settings::default()
        };
        let ctx = Context { client: RommClient::new().unwrap(), connection: None, retroarch_config: Some(config.clone()), store: root.join("store") };
        let mut game = installed(&[&format!("{GAME}.sfc")]);
        game.system_id = "snes".into();
        game.dir = root.join("games/snes");
        let auto_load = || sync::retroarch::setting(&config, sync::retroarch::AUTO_LOAD);

        let session = play(ctx.clone(), settings.clone(), game.clone(), Stop::default(), |_| {}).await.unwrap();
        assert!(session.exit.success, "{session:?}");
        assert!(!session.notes.iter().any(|n| n.contains("resumed")), "{:?}", session.notes);
        let handed = fs::read_to_string(&args).unwrap();
        assert!(handed.contains("--appendconfig"), "{handed}");
        assert_eq!(fs::read_to_string(auto_load_file(&ctx.store)).unwrap(), "savestate_auto_load = \"false\"\n");
        assert_eq!(auto_load().as_deref(), Some("true"), "RetroArch's own setting is back");
        assert_eq!(fs::read_dir(root.join("store/playing")).unwrap().count(), 0);

        // Asked to resume, RetroArch's own setting already does it: nothing is laid over.
        let resuming = Settings { resume_state: true, ..settings.clone() };
        let session = play(ctx.clone(), resuming, game, Stop::default(), |_| {}).await.unwrap();
        assert!(session.notes.iter().any(|n| n.contains("resumed from the newest save state")), "{:?}", session.notes);
        assert!(!fs::read_to_string(&args).unwrap().contains("--appendconfig"));

        // Deckhand ended with the game, which quit after: the next Deckhand puts it back, RomM or not.
        let laid = AutoLoad::lay(&ctx.store, &config, false).unwrap();
        let mut plan_game = Plan::new(&settings, &installed(&[&format!("{GAME}.sfc")])).game();
        plan_game.rom = root.join(format!("games/snes/{GAME}.sfc"));
        drop(crate::playing::hold(&ctx.store, 1, plan_game, Some(laid)).unwrap());
        sync::retroarch::set_setting(&config, sync::retroarch::AUTO_LOAD, "false").unwrap();
        assert_eq!(finish_left(&ctx).await, 0, "offline: the saves wait");
        assert_eq!(auto_load().as_deref(), Some("true"));
        let marker = fs::read_dir(root.join("store/playing")).unwrap().next().unwrap().unwrap().path();
        assert!(!fs::read_to_string(&marker).unwrap().contains("auto_load"), "and is not put back twice");
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_session_long_enough_to_be_play_is_posted_and_a_short_one_is_not() {
        let (host, requests) = crate::stub_server::start_recording(vec![("POST /api/play-sessions", 200, "{}".into())]).await;
        let ctx = Context {
            client: RommClient::new().unwrap(),
            connection: Some(Connection { host, token: "t".into(), insecure: false, token_id: None, token_name: None, device_id: None }),
            retroarch_config: None,
            store: PathBuf::new(),
        };
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_782_900_000);
        let mut notes = Vec::new();
        let short = play_session(1, start, start + Duration::from_secs(5));
        assert_eq!(short, None, "a crash on boot is not play");
        assert_eq!(record_session(&ctx, short, &mut notes).await, (None, false));
        assert!(requests.lock().unwrap().is_empty());

        let long = play_session(1, start, start + Duration::from_secs(600));
        assert_eq!(long.as_ref().map(|p| (p.duration_ms, p.save_slot.as_deref())), Some((600_000, Some("autosave"))));
        let (ended, owed) = record_session(&ctx, long.clone(), &mut notes).await;
        assert_eq!(ended.as_deref(), Some("2026-07-01T10:10:00Z"));
        assert!(!owed);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(requests.lock().unwrap().len(), 1);

        // RomM out of reach as the game closes: still owed, so its marker stays for the next time.
        let refusing = crate::stub_server::start(vec![("POST /api/play-sessions", 503, "{}".into())]).await;
        let ctx = Context { connection: ctx.connection.map(|c| Connection { host: refusing, ..c }), ..ctx };
        let (ended, owed) = record_session(&ctx, long, &mut notes).await;
        assert!(ended.is_some() && owed);
        assert!(notes.iter().any(|n| n.starts_with("playtime not recorded on RomM yet")), "{notes:?}");
    }

    #[tokio::test]
    async fn romm_hears_a_game_is_being_played_until_it_ends() {
        let (host, requests) = crate::stub_server::start_recording(vec![
            ("POST /api/activity/heartbeat", 200, "{}".into()),
            ("DELETE /api/activity/heartbeat", 204, String::new()),
        ])
        .await;
        let device = |id: Option<&str>| Context {
            client: RommClient::new().unwrap(),
            connection: Some(Connection { host: host.clone(), token: "t".into(), insecure: false, token_id: None, token_name: None, device_id: id.map(str::to_string) }),
            retroarch_config: None,
            store: PathBuf::new(),
        };
        let game = tokio::time::sleep(Duration::from_millis(300));
        while_playing(&device(Some("deck-1")), 42, None, game).await;
        let lines = requests.lock().unwrap().clone();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("POST /api/activity/heartbeat"));
        assert!(lines[1].starts_with("DELETE /api/activity/heartbeat?device_id=deck-1"));

        // Not yet a device RomM knows: nobody to say it of.
        requests.lock().unwrap().clear();
        assert_eq!(while_playing(&device(None), 42, None, async { 7 }).await, 7);
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_romm_without_activity_is_not_asked_again_while_the_game_runs() {
        let (host, requests) = crate::stub_server::start_recording(vec![]).await;
        let ctx = Context {
            client: RommClient::new().unwrap(),
            connection: Some(Connection { host, token: "t".into(), insecure: false, token_id: None, token_name: None, device_id: Some("d".into()) }),
            retroarch_config: None,
            store: PathBuf::new(),
        };
        let finished = while_playing(&ctx, 42, None, async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            "exit"
        });
        assert_eq!(finished.await, "exit", "the game's own answer, whatever RomM said");
        let beats = requests.lock().unwrap().iter().filter(|l| l.starts_with("POST")).count();
        assert_eq!(beats, 1);
    }

    #[test]
    fn a_process_is_waited_on_and_its_last_word_kept() {
        let ok = run(&["sh".into(), "-c".into(), "echo starting; echo done".into()], &AtomicU32::new(0)).unwrap();
        assert!(ok.success);
        let failed = run(&["sh".into(), "-c".into(), "echo out; echo 'no such game' >&2; exit 3".into()], &AtomicU32::new(0)).unwrap();
        assert_eq!((failed.success, failed.code, failed.last_line.as_deref()), (false, Some(3), Some("no such game")));
        assert!(run(&["/nonexistent/launcher".into()], &AtomicU32::new(0)).unwrap_err().contains("could not start"));
    }

    /// RomM rebuilt under the device, and Steam starts a game by the id it had: the game plays, and
    /// nothing of it — its save, that it is being played — goes to the game RomM keeps there now.
    #[tokio::test]
    async fn a_game_whose_id_a_rebuilt_romm_gave_to_another_plays_without_its_saves_moving() {
        const HARBOUR: &str = "Sunken Harbour (USA)";
        let root = std::env::temp_dir().join(format!("deckhand-launch-rebuilt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("ra")).unwrap();
        fs::create_dir_all(root.join("games/snes")).unwrap();
        fs::write(root.join(format!("games/snes/{HARBOUR}.sfc")), "rom").unwrap();
        fs::write(root.join("ra/retroarch.cfg"), format!("savefile_directory = \"{}/saves\"\n", root.display())).unwrap();
        let save = root.join(format!("saves/{HARBOUR}.srm"));
        let zephyr = serde_json::json!({ "id": 1, "fs_name_no_ext": "Zephyr (Japan)", "created_at": "2026-10-12T19:00:00+00:00" });
        let (host, requests) = crate::stub_server::start_recording(vec![("GET /api/roms/1/simple", 200, zephyr.to_string())]).await;

        let settings = Settings {
            retroarch_config: Some(root.join("ra/retroarch.cfg")),
            launch_command: Some(vec!["sh".into(), "-c".into(), format!("mkdir -p '{0}' && printf 'played' > '{1}'", root.join("saves").display(), save.display()), "-L".into(), "/cores/snes9x_libretro.so".into()]),
            ..Settings::default()
        };
        let ctx = Context {
            client: RommClient::new().unwrap(),
            connection: Some(Connection { host, token: "t".into(), insecure: false, token_id: None, token_name: None, device_id: Some("deck".into()) }),
            retroarch_config: settings.retroarch_config.clone(),
            store: root.join("store"),
        };
        let mut game = installed(&[&format!("{HARBOUR}.sfc")]);
        game.system_id = "snes".into();
        game.platform_id = Some(7);
        game.dir = root.join("games/snes");
        game.stamp = Some(Stamp { stem: HARBOUR.into(), born: Some("2026-08-01T22:26:48+00:00".into()) });

        let mut stages = Vec::new();
        let session = play(ctx, settings, game, Stop::default(), |stage| stages.push(stage)).await.unwrap();

        assert!(session.exit.success && fs::read_to_string(&save).unwrap() == "played", "the game ran");
        assert_eq!(stages, [Stage::Running], "with no save going up, nothing waits on one after");
        assert_eq!(session.notes.len(), 1, "{:?}", session.notes);
        assert!(session.notes[0].contains("\"Zephyr (Japan)\""), "and says why its save stayed: {:?}", session.notes);
        let asked = requests.lock().unwrap().clone();
        assert!(asked.iter().all(|r| r.starts_with("GET /api/roms/1/simple")), "RomM was asked, and told nothing: {asked:?}");
        let _ = fs::remove_dir_all(&root);
    }
    /// A game asked to stop while it runs — Steam's *Exit game* — hears it where it runs, writes its
    /// save as it closes, and the launch sees its closing through.
    #[tokio::test]
    async fn a_game_asked_to_stop_closes_the_way_its_own_quit_does() {
        let root = std::env::temp_dir().join(format!("deckhand-launch-stop-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("games/snes")).unwrap();
        fs::write(root.join("games/snes/Some Game (USA).sfc"), "rom").unwrap();
        let save = root.join("save");
        let settings = Settings {
            launch_command: Some(vec![
                "sh".into(),
                "-c".into(),
                format!("trap 'printf saved > {}; exit 0' TERM; while :; do sleep 0.1; done", save.display()),
            ]),
            ..Settings::default()
        };
        let ctx = Context { client: RommClient::new().unwrap(), connection: None, retroarch_config: None, store: root.join("store") };
        let mut game = installed(&["Some Game (USA).sfc"]);
        game.system_id = "snes".into();
        game.dir = root.join("games/snes");

        let stop = Stop::default();
        let asking = {
            let stop = stop.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                stop.ask();
            })
        };
        let session = play(ctx.clone(), settings.clone(), game.clone(), stop, |_| {}).await.unwrap();
        asking.await.unwrap();
        assert!(session.exit.success, "{session:?}");
        assert_eq!(fs::read_to_string(&save).unwrap(), "saved");
        assert_eq!(fs::read_dir(root.join("store/playing")).unwrap().count(), 0, "its closing seen through");

        let stopped = Stop::default();
        stopped.ask();
        assert!(play(ctx, settings, game, stopped, |_| {}).await.unwrap_err().contains("before it started"));
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_game_that_does_not_close_in_time_is_left_to_its_marker() {
        let mut child = Command::new("sh").args(["-c", "trap '' TERM; while :; do sleep 0.1; done"]).spawn().unwrap();
        let pid = AtomicU32::new(child.id());
        let stop = Stop::default();
        stop.ask();
        let game = std::future::pending::<()>();
        assert_eq!(unless_stopped(&stop, &pid, Duration::from_millis(300), game).await, None);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Deckhand ended with its game, which wrote a new save first: whichever Deckhand starts next
    /// sends the save and the time played, and lets the marker go — or keeps it while RomM cannot
    /// take them.
    #[tokio::test]
    async fn a_game_an_earlier_launch_never_saw_close_is_finished_by_the_next() {
        const GAME: &str = "Some Game (USA)";
        let root = std::env::temp_dir().join(format!("deckhand-launch-left-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("ra")).unwrap();
        fs::create_dir_all(root.join("games/snes")).unwrap();
        fs::create_dir_all(root.join("saves")).unwrap();
        fs::write(root.join(format!("games/snes/{GAME}.sfc")), "rom").unwrap();
        fs::write(root.join("ra/retroarch.cfg"), format!("savefile_directory = \"{}/saves\"\n", root.display())).unwrap();
        fs::write(root.join(format!("saves/{GAME}.srm")), "played here").unwrap();
        let game = crate::emulators::Game {
            title: GAME.into(),
            rom: root.join(format!("games/snes/{GAME}.sfc")),
            system: "snes".into(),
            emulator: Emulator::Core("snes9x".into()),
            stamp: None,
            inside: None,
        };
        let context = |host: String| Context {
            client: RommClient::new().unwrap(),
            connection: Some(Connection { host, token: "t".into(), insecure: false, token_id: None, token_name: None, device_id: None }),
            retroarch_config: Some(root.join("ra/retroarch.cfg")),
            store: root.join("store"),
        };
        // Ten minutes in, and Deckhand ended with the game: last touched as it went.
        let held = crate::playing::hold(&root.join("store"), 1, game, None).unwrap();
        let end = held.start() + Duration::from_secs(600);
        drop(held);
        let marker = fs::read_dir(root.join("store/playing")).unwrap().next().unwrap().unwrap().path();
        fs::OpenOptions::new().write(true).open(&marker).unwrap().set_modified(end).unwrap();

        let offline = crate::stub_server::start(vec![]).await;
        assert_eq!(finish_left(&context(offline)).await, 0);
        assert!(marker.is_file(), "kept while RomM cannot take it");

        let server = crate::fake_romm::FakeRomm::start().await;
        assert_eq!(finish_left(&context(server.host.clone())).await, 1);
        assert!(!marker.exists());
        assert_eq!(server.current_save(1).as_deref(), Some(b"played here".as_slice()), "the save it wrote went up");
        // Ten minutes, to the millisecond the marker was touched at: the test set that from the
        // real clock, so it is ten minutes and a little.
        let plays = server.plays();
        assert_eq!(plays.len(), 1, "and the ten minutes: {plays:?}");
        assert!((600_000..601_000).contains(&plays[0].duration_ms), "{plays:?}");
        let _ = fs::remove_dir_all(&root);
    }
}
