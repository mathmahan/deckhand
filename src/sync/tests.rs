//! The sweep, the matching and one game's sync, against a stand-in RomM.

use super::builds::{Match, Matcher};
use super::index::{Entry, Index};
use super::one_game::one_thread;
use super::retroarch::LocalSave;
use super::sweep::rom_of;
use super::threads::{Place, Thread};
use super::*;
use crate::config::Connection;
use crate::library::Stamp;
use crate::romm::RommClient;
use crate::romm::models::ChannelKey;
use std::path::PathBuf;
use crate::testing::stub_server;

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
    let game = |stamp: Option<Stamp>| crate::emulators::Plan {
        rom_id: 1,
        inside: None,
        title: "Bramble Kingdom".into(),
        rom: PathBuf::from("Bramble Kingdom (USA).z64"),
        system: "n64".into(),
        platform_id: None,
        launcher: Err("not needed".into()),
        emulator: crate::emulators::Emulator::RetroArch,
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
    let server = crate::testing::fake_romm::FakeRomm::start().await;
    let device = Device::new("changed-state");
    device.save(&format!("{GOLDEN}.srm"), "progress");
    let roms = device.root.join("roms/snes");
    fs::create_dir_all(&roms).unwrap();
    fs::write(roms.join(format!("{GOLDEN}.sfc")), "rom").unwrap();
    // This config names no savestate_directory, so RetroArch keeps states beside the games.
    let state = roms.join(format!("{GOLDEN}.state"));
    fs::write(&state, "a state saved outside Deckhand").unwrap();

    let install = retroarch::read(&device.root.join("ra/retroarch.cfg")).unwrap();
    let plan = crate::emulators::Plan {
        rom_id: 1,
        inside: None,
        title: GOLDEN.into(),
        rom: roms.join(format!("{GOLDEN}.sfc")),
        system: "snes".into(),
        platform_id: None,
        launcher: Err("not needed to sync".into()),
        emulator: crate::emulators::Emulator::Core("snes9x".into()),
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
    let plan = crate::emulators::Plan {
        rom_id: 1,
        inside: None,
        title: GOLDEN.into(),
        rom: device.root.join("roms/snes").join(format!("{GOLDEN}.sfc")),
        system: "snes".into(),
        platform_id: None,
        launcher: Err("not needed to put a moment back".into()),
        emulator: crate::emulators::Emulator::Core("snes9x".into()),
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
