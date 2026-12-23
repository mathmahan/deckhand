//! The save sync end to end: devices playing and syncing against [`crate::testing::fake_romm`], a RomM that
//! keeps state and decides the way RomM 5.5 was seen to.
//!
//! Each test is a story told in launches — a Deck and a PC, progress made on one and taken up on the
//! other, offline play on both, another client playing on in the browser, a playthrough deleted on
//! the server — with what must be true after each step: what moved, what the channel now holds, and
//! that no progress was lost.
//!
//! A game's saves are one channel here, keyed to its only file, whose id is the game's — see the
//! fake's `GET /api/roms/{id}`. So [`held`] is what the playthrough holds now, and
//! `server.rows(ROM_ID)` is every save row the game ever had, in a moment or not.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use super::threads::{Place, Thread};
use super::{Choice, Conflict, Report, Resolver, retroarch, sync_rom, with_resolver};
use crate::config::Connection;
use crate::testing::fake_romm::FakeRomm;
use crate::romm::RommClient;
use crate::romm::models::ChannelKey;

const GAME: &str = "Golden Tactics (USA)";
const ROM_ID: i64 = 1;

/// One device: a flat RetroArch install with the game on it, and the app's own store.
struct Device {
    root: PathBuf,
    conn: Connection,
}

impl Device {
    fn new(name: &str, server: &FakeRomm) -> Self {
        let root = std::env::temp_dir().join(format!("deckhand-scenario-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("ra/saves")).unwrap();
        fs::create_dir_all(root.join("roms/snes")).unwrap();
        fs::write(root.join("ra/retroarch.cfg"), "savefile_directory = \":/saves\"\n").unwrap();
        fs::write(root.join("roms/snes").join(format!("{GAME}.sfc")), "rom").unwrap();
        let device = format!("device-{name}");
        server.device(&device);
        let conn = Connection {
            host: server.host.clone(),
            token: "rmm_test".into(),
            insecure: false,
            token_id: None,
            token_name: None,
            device_id: Some(device),
        };
        Self { root, conn }
    }

    fn id(&self) -> &str {
        self.conn.device_id.as_deref().unwrap()
    }

    fn save_path(&self) -> PathBuf {
        self.root.join("ra/saves").join(format!("{GAME}.srm"))
    }

    /// Play: the game writes `progress` at `at`, by this device's clock.
    fn play(&self, progress: &str, at: SystemTime) {
        fs::write(self.save_path(), progress).unwrap();
        fs::File::options().write(true).open(self.save_path()).unwrap().set_modified(at).unwrap();
    }

    fn save(&self) -> Option<String> {
        fs::read_to_string(self.save_path()).ok()
    }

    fn store(&self) -> PathBuf {
        self.root.join("store")
    }

    fn backups(&self) -> Vec<String> {
        let mut kept: Vec<String> = fs::read_dir(self.store().join("save-backups"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| fs::read_to_string(e.path()).unwrap())
            .collect();
        kept.sort();
        kept
    }

    /// The sync around a launch of the game, as the app runs it.
    async fn launch(&self) -> Report {
        self.launch_at().await.unwrap()
    }

    /// Start a playthrough called `label`, as the game page's button does — see
    /// [`super::channels::begin`].
    async fn begin(&self, label: &str, from: super::channels::Start) -> Report {
        super::channels::begin(&RommClient::new().unwrap(), &self.conn, &self.store(), &self.job(), label, from).await.unwrap()
    }

    /// Play on in the playthrough called `label`, as the Saves page's X does: its newest moment
    /// comes down here and it becomes the one this device syncs — see [`super::channels::restore`].
    async fn join(&self, label: &str) -> Report {
        let client = RommClient::new().unwrap();
        let channels = client.fetch_channels(&self.conn, ChannelKey::RomFile(ROM_ID)).await.unwrap();
        let channel = channels.into_iter().find(|c| c.label == label).expect("a playthrough of that name");
        let current = channel.current.clone().expect("a moment in it to come to");
        super::channels::restore(&client, &self.conn, &self.store(), &self.job(), &channel.id, &current).await.unwrap()
    }

    /// This game as a playthrough verb takes it: the one save, with the states beside it only
    /// where this device has a states folder at all, so a story about saves is weighed on saves.
    fn job(&self) -> super::channels::Job {
        super::channels::Job {
            thread: Thread {
                rom_id: ROM_ID,
                stamp: None,
                name: format!("{GAME}.srm"),
                emulator: "snes9x".into(),
                place: Place::File(self.save_path()),
            },
            key: ChannelKey::RomFile(ROM_ID),
            states: self.states_dir().is_dir().then(|| super::channels::Here {
                dir: self.states_dir(),
                stem: GAME.into(),
                core: "snes9x".into(),
            }),
        }
    }

    fn states_dir(&self) -> PathBuf {
        self.root.join("ra/states")
    }

    /// The emulator writes a save state in slot `slot`.
    fn put_state(&self, slot: u32, moment: &str) {
        fs::create_dir_all(self.states_dir()).unwrap();
        fs::write(self.states_dir().join(format!("{GAME}.state{slot}")), moment).unwrap();
    }

    /// The state files on this device now, by name.
    fn states_here(&self) -> Vec<String> {
        let mut found: Vec<String> = fs::read_dir(self.states_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        found.sort();
        found
    }

    /// The same, with the failure left for the caller.
    async fn launch_at(&self) -> Result<Report, String> {
        let install = retroarch::read(&self.root.join("ra/retroarch.cfg")).unwrap();
        let rom = self.root.join("roms/snes").join(format!("{GAME}.sfc"));
        sync_rom(&RommClient::new().unwrap(), &self.conn, &install, &self.store(), &rom, "snes", Some("snes9x"), ROM_ID, None).await
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[tokio::test]
async fn a_second_playthrough_starts_from_this_devices_save_and_is_the_one_it_syncs() {
    let server = FakeRomm::start().await;
    let deck = Device::new("branching", &server);
    deck.play("chapter 1", server.now());
    deck.launch().await;
    let first = server.channels(ROM_ID)[0].id.clone();

    // Starting one makes a second playthrough, with the save here as its first moment. Nothing on
    // disk moves: this is the same save, now the start of two lines rather than one.
    let report = deck.begin("speedrun", super::channels::Start::Here).await;
    assert_eq!(report.pushed.len(), 1, "{report:?}");
    assert_eq!(deck.save().as_deref(), Some("chapter 1"), "the save here is left where it is");
    let channels = server.channels(ROM_ID);
    assert_eq!(channels.len(), 2, "the playthrough it was on is left as it is");
    let second = channels.iter().find(|c| c.label == "speedrun").expect("named as asked").id.clone();
    assert_ne!(second, first);

    // And this device is on it: playing on sends the next save there, while the playthrough it
    // came from keeps the moment it had.
    deck.play("chapter 2", server.now());
    deck.launch().await;
    assert_eq!(server.saves_in(&second), vec!["chapter 1", "chapter 2"], "both moments are the new line's");
    assert_eq!(server.saves_in(&first), vec!["chapter 1"], "the first playthrough did not move");
}

/// The second device, which is the half of a playthrough that one device cannot test. A line
/// started on one is nothing to another until it is joined: a device already on the first line
/// stays on it and keeps playing there, and joining the new one is a thing the player does, once,
/// on purpose.
#[tokio::test]
async fn a_playthrough_started_on_one_device_reaches_another_only_when_it_joins() {
    let server = FakeRomm::start().await;
    let (deck, pc) = (Device::new("joining-deck", &server), Device::new("joining-pc", &server));

    // Both on the game's first playthrough, which is where a game that has only ever had one is.
    deck.play("chapter 1", server.now());
    deck.launch().await;
    pc.launch().await;
    assert_eq!(pc.save().as_deref(), Some("chapter 1"), "the pc took up where the deck was");
    let first = server.channels(ROM_ID)[0].id.clone();

    // The deck starts a second one and plays on in it.
    deck.begin("speedrun", super::channels::Start::Here).await;
    deck.play("a different route", server.now());
    deck.launch().await;
    let second = server.channels(ROM_ID).into_iter().find(|c| c.label == "speedrun").expect("named as asked").id.clone();

    // The pc is not carried along. It is still on the first playthrough and its own progress goes
    // there: a branch is a line of its own, not a move every device follows.
    pc.play("chapter 2", server.now());
    pc.launch().await;
    assert_eq!(pc.save().as_deref(), Some("chapter 2"), "nothing of the deck's new line reached it");
    assert_eq!(server.saves_in(&first), vec!["chapter 1", "chapter 2"], "the pc played on where it was");
    assert_eq!(server.saves_in(&second), vec!["chapter 1", "a different route"], "and the deck's line is its own");

    // Joining is deliberate, and it is a restore: the playthrough's newest moment comes down here,
    // what was here is kept, and from then on this device plays on in that line.
    pc.join("speedrun").await;
    assert_eq!(pc.save().as_deref(), Some("a different route"), "the deck's newest moment is here now");
    assert_eq!(pc.backups(), vec!["chapter 2"], "and what the pc had is beside it, not lost");

    pc.play("further along that route", server.now());
    pc.launch().await;
    assert_eq!(
        server.saves_in(&second),
        vec!["chapter 1", "a different route", "further along that route"],
        "both devices now play the same line"
    );
    assert_eq!(server.saves_in(&first), vec!["chapter 1", "chapter 2"], "and the first line did not move");
}

/// A device that has never synced this game has no memory to go by, so it joins the playthrough
/// RomM itself calls the game's — the one labelled `default` — and not the newest.
///
/// This is what [`super::channels::pick`]'s middle rule is for, and the reason nothing in Deckhand
/// moves that label about: it is RomM's word for the line a game's single save became, and a
/// device arriving with nothing is right to take it.
#[tokio::test]
async fn a_device_that_has_never_synced_the_game_joins_the_playthrough_romm_calls_its_own() {
    let server = FakeRomm::start().await;
    let deck = Device::new("arriving-deck", &server);
    deck.play("chapter 1", server.now());
    deck.launch().await;
    let first = server.channels(ROM_ID)[0].id.clone();

    // A second line, left newer than the first, so which one arrives says which was picked.
    deck.begin("speedrun", super::channels::Start::Here).await;
    deck.play("a different route", server.now());
    deck.launch().await;

    let arriving = Device::new("arriving-pc", &server);
    arriving.launch().await;
    assert_eq!(arriving.save().as_deref(), Some("chapter 1"), "the first playthrough, not the newest");

    // And it is on it, not merely holding its save: what it plays goes back to the same line.
    arriving.play("chapter 2", server.now());
    arriving.launch().await;
    assert_eq!(server.saves_in(&first), vec!["chapter 1", "chapter 2"]);
}

/// Starting one clean: this device's save and its states go to the backups and come off the disk,
/// so the game opens where a game never played opens. The playthrough it was on keeps every moment
/// it had, and the first save of the new run is the new playthrough's first moment.
#[tokio::test]
async fn a_clean_playthrough_sets_this_devices_save_aside_and_takes_the_next_save_as_its_first_moment() {
    let server = FakeRomm::start().await;
    let deck = Device::new("clean", &server);
    deck.play("chapter 1", server.now());
    deck.launch().await;
    let first = server.channels(ROM_ID)[0].id.clone();
    deck.put_state(1, "a moment of chapter 1");

    let report = deck.begin("second time through", super::channels::Start::Clean).await;
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.pushed.len(), 0, "a clean start sends nothing: the playthrough begins empty");
    assert_eq!(deck.save(), None, "the save is off the disk, so the game starts over");
    assert!(deck.states_here().is_empty(), "and so are the states that went with it");
    assert_eq!(deck.backups(), vec!["a moment of chapter 1", "chapter 1"], "both are kept, and nothing is lost");
    assert_eq!(server.saves_in(&first), vec!["chapter 1"], "the playthrough it was on keeps what it held");

    // And this device is on the new one: the first save of the new run goes there, not into the
    // playthrough the save that was here belonged to.
    let channels = server.channels(ROM_ID);
    assert_eq!(channels.len(), 2, "the new playthrough is there, holding nothing yet");
    let second = channels.iter().find(|c| c.label == "second time through").expect("named as asked").id.clone();
    deck.play("a fresh start", server.now());
    deck.launch().await;
    assert_eq!(server.saves_in(&second), vec!["a fresh start"], "the new run's first save is its first moment");
    assert_eq!(server.saves_in(&first), vec!["chapter 1"], "and the first playthrough still did not move");
}

/// The channel engine over `threads`, as a sync of this game runs it: one job each, keyed to the
/// game's rom file, with no bank — these scenarios are about saves.
async fn through_channels(device: &Device, threads: Vec<Thread>) -> Report {
    let jobs = threads.into_iter().map(|thread| super::channels::Job { thread, key: ChannelKey::RomFile(ROM_ID), states: None }).collect();
    super::channels::sync(&RommClient::new().unwrap(), &device.conn, &device.store(), jobs).await.unwrap()
}

/// What the game's playthrough holds now, as text.
fn held(server: &FakeRomm) -> Option<String> {
    server.current_save(ROM_ID).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// Every save row the game has, oldest first, as text — the playthrough's history and anything
/// outside it.
fn rows(server: &FakeRomm) -> Vec<String> {
    server.rows(ROM_ID).into_iter().map(|r| String::from_utf8_lossy(&r.bytes).into_owned()).collect()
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

#[tokio::test]
async fn a_save_goes_up_once_and_then_nothing_moves() {
    let server = FakeRomm::start().await;
    let deck = Device::new("once", &server);
    deck.play("progress", server.now());

    let report = deck.launch().await;
    assert_eq!(report.pushed, [format!("{GAME}.srm")], "{report:?}");
    assert_eq!(held(&server).as_deref(), Some("progress"), "the playthrough holds what was played");
    let channel = server.channels(ROM_ID).pop().expect("a playthrough made for the game");
    assert_eq!(server.played_from(ROM_ID, deck.id()), channel.current, "RomM records the pushing device as playing from it");
    assert_eq!(server.rows(ROM_ID).first().and_then(|r| r.origin.clone()), Some(deck.id().to_string()), "and as its author");

    // A push is two requests of the same name — the manifest, then the parts RomM asked for — so
    // what shows the second sync sent nothing is the count standing still, not its value.
    let sent = server.requests("POST /api/snapshots");
    let report = deck.launch().await;
    assert_eq!((report.in_sync, report.pushed.len(), report.pulled.len()), (1, 0, 0), "{report:?}");
    assert_eq!(server.requests("POST /api/snapshots"), sent, "the second sync sends nothing");
    assert_eq!(server.snapshots(&channel.id).len(), 1, "and leaves the history one moment long");
}

#[tokio::test]
async fn progress_hops_between_devices_without_a_conflict() {
    let server = FakeRomm::start().await;
    let (deck, pc) = (Device::new("hop-deck", &server), Device::new("hop-pc", &server));

    deck.play("chapter 1", server.now());
    deck.launch().await;

    // A device that has never had the save takes the playthrough's on its first launch, and says so.
    let report = pc.launch().await;
    assert_eq!(report.pulled, [format!("{GAME}.srm")], "{report:?}");
    assert_eq!(pc.save().as_deref(), Some("chapter 1"));
    let channel = server.channels(ROM_ID).pop().unwrap();
    assert_eq!(server.played_from(ROM_ID, pc.id()), channel.current, "held once the bytes were in place");

    // Played there, then back here: each side moved alone, so each sync is a plain transfer.
    server.advance(Duration::from_secs(600));
    pc.play("chapter 2", server.now());
    let report = pc.launch().await;
    assert_eq!(report.pushed.len(), 1, "not refused: the PC holds the moment it builds on — {report:?}");
    let report = deck.launch().await;
    assert_eq!(report.pulled.len(), 1, "{report:?}");
    assert!(report.conflicts.is_empty(), "{report:?}");
    assert_eq!(deck.save().as_deref(), Some("chapter 2"));
    assert!(deck.backups().is_empty(), "nothing here had progress to keep");
}

#[tokio::test]
async fn offline_play_on_two_devices_is_put_to_the_player() {
    let server = FakeRomm::start().await;
    let (deck, pc) = (Device::new("offline-deck", &server), Device::new("offline-pc", &server));
    deck.play("chapter 1", server.now());
    deck.launch().await;
    pc.launch().await;

    // Both play from chapter 1; the PC syncs first, so the playthrough moves past what the Deck has.
    server.advance(Duration::from_secs(600));
    deck.play("deck: chapter 2", server.now());
    server.advance(Duration::from_secs(600));
    pc.play("pc: chapter 3", server.now());
    pc.launch().await;

    let (resolver, asked) = chooser(Choice::Local);
    let report = with_resolver(resolver, deck.launch()).await;
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1, "the player is asked: {report:?}");
    assert!(report.conflicts[0].contains("kept this device's"), "{report:?}");
    assert_eq!(deck.save().as_deref(), Some("deck: chapter 2"));

    // Kept here, and the playthrough moved to it — the PC's moment stays in the history behind it.
    assert_eq!(held(&server).as_deref(), Some("deck: chapter 2"));
    assert_eq!(rows(&server), ["chapter 1", "pc: chapter 3", "deck: chapter 2"], "nothing was overwritten");
}

#[tokio::test]
async fn with_nobody_to_ask_the_newer_side_wins_and_the_loser_is_kept() {
    let server = FakeRomm::start().await;
    let (deck, pc) = (Device::new("newer-deck", &server), Device::new("newer-pc", &server));
    deck.play("chapter 1", server.now());
    deck.launch().await;
    pc.launch().await;

    server.advance(Duration::from_secs(600));
    deck.play("deck: chapter 2", server.now());
    server.advance(Duration::from_secs(600));
    pc.play("pc: chapter 3", server.now());
    pc.launch().await;

    let report = deck.launch().await;
    assert!(report.conflicts[0].contains("kept RomM's"), "{report:?}");
    assert_eq!(deck.save().as_deref(), Some("pc: chapter 3"));
    assert_eq!(deck.backups(), ["deck: chapter 2"], "the Deck's progress is set aside, not lost");
}

#[tokio::test]
async fn a_change_goes_up_however_wrong_this_device_s_clock_is() {
    let server = FakeRomm::start().await;
    let deck = Device::new("skew", &server);
    deck.play("chapter 1", server.now());
    deck.launch().await;

    // An hour behind the server's clock: the new save looks older than the last sync. The channel
    // engine never weighs clocks — the content's hash against the agreement says it changed.
    server.advance(Duration::from_secs(60));
    deck.play("chapter 2", server.now() - Duration::from_secs(3600));
    let report = deck.launch().await;
    assert_eq!(report.pushed.len(), 1, "{report:?}");
    assert_eq!(held(&server).as_deref(), Some("chapter 2"));
}

#[tokio::test]
async fn a_playthrough_deleted_on_romm_is_made_again_by_the_next_sync() {
    let server = FakeRomm::start().await;
    let deck = Device::new("deleted", &server);
    deck.play("chapter 1", server.now());
    deck.launch().await;

    // The playthrough is deleted on RomM. There is nothing left to compare against, so the next
    // sync starts one from what is here rather than leaving the device's progress nowhere.
    server.delete_channels(ROM_ID);
    let report = deck.launch().await;
    assert_eq!(report.pushed.len(), 1, "{report:?}");
    assert_eq!(held(&server).as_deref(), Some("chapter 1"));
    assert_eq!(server.channels(ROM_ID).len(), 1, "one playthrough, not two");
}

#[tokio::test]
async fn another_client_playing_on_in_the_browser_comes_down() {
    let server = FakeRomm::start().await;
    let deck = Device::new("in-place", &server);
    deck.play("chapter 1", server.now());
    deck.launch().await;

    // RomM's own player goes on from the playthrough's newest moment and records its own.
    server.moved_on(ROM_ID, b"chapter 2, in the browser");
    let report = deck.launch().await;
    assert_eq!(report.pulled.len(), 1, "{report:?}");
    assert_eq!(deck.save().as_deref(), Some("chapter 2, in the browser"));
}

#[tokio::test]
async fn a_download_that_is_not_what_romm_described_is_not_written() {
    let server = FakeRomm::start().await;
    let (deck, pc) = (Device::new("corrupt-deck", &server), Device::new("corrupt-pc", &server));
    deck.play("chapter 1", server.now());
    deck.launch().await;
    // The bytes on RomM's disk no longer match the hash its moment names.
    server.garble(server.rows(ROM_ID)[0].id, b"garbled");

    let report = pc.launch().await;
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert_eq!(pc.save(), None, "nothing written");
    assert_eq!(server.played_from(ROM_ID, pc.id()), None, "and RomM is not told it arrived");
}

#[tokio::test]
async fn a_push_racing_another_device_s_is_settled_not_forced() {
    let server = FakeRomm::start().await;
    let deck = Device::new("race", &server);
    deck.play("chapter 1", server.now());
    deck.launch().await;

    server.advance(Duration::from_secs(60));
    deck.play("deck: chapter 2", server.now());
    // Between the Deck reading the channel and its push, another client's moment lands.
    server.race_snapshot(b"racer: chapter 3");
    let (resolver, asked) = chooser(Choice::Remote);
    let report = with_resolver(resolver, deck.launch()).await;
    assert_eq!(asked.lock().unwrap().len(), 1, "the refusal became a question: {report:?}");
    assert_eq!(deck.save().as_deref(), Some("racer: chapter 3"));
    assert_eq!(deck.backups(), ["deck: chapter 2"]);
}

#[tokio::test]
async fn a_romm_without_save_channels_syncs_nothing_and_says_what_it_needs() {
    let server = FakeRomm::start().await;
    server.without_save_channels();
    let deck = Device::new("too-old", &server);
    deck.play("chapter 1", server.now());
    let error = deck.launch_at().await.unwrap_err();
    assert!(error.contains("RomM 5.5 or later"), "{error}");
    assert_eq!(deck.save().as_deref(), Some("chapter 1"), "what is here is left exactly as it was");
    assert!(server.rows(ROM_ID).is_empty(), "and nothing went up outside a playthrough");
}

#[tokio::test]
async fn a_set_travels_as_one_zip_hashed_as_romm_hashes_it() {
    let server = FakeRomm::start().await;
    let (deck, pc) = (Device::new("set-deck", &server), Device::new("set-pc", &server));
    let card = |device: &Device| device.root.join("memcards/Mcd001.ps2");
    let folder = "BASLUS-29464EMBR";
    let write = |device: &Device, contents: &str| {
        let dir = card(device).join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SAVE.DAT"), contents).unwrap();
        fs::write(dir.join("icon.sys"), "icon").unwrap();
    };
    let thread = |device: &Device| {
        let target = card(device).join(folder);
        let files = ["SAVE.DAT", "icon.sys"]
            .into_iter()
            .map(|n| (n.to_string(), target.join(n)))
            .filter(|(_, p)| p.exists())
            .collect();
        Thread {
            rom_id: ROM_ID,
            stamp: None,
            name: format!("{folder}.zip"),
            emulator: "pcsx2".into(),
            place: Place::Set(super::standalone::Bundle {
                asset: format!("{folder}.zip"),
                key: target.join(".deckhand-set"),
                files,
                target,
                folder: true,
            }),
        }
    };
    let sync = async |device: &Device| through_channels(device, vec![thread(device)]).await;

    write(&deck, "slot 1");
    assert_eq!(sync(&deck).await.pushed.len(), 1);
    let row = server.rows(ROM_ID).pop().expect("the set, stored as one row");
    let expected = super::hash::set(&[("SAVE.DAT".into(), b"slot 1".to_vec()), ("icon.sys".into(), b"icon".to_vec())]);
    assert_eq!(row.content_hash, expected, "RomM's hash of the zip is the set's");
    assert_eq!(sync(&deck).await.in_sync, 1, "so the next sync sees the same save on both sides");

    let report = sync(&pc).await;
    assert_eq!(report.pulled.len(), 1, "{report:?}");
    assert_eq!(fs::read_to_string(card(&pc).join(folder).join("SAVE.DAT")).unwrap(), "slot 1");
}

/// A game whose saves are several separate folders has nowhere to put them: a playthrough holds one
/// save, so sending them one after another would branch the channel once per folder. It is left
/// alone instead, and the player is told why.
#[tokio::test]
async fn a_game_with_several_separate_saves_is_left_alone_and_told_why() {
    let server = FakeRomm::start().await;
    let deck = Device::new("several", &server);
    let card = deck.root.join("memcards/Mcd001.ps2");
    let set = |folder: &str, contents: &str| {
        let target = card.join(folder);
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("SAVE.DAT"), contents).unwrap();
        Thread {
            rom_id: ROM_ID,
            stamp: None,
            name: format!("{folder}.zip"),
            emulator: "pcsx2".into(),
            place: Place::Set(super::standalone::Bundle {
                asset: format!("{folder}.zip"),
                key: target.join(".deckhand-set"),
                files: vec![("SAVE.DAT".to_string(), target.join("SAVE.DAT"))],
                target,
                folder: true,
            }),
        }
    };
    let threads = vec![set("BASLUS-29464EMBR", "slot 1"), set("BASLUS-29464EMBR-2", "slot 2")];
    let report = through_channels(&deck, threads).await;

    assert!(report.pushed.is_empty() && report.pulled.is_empty() && report.conflicts.is_empty(), "{report:?}");
    assert_eq!(server.channels(ROM_ID).len(), 0, "no playthrough made for it either");
    let said: Vec<&str> = report
        .events
        .iter()
        .filter_map(|e| match &e.happened {
            super::Happened::LeftAlone(why) => Some(why.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(said.len(), 2, "both folders accounted for: {report:?}");
    assert!(said.iter().all(|why| why.contains("keeps several separate saves")), "{said:?}");
}

#[tokio::test]
async fn one_sync_runs_at_a_time() {
    let store = std::env::temp_dir().join(format!("deckhand-lock-{}", std::process::id()));
    let first = super::threads::exclusive(&store).await.unwrap();
    let waiting = tokio::spawn({
        let store = store.clone();
        async move { super::threads::exclusive(&store).await.map(|_| ()) }
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!waiting.is_finished(), "the second waits while the first holds the lock");
    drop(first);
    tokio::time::timeout(Duration::from_secs(5), waiting).await.unwrap().unwrap().unwrap();
    let _ = fs::remove_file(store.join("sync.lock"));
}

#[tokio::test]
async fn a_first_sync_with_different_saves_on_both_sides_asks() {
    let server = FakeRomm::start().await;
    let (deck, pc) = (Device::new("first-both-a", &server), Device::new("first-both-b", &server));
    deck.play("from somewhere else", server.now());
    deck.launch().await;

    // The PC has never synced this game and holds something of its own. Older than the
    // playthrough's by the clocks, and never agreed with it: the clocks are no answer.
    pc.play("played here before Deckhand", server.now() - Duration::from_secs(86_400));
    let (resolver, asked) = chooser(Choice::Local);
    let report = with_resolver(resolver, pc.launch()).await;
    assert_eq!(asked.lock().unwrap().len(), 1, "{report:?}");
    assert_eq!(held(&server).as_deref(), Some("played here before Deckhand"));
}

#[tokio::test]
async fn the_same_save_already_on_both_sides_is_agreed_without_moving_it() {
    let server = FakeRomm::start().await;
    let (deck, pc) = (Device::new("same-a", &server), Device::new("same-b", &server));
    deck.play("the same progress", server.now());
    deck.launch().await;

    // The PC has the same bytes, from a copy made outside Deckhand, and no record of syncing. The
    // digest says the two sides already hold the same thing, so nothing travels either way.
    pc.play("the same progress", server.now() - Duration::from_secs(86_400));
    let sent = server.requests("POST /api/snapshots");
    let report = pc.launch().await;
    assert_eq!((report.in_sync, report.pushed.len(), report.pulled.len()), (1, 0, 0), "{report:?}");
    assert_eq!(server.requests("GET /api/raw/assets/saves/"), 0, "nothing downloaded");
    assert_eq!(server.requests("POST /api/snapshots"), sent, "and nothing pushed after the Deck's first");
}

#[tokio::test]
async fn the_settings_sweep_syncs_every_game_through_its_own_channel() {
    let server = FakeRomm::start().await;
    let deck = Device::new("sweep", &server);
    deck.play("golden progress", server.now());
    fs::write(deck.root.join("ra/saves/Sunken Harbour (USA).srm"), "harbour progress").unwrap();
    fs::write(deck.root.join("ra/saves/Homebrew Thing.srm"), "homebrew").unwrap();
    let builds = vec![
        super::Build { rom_id: ROM_ID, stem: GAME.into(), system_id: "snes".into(), born: None, inside: None },
        super::Build { rom_id: 2, stem: "Sunken Harbour (USA)".into(), system_id: "snes".into(), born: None, inside: None },
    ];
    let install = retroarch::read(&deck.root.join("ra/retroarch.cfg")).unwrap();
    let report = super::run(&RommClient::new().unwrap(), &deck.conn, &install, &builds, &deck.store(), &[], None).await.unwrap();

    let mut pushed = report.pushed.clone();
    pushed.sort();
    assert_eq!(pushed, [format!("{GAME}.srm"), "Sunken Harbour (USA).srm".to_string()], "{report:?}");
    assert_eq!(report.unmatched, ["Homebrew Thing.srm"]);
    assert_eq!(server.current_save(2).as_deref(), Some(b"harbour progress".as_slice()));
    assert_eq!(server.channels(ROM_ID).len() + server.channels(2).len(), 2, "one playthrough each, not one between them");
}

#[tokio::test]
async fn a_sync_for_one_changed_save_sends_only_that_game() {
    let server = FakeRomm::start().await;
    let deck = Device::new("narrow", &server);
    deck.play("golden progress", server.now());
    let harbour = deck.root.join("ra/saves/Sunken Harbour (USA).srm");
    fs::write(&harbour, "harbour progress").unwrap();
    let builds = vec![
        super::Build { rom_id: ROM_ID, stem: GAME.into(), system_id: "snes".into(), born: None, inside: None },
        super::Build { rom_id: 2, stem: "Sunken Harbour (USA)".into(), system_id: "snes".into(), born: None, inside: None },
    ];
    let install = retroarch::read(&deck.root.join("ra/retroarch.cfg")).unwrap();
    let report =
        super::run(&RommClient::new().unwrap(), &deck.conn, &install, &builds, &deck.store(), &[], Some(&[harbour])).await.unwrap();
    assert_eq!(report.pushed, ["Sunken Harbour (USA).srm"], "{report:?}");
    assert!(server.rows(ROM_ID).is_empty(), "the save that did not change was not sent");
    assert_eq!(server.current_save(2).as_deref(), Some(b"harbour progress".as_slice()));
}

#[tokio::test]
async fn the_sweep_brings_down_the_saves_of_games_downloaded_here() {
    let server = FakeRomm::start().await;
    let (deck, pc) = (Device::new("sweep-pull-deck", &server), Device::new("sweep-pull-pc", &server));
    deck.play("chapter 1", server.now());
    deck.launch().await;

    // The PC has the game downloaded and has never played it: no save on disk to find by name.
    let game = crate::emulators::Plan {
        rom_id: ROM_ID,
        inside: None,
        title: GAME.into(),
        rom: pc.root.join("roms/snes").join(format!("{GAME}.sfc")),
        system: "snes".into(),
        platform_id: None,
        launcher: Err("not needed to sync".into()),
        emulator: crate::emulators::Emulator::Core("snes9x".into()),
        stamp: None,
        names: Vec::new(),
    };
    let install = retroarch::read(&pc.root.join("ra/retroarch.cfg")).unwrap();
    let report = super::run(&RommClient::new().unwrap(), &pc.conn, &install, &[], &pc.store(), &[game], None).await.unwrap();
    assert_eq!(report.pulled, [format!("{GAME}.srm")], "{report:?}");
    assert_eq!(pc.save().as_deref(), Some("chapter 1"));
}

#[tokio::test]
async fn a_first_launch_with_no_core_known_says_why_nothing_came_down() {
    let server = FakeRomm::start().await;
    let deck = Device::new("no-core-deck", &server);
    deck.play("chapter 1", server.now());
    deck.launch().await;

    // RetroDECK's layout files saves by core, and nothing says which core runs the game.
    let pc = Device::new("no-core-pc", &server);
    fs::write(
        pc.root.join("ra/retroarch.cfg"),
        "savefile_directory = \":/saves\"\nsort_savefiles_by_content_enable = \"true\"\nsort_savefiles_enable = \"true\"\n",
    )
    .unwrap();
    let install = retroarch::read(&pc.root.join("ra/retroarch.cfg")).unwrap();
    let rom = pc.root.join("roms/snes").join(format!("{GAME}.sfc"));
    let report = sync_rom(&RommClient::new().unwrap(), &pc.conn, &install, &pc.store(), &rom, "snes", None, ROM_ID, None).await.unwrap();
    assert!(report.pulled.is_empty(), "{report:?}");
    assert!(report.notes.iter().any(|n| n.contains("no save here yet")), "{report:?}");
}

#[tokio::test]
async fn a_device_that_is_only_behind_takes_the_newer_save_without_a_question() {
    let server = FakeRomm::start().await;
    let (deck, pc) = (Device::new("behind-deck", &server), Device::new("behind-pc", &server));
    deck.play("chapter 1", server.now());
    deck.launch().await;
    server.advance(Duration::from_secs(600));
    deck.play("chapter 2", server.now());
    deck.launch().await;

    // The PC has chapter 1 from somewhere — a copy made before Deckhand — and no record of syncing.
    // Its content is a moment this playthrough already holds, so there is nothing to ask about.
    pc.play("chapter 1", server.now() + Duration::from_secs(3600));
    let (resolver, asked) = chooser(Choice::Local);
    let report = with_resolver(resolver, pc.launch()).await;
    assert!(asked.lock().unwrap().is_empty(), "nothing to ask: chapter 1 is behind the playthrough — {report:?}");
    assert_eq!(report.pulled.len(), 1, "{report:?}");
    assert_eq!(pc.save().as_deref(), Some("chapter 2"));
    assert!(pc.backups().is_empty(), "and nothing to keep: RomM has it");
}

#[tokio::test]
async fn a_games_states_travel_inside_its_moments() {
    let server = FakeRomm::start().await;
    let (deck, pc) = (Device::new("bank-deck", &server), Device::new("bank-pc", &server));
    let state_of = |device: &Device, slot: &str| device.root.join("ra/saves").join(format!("{GAME}{slot}"));
    fs::write(state_of(&deck, ".state"), "slot zero").unwrap();
    fs::write(state_of(&deck, ".state1"), "slot one").unwrap();
    deck.play("chapter 1", server.now());

    let sync = async |device: &Device| {
        let thread = Thread {
            rom_id: ROM_ID,
            stamp: None,
            name: format!("{GAME}.srm"),
            emulator: "snes9x".into(),
            place: Place::File(device.save_path()),
        };
        let here = super::channels::Here {
            dir: device.root.join("ra/saves"),
            stem: GAME.to_string(),
            core: "snes9x".to_string(),
        };
        let jobs = vec![super::channels::Job { thread, key: ChannelKey::RomFile(ROM_ID), states: Some(here) }];
        super::channels::sync(&RommClient::new().unwrap(), &device.conn, &device.store(), jobs).await.unwrap()
    };

    sync(&deck).await;
    let bank = server.current_bank(ROM_ID);
    let slots: Vec<(String, String)> = bank["snes9x"]
        .iter()
        .map(|(slot, bytes)| (slot.clone(), String::from_utf8_lossy(bytes).into_owned()))
        .collect();
    assert_eq!(slots, [("0".to_string(), "slot zero".into()), ("1".to_string(), "slot one".into())], "both slots in one moment");

    // The other device takes the whole moment: the save and every slot beside it.
    let report = sync(&pc).await;
    assert_eq!(report.pulled.len(), 1, "{report:?}");
    assert_eq!(fs::read_to_string(state_of(&pc, ".state")).unwrap(), "slot zero");
    assert_eq!(fs::read_to_string(state_of(&pc, ".state1")).unwrap(), "slot one");
}

/// A WiiWare game and a hack of it on one device, whose files both say they are the game — so the two
/// are one title to Dolphin, which keeps its saves in one folder.
struct Twins {
    device: Device,
}

/// The hack: a file in the game's folder on RomM, which its playthroughs are keyed by.
const HACK_FILE: i64 = 71;

impl Twins {
    fn new(name: &str, server: &FakeRomm) -> Self {
        let device = Device::new(name, server);
        // A WAD's header, which says how long its parts are, and the title id in its ticket.
        let mut wad = vec![0u8; 0x400];
        wad[3] = 0x20;
        wad[4..6].copy_from_slice(b"Is");
        wad[0x12] = 0x02;
        wad[0x40 + 0x1DC..0x40 + 0x1E4].copy_from_slice(b"\x00\x01\x00\x01WQQE");
        fs::create_dir_all(device.root.join("roms/wii")).unwrap();
        for name in [GAME, "Golden Tactics (Redux)"] {
            fs::write(device.root.join("roms/wii").join(format!("{name}.wad")), &wad).unwrap();
        }
        Self { device }
    }

    /// The game, or its hack, as a launch works it out.
    fn plan(&self, hack: bool) -> crate::emulators::Plan {
        let name = if hack { "Golden Tactics (Redux)" } else { GAME };
        crate::emulators::Plan {
            rom_id: if hack { crate::downloads::patched::id_of(HACK_FILE) } else { ROM_ID },
            inside: hack.then_some(ROM_ID),
            title: GAME.into(),
            rom: self.device.root.join("roms/wii").join(format!("{name}.wad")),
            system: "wii".into(),
            platform_id: None,
            launcher: Err("not needed to sync".into()),
            emulator: crate::emulators::Emulator::Core("dolphin".into()),
            stamp: None,
            names: Vec::new(),
        }
    }

    fn save(&self) -> PathBuf {
        self.device.root.join("ra/saves/User/Wii/title/00010001/57515145/data/progress.bin")
    }

    fn progress(&self) -> Option<String> {
        fs::read_to_string(self.save()).ok()
    }

    async fn sync(&self, plan: &crate::emulators::Plan) -> Report {
        let install = retroarch::read(&self.device.root.join("ra/retroarch.cfg")).unwrap();
        sync_rom(
            &RommClient::new().unwrap(),
            &self.device.conn,
            &install,
            &self.device.store(),
            &plan.rom,
            "wii",
            Some("dolphin"),
            plan.rom_id,
            None,
        )
        .await
        .unwrap()
    }

    /// Up to the game being on screen: its place taken, and what RomM has of it brought down.
    async fn open(&self, hack: bool) -> Report {
        let plan = self.plan(hack);
        let install = retroarch::read(&self.device.root.join("ra/retroarch.cfg")).unwrap();
        super::take_place(&self.device.store(), Ok(&install), &plan.game(), plan.rom_id).await.unwrap();
        self.sync(&plan).await
    }

    /// Play until `progress` is saved, and close.
    async fn play(&self, hack: bool, progress: &str) -> Report {
        fs::create_dir_all(self.save().parent().unwrap()).unwrap();
        fs::write(self.save(), progress).unwrap();
        self.sync(&self.plan(hack)).await
    }

    /// The Settings page's sweep, over both.
    async fn sweep(&self) -> Report {
        let install = retroarch::read(&self.device.root.join("ra/retroarch.cfg")).unwrap();
        let games = [self.plan(false), self.plan(true)];
        super::run(&RommClient::new().unwrap(), &self.device.conn, &install, &[], &self.device.store(), &games, None).await.unwrap()
    }
}

#[tokio::test]
async fn a_hack_and_its_game_keep_saves_of_their_own_where_the_emulator_tells_no_difference() {
    let server = FakeRomm::start().await;
    let deck = Twins::new("twins-deck", &server);
    deck.open(false).await;
    let report = deck.play(false, "the game, chapter 4").await;
    assert_eq!(report.pushed.len(), 1, "{report:?}");

    // The hack starts with nothing, and what it saves is a playthrough of its own.
    let report = deck.open(true).await;
    assert_eq!(deck.progress(), None, "not the game's to start from — {report:?}");
    assert!(report.pushed.is_empty() && report.failed.is_empty(), "{report:?}");
    let report = deck.play(true, "the hack, chapter 1").await;
    assert_eq!(report.pushed.len(), 1, "{report:?}");
    assert_eq!((server.channels(ROM_ID).len(), server.channels(HACK_FILE).len()), (1, 1));
    let (game, hack) = (server.current_save(ROM_ID).unwrap(), server.current_save(HACK_FILE).unwrap());
    assert_ne!(game, hack);

    // A sweep takes neither for the other: the hack's is what is here, and the game's waits.
    let report = deck.sweep().await;
    assert!(report.pushed.is_empty() && report.pulled.is_empty() && report.failed.is_empty(), "{report:?}");
    assert_eq!((server.current_save(ROM_ID).unwrap(), server.current_save(HACK_FILE).unwrap()), (game, hack));

    // Back to the game, and to the hack again: in sync as they were left, with nothing to settle.
    let report = deck.open(false).await;
    assert_eq!(deck.progress().as_deref(), Some("the game, chapter 4"));
    assert_eq!((report.in_sync, report.conflicts.len()), (1, 0), "{report:?}");
    let report = deck.open(true).await;
    assert_eq!(deck.progress().as_deref(), Some("the hack, chapter 1"));
    assert_eq!((report.in_sync, report.conflicts.len()), (1, 0), "{report:?}");
    assert_eq!((server.channels(ROM_ID).len(), server.channels(HACK_FILE).len()), (1, 1), "and no playthrough more");
    assert!(deck.device.backups().is_empty());

    // Another device takes each from its own playthrough.
    let pc = Twins::new("twins-pc", &server);
    let report = pc.open(true).await;
    assert_eq!(pc.progress().as_deref(), Some("the hack, chapter 1"), "{report:?}");
    pc.open(false).await;
    assert_eq!(pc.progress().as_deref(), Some("the game, chapter 4"));
}

#[tokio::test]
async fn a_version_never_played_here_is_not_given_the_games_save_by_a_sweep() {
    let server = FakeRomm::start().await;
    let deck = Twins::new("twins-sweep", &server);
    fs::create_dir_all(deck.save().parent().unwrap()).unwrap();
    fs::write(deck.save(), "the game, chapter 4").unwrap();
    let report = deck.sweep().await;
    assert_eq!(report.pushed.len(), 1, "{report:?}");
    assert_eq!((server.channels(ROM_ID).len(), server.channels(HACK_FILE).len()), (1, 0), "{report:?}");
}

#[tokio::test]
async fn with_the_book_of_places_unreadable_neither_a_hack_nor_its_game_is_taken_for_the_other() {
    let server = FakeRomm::start().await;
    let deck = Twins::new("twins-unreadable", &server);
    deck.open(false).await;
    deck.play(false, "the game, chapter 4").await;
    deck.open(true).await;
    deck.play(true, "the hack, chapter 1").await;
    let held = (server.current_save(ROM_ID).unwrap(), server.current_save(HACK_FILE).unwrap());

    // Played on without a sync, and then the book is cut short.
    fs::write(deck.save(), "the hack, chapter 2").unwrap();
    let book = deck.device.store().join("shared-places.json");
    let whole = fs::read(&book).unwrap();
    fs::write(&book, &whole[..whole.len() / 2]).unwrap();

    // Whose save is here can't be told, so a sweep sends it up as nobody's and brings nothing over it.
    let report = deck.sweep().await;
    assert_eq!((server.current_save(ROM_ID).unwrap(), server.current_save(HACK_FILE).unwrap()), held, "{report:?}");
    assert!(report.pushed.is_empty() && report.pulled.is_empty() && report.conflicts.is_empty(), "{report:?}");
    assert_eq!(deck.progress().as_deref(), Some("the hack, chapter 2"));
    assert_eq!(report.failed.len(), 2, "and the player is told, for each — {report:?}");

    // Nor is the place handed over, and the book is left for what can still be got out of it.
    let install = retroarch::read(&deck.device.root.join("ra/retroarch.cfg")).unwrap();
    for hack in [false, true] {
        let plan = deck.plan(hack);
        let why = super::take_place(&deck.device.store(), Ok(&install), &plan.game(), plan.rom_id).await.unwrap_err();
        assert!(why.contains("shared-places.json"), "{why}");
    }
    assert_eq!(deck.progress().as_deref(), Some("the hack, chapter 2"));
    assert_eq!(fs::read(&book).unwrap(), &whole[..whole.len() / 2]);

    // Readable again, each has its own as if nothing had been.
    fs::write(&book, &whole).unwrap();
    let report = deck.sweep().await;
    assert_eq!((report.pushed.len(), report.failed.len()), (1, 0), "the hack's, as the hack's — {report:?}");
    assert_eq!(server.current_save(ROM_ID).unwrap(), held.0);
    deck.open(false).await;
    assert_eq!(deck.progress().as_deref(), Some("the game, chapter 4"));
    deck.open(true).await;
    assert_eq!(deck.progress().as_deref(), Some("the hack, chapter 2"));
}
