//! The app, driven by its messages: a file for each part of it, and here what they share.

use super::*;
use iced::Color;

mod collections;
mod detail;
mod downloading;
mod emulators;
mod home;
mod navigation;
mod page_place;
mod pairing;
mod picks;
mod playthroughs;
mod render;
mod saves;
mod search;
mod settings;
mod steam;
mod updates;
mod versions;
mod window;

/// Building the view is what exercises the layout: every gradient, every ratio division, every
/// truncation and every `Length` runs here. A panic in any of them is a black window at
/// runtime, and this is the cheapest place to catch it.
#[test]
fn every_screen_builds_its_view() {
    // Home, on a fixture library — the spotlight, the shelves, and the art-less card path.
    let (app, _) = App::new(Some(60));
    assert!(matches!(app.screen, Screen::Browsing(Route::Home)));
    assert!(app.focus.spotlit(&app.shelves).is_some(), "fixtures give Home a game to open on");
    let _ = app.view();

    // Login: no connection, no library.
    let (mut app, _) = App::new(Some(0));
    app.screen = Screen::Login(LoginState::new("https://".into()));
    let _ = app.view();

    // The gap between the two, which a slow server makes the longest-lived of the three.
    app.screen = Screen::Loading { status: "Reading 12 systems…".into() };
    let _ = app.view();

    // Downloads, empty and then with a row of each kind — the bar, the reason line and the
    // two section headers all draw off state nothing else on the page produces.
    let (mut app, _) = App::new(Some(12));
    let _ = app.update(Message::TabSelected(Tab::Downloads));
    assert!(matches!(app.screen, Screen::Browsing(Route::Downloads)));
    let _ = app.view();

    let game = app.library.all_games()[0].clone();
    app.downloads.enqueue(QueueItem {
        host: String::new(),
        rom_id: game.rom_id,
        system_id: game.system_id.clone(),
        title: game.title.clone(),
        ..Default::default()
    });
    app.downloads.start_next();
    app.downloads.progress(game.rom_id, 0.37);
    app.downloads.finish(-1, Err("the download stopped early".into()));
    app.downloads.finish(-2, Ok(installed(-2, "On disk", 4 << 20)));
    let _ = app.view();
}

/// A record of a game on disk, for a test that needs one without a server to fetch it from.
/// `files` is empty, so nothing on disk is claimed and nothing has to be cleaned up.
fn installed(rom_id: i64, title: &str, bytes: u64) -> crate::downloads::Installed {
    crate::downloads::Installed {
        // Stamped by `Downloads::finish`, which is the only thing that knows the server.
        host: String::new(),
        rom_id,
        title: title.into(),
        system_id: "snes".into(),
        platform_id: None,
        dir: std::env::temp_dir(),
        files: Vec::new(),
        bytes,
        ..Default::default()
    }
}

/// A paired fixture app. The host is unreachable on purpose: every assertion below is about the
/// state a press moves through, and the task that would do the fetching is dropped unexecuted.
fn paired_fixtures(count: usize) -> App {
    let (mut app, _) = App::new(Some(count));
    app.settings.connection = Some(Connection {
        host: "http://127.0.0.1:1".into(),
        token: "rmm_test".into(),
        insecure: false,
        token_id: None,
        token_name: None,
        device_id: None,
    });
    app
}

/// A fixture app with collections of two kinds: one of the player's, two genres.
fn with_collections(count: usize) -> (App, Vec<i64>) {
    use crate::romm::models::{Collection, VirtualCollection};
    let mut app = paired_fixtures(count);
    let ids: Vec<i64> = app.library.all_games().iter().map(|g| g.rom_id).collect();
    let genre = |id: &str, name: &str, rom_ids: Vec<i64>| VirtualCollection {
        id: id.into(),
        name: Some(name.into()),
        kind: "genre".into(),
        rom_ids,
    };
    app.collections_page.sources = Some(Ok((
        Vec::new(),
        vec![genre("g-1", "Action", ids[..6].to_vec()), genre("g-2", "Puzzle", vec![ids[6], ids[7]])],
    )));
    app.collections = vec![Collection {
        id: 5,
        name: Some("Couch co-op".into()),
        rom_count: 3,
        rom_ids: vec![ids[8], ids[9], ids[10]],
        is_favorite: false,
        is_virtual: false,
        is_smart: false,
    }];
    app.rebuild_collections();
    (app, ids)
}

/// A game's channels, and one channel's history, as the page is given them.
fn a_games_channels(rom_id: i64, channel_id: &str, moments: &[i64]) -> (crate::sync::game_saves::GameChannels, crate::sync::game_saves::History) {
    use crate::romm::models::{Channel, Snapshot};
    let moment = |id: i64| -> Snapshot {
        serde_json::from_value(serde_json::json!({
            "id": id, "kind": "channel", "channel_id": channel_id, "rom_id": rom_id,
            "created_at": format!("2026-09-{:02}T12:00:00Z", id), "device": { "id": "pc", "name": "Living room PC" },
            "save": { "id": id, "content_hash": "a".repeat(32), "file_size_bytes": 2048 },
        }))
        .unwrap()
    };
    // Newest first, as RomM lists a history.
    let snapshots: Vec<Snapshot> = moments.iter().rev().map(|id| moment(*id)).collect();
    let mut channel: Channel = serde_json::from_value(serde_json::json!({
        "id": channel_id, "label": "default", "is_own": true, "updated_at": "2026-09-30T12:00:00Z",
        "snapshot_count": moments.len() as i64, "current_snapshot_id": moments.last(),
    }))
    .unwrap();
    channel.current = snapshots.first().cloned();
    (
        crate::sync::game_saves::GameChannels {
            on_this_device: Some(channel.id.clone()),
            channels: vec![channel],
            device_id: Some("deck".into()),
            ..Default::default()
        },
        crate::sync::game_saves::History { snapshots, more: false },
    )
}

/// A second playthrough of the same game, with a moment of its own — or none, for one nothing has
/// been pushed into yet.
fn another_playthrough(id: &str, label: &str, rom_id: i64, current: Option<i64>) -> crate::romm::models::Channel {
    let mut channel: crate::romm::models::Channel = serde_json::from_value(serde_json::json!({
        "id": id, "label": label, "is_own": true, "updated_at": "2026-09-20T12:00:00Z",
        "snapshot_count": i64::from(current.is_some()), "current_snapshot_id": current,
    }))
    .unwrap();
    channel.current = current.map(|snapshot| {
        serde_json::from_value(serde_json::json!({
            "id": snapshot, "kind": "channel", "channel_id": id, "rom_id": rom_id,
            "created_at": "2026-09-20T12:00:00Z", "device": { "id": "pc", "name": "Living room PC" },
            "save": { "id": snapshot, "content_hash": "b".repeat(32), "file_size_bytes": 4096 },
        }))
        .unwrap()
    });
    channel
}

/// The game whose page is open.
fn page_open(app: &App) -> Option<i64> {
    match &app.screen {
        Screen::Browsing(Route::Detail { rom_id, .. }) => Some(*rom_id),
        _ => None,
    }
}

/// RomM's answer, as `ForYouLoaded` brings it: each a rom, and the game that had it picked.
fn picks(of: &[(i64, Option<(i64, &str)>)]) -> Vec<Suggestion> {
    of.iter()
        .map(|(rom, seed)| Suggestion {
            rom: crate::romm::models::SuggestedRom { id: *rom },
            seed_rom_id: seed.map(|(id, _)| id),
            seed_rom_name: seed.map(|(_, name)| name.to_string()),
        })
        .collect()
}

fn settings_row(row: SettingRow) -> usize {
    SettingRow::ALL.iter().position(|r| *r == row).expect("a row on the page")
}

/// A finished sync of three games' saves: one sent up with a state brought down, one failed, one
/// in sync — and a save no game is named for.
fn with_a_sync(app: &mut App) -> Vec<i64> {
    use crate::sync::{Event, Happened, Report};
    let ids: Vec<i64> = app.library.all_games()[..3].iter().map(|g| g.rom_id).collect();
    let event = |rom_id: Option<i64>, name: &str, state: bool, happened: Happened| Event { rom_id, name: name.into(), state, happened };
    let events = vec![
        event(Some(ids[0]), "a.srm", false, Happened::Up),
        event(Some(ids[0]), "a.slot2.retroarch.deckhand.state", true, Happened::Down),
        event(Some(ids[1]), "b.srm", false, Happened::InSync),
        event(Some(ids[2]), "c.srm", false, Happened::Failed("RomM refused it (HTTP 404)".into())),
        event(None, "Loose Thing.srm", false, Happened::LeftAlone(crate::sync::NO_GAME.into())),
    ];
    app.sync.status = SaveSync::Done(Box::new(Report { events, in_sync: 1, pushed: vec!["a.srm".into()], ..Default::default() }));
    app.sync.finished_at = Some(std::time::Instant::now());
    ids
}

fn release(version: &str) -> crate::release::Release {
    crate::release::Release {
        version: version.into(),
        headline: Some("New in this one".into()),
        appimage: Some(crate::release::Asset {
            name: "Deckhand.AppImage".into(),
            url: "https://repo.example/x".into(),
            size: 1,
            sha256: None,
        }),
        preview: false,
    }
}

/// RomM's id for the hack's file, which its playthroughs are keyed by.
const HACK_FILE: i64 = 71;

/// This device's id for the hack, as a version of the game.
const HACK: i64 = -HACK_FILE;

/// A game RomM keeps in a folder with a hack of it, its page open once `here` is on this device —
/// the game, the hack, both or neither.
fn with_a_hack(here: &[i64]) -> (App, Game) {
    use crate::romm::models::{RomDetail, RomFile};
    let mut app = paired_fixtures(12);
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    games[2].foldered = true;
    games[2].multi_file = false;
    games[2].sibling_ids = Vec::new();
    games[2].file_stems = vec![(games[2].rom_id, "Golden Tactics (USA)".into())];
    let game = games[2].clone();
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    for id in here {
        let id = if *id == HACK { HACK } else { game.rom_id };
        let mut record = installed(id, &game.title, 1 << 20);
        if id == HACK {
            (record.inside, record.build) = (Some(game.rom_id), Some("Hack · Redux".into()));
        }
        app.downloads.finish(id, Ok(record));
    }
    let _ = app.update(Message::OpenDetail(game.rom_id));
    let file = |id: i64, folder: &str, name: &str, size: i64| RomFile {
        id,
        file_name: name.into(),
        file_size_bytes: size,
        file_path: format!("roms/snes/Golden Tactics (USA){folder}"),
        category: Some(if folder.is_empty() { "game" } else { &folder[1..] }.into()),
        ..Default::default()
    };
    let detail = RomDetail {
        id: game.rom_id,
        fs_name: Some("Golden Tactics (USA)".into()),
        fs_path: Some("roms/snes".into()),
        files: vec![
            file(70, "", "Golden Tactics (USA).sfc", 2 << 20),
            file(HACK_FILE, "/hack", "Golden Tactics (USA) (Redux).sfc", 3 << 20),
            file(72, "/translation", "Golden Tactics (USA) [T+Fre].sfc", 2 << 20),
        ],
        ..Default::default()
    };
    let _ = app.update(Message::FilesLoaded(game.rom_id, Ok(Box::new(detail))));
    (app, game)
}

/// What RomM said of the folder, as Download is answered it.
fn its_folder(app: &App, game: &Game) -> Vec<crate::romm::models::RomDetail> {
    vec![(**app.detail.rom_files.get(&game.rom_id).expect("RomM's answer")).clone()]
}

/// The game's two playthroughs and one of its hack's — the device on the first of each.
fn a_games_and_its_hacks_playthroughs(app: &mut App, game: &Game) {
    let (mut channels, _) = a_games_channels(game.rom_id, "01a26600-0000-7000-8000-00000000000f", &[1, 2]);
    channels.channels.push(another_playthrough("01a26600-0000-7000-8000-000000000010", "Second run", game.rom_id, Some(9)));
    for (id, label, snapshot) in
        [("01a26600-0000-7000-8000-000000000020", "default", 11), ("01a26600-0000-7000-8000-000000000021", "Hard run", 12)]
    {
        let mut channel = another_playthrough(id, label, game.rom_id, Some(snapshot));
        channel.rom_file_id = Some(HACK_FILE);
        channels.channels.push(channel);
    }
    channels.versions = vec![crate::sync::game_saves::VersionSaves {
        id: HACK,
        label: "Hack · Redux".into(),
        on_this_device: Some("01a26600-0000-7000-8000-000000000020".into()),
    }];
    let _ = app.update(Message::SavesLoaded(game.rom_id, Ok(Arc::new(channels))));
}

/// A paired app on the page of a game with three builds — `USA`, `Europe` and `Japan · Rev 1` — whose
/// tile is of the first, opened from its system's grid.
fn on_a_game_of_three_versions() -> (App, Game) {
    let mut app = paired_fixtures(40);
    let mut games = app.library.all_games().to_vec();
    let game = {
        let game = &mut games[3];
        game.build = Some("USA".into());
        game.sibling_ids = vec![9_001, 9_002];
        game.last_played = Some("2026-05-01T10:00:00".into());
        game.file_stems = vec![
            (game.rom_id, "Lantern Legend (USA)".into()),
            (9_001, "Lantern Legend (Europe)".into()),
            (9_002, "Zauberlaterne (Japan) (Rev 1)".into()),
        ];
        game.clone()
    };
    let counts = app.library.systems.iter().map(|s| (s.id.clone(), 10)).collect();
    app.system_counts = counts;
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.rebuild_shelves();
    let _ = app.update(Message::OpenSystem(game.system_id.clone()));
    let _ = app.update(Message::OpenDetail(game.rom_id));
    app.banner = None;
    (app, game)
}
