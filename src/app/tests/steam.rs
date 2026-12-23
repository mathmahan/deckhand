//! Games in Steam.

use super::*;

#[test]
fn a_game_a_rebuilt_romm_keeps_under_a_new_id_takes_its_steam_shortcut_along_and_the_window_says_what_happened() {
    use crate::library::Stamp;
    let mut app = paired_fixtures(4);
    let stamp = |stem: &str| Some(Stamp { stem: stem.into(), born: Some("2026-08-01T22:26:48+00:00".into()) });
    for (rom_id, title, stem) in [(1, "Sunken Harbour", "Sunken Harbour (USA)"), (2, "Bramble Kingdom", "Bramble Kingdom (USA)")] {
        app.downloads.enqueue(QueueItem { rom_id, title: title.into(), system_id: "snes".into(), ..Default::default() });
        app.downloads.start_next();
        app.downloads.finish(rom_id, Ok(crate::downloads::Installed { stamp: stamp(stem), ..installed(rom_id, title, 1024) }));
    }
    let host = app.host().to_string();
    app.steam_bindings.bind(&host, 1, 0x8000_0001);

    // Rebuilt: Zephyr was scanned into Sunken Harbour's place, Sunken Harbour is 900 now, and
    // Bramble Kingdom is not in RomM at all.
    let game = |rom_id: i64, title: &str, stem: &str| Game {
        rom_id,
        title: title.into(),
        system_id: "snes".into(),
        file_stems: vec![(rom_id, stem.into())],
        created_at: Some("2026-10-12T19:00:00+00:00".into()),
        ..Default::default()
    };
    let games = vec![game(1, "Zephyr", "Zephyr (Japan)"), game(2, "Skyward Drift", "Skyward Drift (USA)"), game(900, "Sunken Harbour", "Sunken Harbour (USA)")];
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.match_downloads();

    assert!(app.downloads.installed(900).is_some() && app.downloads.installed(1).is_none() && app.downloads.installed(2).is_none());
    assert_eq!(app.steam_bindings.get(&host, 900), Some(0x8000_0001), "its shortcut goes with it");
    assert_eq!(app.steam_bindings.get(&host, 1), None, "and is not Zephyr's");
    let banner = app.banner.clone().unwrap_or_default();
    assert!(banner.contains("under a new id") && banner.contains("\"Bramble Kingdom\""), "{banner}");
}

#[test]
fn a_game_goes_into_steam_only_from_this_device_and_says_so_once_it_is_in() {
    use crate::ui::detail::Action;
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[3].clone();
    let _ = app.update(Message::OpenDetail(game.rom_id));
    let _ = app.update(Message::DetailAction(Action::Steam));
    assert!(app.banner.as_deref().unwrap().contains("nothing for Steam to start"), "{:?}", app.banner);

    app.downloads.enqueue(QueueItem { rom_id: game.rom_id, title: game.title.clone(), system_id: game.system_id.clone(), ..Default::default() });
    app.downloads.start_next();
    app.downloads.finish(game.rom_id, Ok(installed(game.rom_id, &game.title, 1024)));
    let _ = app.update(Message::DetailAction(Action::Steam));
    assert!(app.banner.as_deref().unwrap().contains("No Steam found"), "{:?}", app.banner);

    // Added — as a worker answers once Steam's file is written.
    let _ = app.update(Message::SteamChanged { add: true, games: vec![(game.rom_id, 0x8000_0007)], restarted: true, result: Ok(crate::steam::Gaps::default()) });
    assert!(app.banner.as_deref().unwrap().contains("Steam is starting again"), "{:?}", app.banner);
    assert_eq!(app.steam_bindings.get(app.host(), game.rom_id), Some(0x8000_0007));
    assert_eq!(app.steam_bindings.get(app.host(), game.rom_id), Some(0x8000_0007), "kept, to take it out again");
    let _ = app.view();
    let _ = app.update(Message::SteamChanged { add: false, games: vec![(game.rom_id, 0x8000_0007)], restarted: false, result: Ok(crate::steam::Gaps::default()) });
    assert_eq!(app.steam_bindings.get(app.host(), game.rom_id), None);
}
