//! A game's versions: its hacks, and choosing the main one.

use super::*;

#[test]
fn a_hack_in_the_games_folder_is_offered_as_a_version_and_queued_as_one() {
    let (mut app, game) = with_a_hack(&[]);
    let details = its_folder(&app, &game);
    let _ = app.offer_choices(game.rom_id, details);
    let picker = &app.pick.as_ref().expect("which one to fetch").picker;
    let labels: Vec<&str> = picker.rows.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(labels, ["USA", "Hack · Redux", "Translation · T+Fre"]);
    let _ = app.view();

    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Activate);
    let queued: Vec<QueueItem> = app.downloads.in_progress().map(|(item, _)| item.clone()).collect();
    assert_eq!(queued.len(), 1);
    assert_eq!((queued[0].rom_id, queued[0].rom()), (HACK, game.rom_id), "RomM is asked for the game it is in");
    assert_eq!((queued[0].build.as_deref(), queued[0].label.as_deref()), (Some("Hack · Redux"), None));
    assert_eq!((queued[0].files.clone(), queued[0].bytes), (Some(vec![HACK_FILE]), Some(3 << 20)));
    assert_eq!(app.game_state(game.rom_id), crate::downloads::SyncState::Downloading(0.0), "and the one cover says so");
}

#[test]
fn a_game_here_offers_its_other_versions_and_no_hack_among_its_extras() {
    use crate::ui::detail::Action;
    let (app, _) = with_a_hack(&[]);
    assert!(!app.detail_actions().contains(&Action::Versions), "Download asks, while nothing of it is here");
    let (mut app, game) = with_a_hack(&[1]);
    assert!(app.detail_actions().contains(&Action::Versions));
    assert!(!app.detail_actions().contains(&Action::Extras), "a hack is played, not kept beside the game");
    assert!(app.update(Message::DetailAction(Action::Versions)).units() > 0, "RomM is asked what there is");
    let details = its_folder(&app, &game);
    let _ = app.offer_choices(game.rom_id, details);
    let marks: Vec<bool> = app.pick.as_ref().unwrap().picker.rows.iter().map(|r| r.mark.is_some()).collect();
    assert_eq!(marks, [true, false, false], "the one that is here is marked");
}

#[test]
fn play_asks_which_when_a_game_and_its_hack_are_here_and_starts_the_one_picked() {
    use crate::ui::detail::Action;
    let (mut app, _) = with_a_hack(&[1, HACK]);
    let _ = app.update(Message::DetailAction(Action::Download));
    let picker = &app.pick.as_ref().expect("which one").picker;
    let at = picker.rows.iter().position(|r| r.label.contains("Hack · Redux")).expect("the hack among them");
    let _ = app.update(Message::Picked(at));
    assert_eq!(app.playback.rom_id, Some(HACK));
    let _ = app.view();

    // With the hack alone here there is nothing to ask.
    let (mut app, game) = with_a_hack(&[HACK]);
    assert!(app.game_state(game.rom_id).is_here(), "the one cover says the game is here");
    let _ = app.update(Message::DetailAction(Action::Download));
    assert!(app.pick.is_none());
    assert_eq!(app.playback.rom_id, Some(HACK));
}

#[test]
fn a_played_hack_puts_its_game_at_the_head_of_home() {
    let (mut app, game) = with_a_hack(&[1, HACK]);
    app.playback.rom_id = Some(HACK);
    let session = crate::launch::Session {
        exit: crate::launch::Exit { success: true, code: Some(0), last_line: None },
        played_at: Some("2999-01-01T00:00:00Z".into()),
        notes: Vec::new(),
        report: None,
    };
    let _ = app.update(Message::LaunchEvent(crate::launch::Event::Ended(HACK, Ok(session))));
    assert_eq!(app.shelves.first().and_then(|s| s.games.first()).map(|g| g.rom_id), Some(game.rom_id));
    assert_eq!(app.downloads.installed(HACK).unwrap().played_at.as_deref(), Some("2999-01-01T00:00:00Z"));
    assert_eq!(app.downloads.installed(game.rom_id).unwrap().played_at, None, "the game itself was not");
}

#[test]
fn a_new_playthrough_says_which_it_is_of_when_both_are_here() {
    use crate::ui::detail::Action;
    let (mut app, game) = with_a_hack(&[1, HACK]);
    a_games_and_its_hacks_playthroughs(&mut app, &game);
    let _ = app.update(Message::DetailAction(Action::NewPlaythrough));
    let picker = &app.pick.as_ref().expect("of which one").picker;
    let at = picker.rows.iter().position(|r| r.label.contains("Hack · Redux")).expect("the hack among them");
    let _ = app.update(Message::Picked(at));
    assert!(app.entry.as_ref().expect("asks what to call it").entry.note.contains("Hack · Redux"));

    // A name only the game has is free for the hack; one of its own is not.
    app.entry.as_mut().unwrap().entry.text = "hard run".into();
    let _ = app.finish_entry();
    assert!(app.entry.as_ref().expect("still open").entry.error.as_deref().is_some_and(|e| e.contains("already has")));
    app.entry.as_mut().unwrap().entry.text = "Second run".into();
    let _ = app.finish_entry();
    assert!(app.entry.is_none());
    assert!(matches!(&app.pick.as_ref().expect("asks how it starts").then, Then::StartPlaythrough { build: HACK, .. }));

    // One of them here is the one meant.
    let (mut app, _) = with_a_hack(&[HACK]);
    let _ = app.update(Message::DetailAction(Action::NewPlaythrough));
    assert!(app.pick.is_none() && app.entry.is_some());
}

#[test]
fn a_hacks_save_goes_back_to_the_hack_and_never_to_the_game() {
    let (mut app, game) = with_a_hack(&[1, HACK]);
    a_games_and_its_hacks_playthroughs(&mut app, &game);
    let _ = app.update(Message::DetailAction(crate::ui::detail::Action::Saves));
    let _ = app.view();
    // Down to the hack's own second playthrough: the game's two, then the hack's two.
    for _ in 0..3 {
        let _ = app.update(Message::Nav(Direction::Down));
    }
    let _ = app.update(Message::PinSnapshot(game.rom_id));
    let pick = app.pick.as_ref().expect("asks first");
    assert_eq!(pick.picker.title, "Play on in \"Hard run\"?");
    assert!(matches!(&pick.then, Then::Restore { build: HACK, tile, .. } if *tile == game.rom_id));
    let _ = app.update(Message::Picked(1));

    // The one it is on is the hack's, whichever of the game's this device is on.
    let _ = app.update(Message::Nav(Direction::Up));
    let _ = app.update(Message::PinSnapshot(game.rom_id));
    assert!(app.banner.as_deref().unwrap().contains("is on already"), "{:?}", app.banner);

    // With only the game here there is nowhere to put it — least of all the game's place.
    let (mut app, game) = with_a_hack(&[1]);
    a_games_and_its_hacks_playthroughs(&mut app, &game);
    let _ = app.update(Message::DetailAction(crate::ui::detail::Action::Saves));
    for _ in 0..3 {
        let _ = app.update(Message::Nav(Direction::Down));
    }
    let _ = app.update(Message::PinSnapshot(game.rom_id));
    assert!(app.pick.is_none());
    let banner = app.banner.clone().unwrap();
    assert!(banner.contains("Hack · Redux") && banner.contains("isn't on this device"), "{banner}");
}

#[test]
fn a_sync_of_a_hack_is_told_under_its_game() {
    use crate::sync::{Event, Happened, Report};
    let (app, game) = with_a_hack(&[HACK]);
    let event = |rom_id| Event { rom_id: Some(rom_id), name: "a.srm".into(), state: false, happened: Happened::LeftAlone("as it was".into()) };
    let mut report = Report { events: vec![event(HACK), event(game.rom_id)], ..Default::default() };
    app.name_games(&mut report);
    assert_eq!(report.events.iter().map(|e| e.rom_id).collect::<Vec<_>>(), [Some(game.rom_id); 2]);
}

/// RomM's answer for the build `id`, as its tile: `siblings` are the others it names.
fn rom_answer(id: i64, name: &str, stem: &str, siblings: &[(i64, &str)]) -> Box<crate::romm::models::Rom> {
    let siblings: Vec<_> = siblings.iter().map(|(id, stem)| serde_json::json!({ "id": id, "fs_name_no_ext": stem })).collect();
    Box::new(
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "fs_name_no_ext": stem, "regions": ["Japan"], "revision": "1", "sibling_roms": siblings,
        }))
        .unwrap(),
    )
}

#[test]
fn main_version_is_offered_on_a_game_with_several_and_marks_the_one_it_is() {
    use crate::ui::detail::Action;
    let (mut app, game) = on_a_game_of_three_versions();
    assert!(app.detail_actions().contains(&Action::MainVersion));
    app.downloads.adopt(vec![installed(9_001, &game.title, 1 << 20)]);

    let _ = app.update(Message::DetailAction(Action::MainVersion));
    let pick = &app.pick.as_ref().expect("the picker").picker;
    let rows: Vec<(&str, Option<&str>, &str)> = pick.rows.iter().map(|r| (r.label.as_str(), r.mark.as_deref(), r.aside.as_str())).collect();
    assert_eq!(rows, [("USA", Some("main version"), ""), ("Europe", None, "On this device"), ("Japan · Rev 1", None, "")]);
    let _ = app.view();

    // A game with one build has nothing to choose.
    app.pick = None;
    let one = app.library.all_games().iter().find(|g| g.sibling_ids.is_empty()).unwrap().rom_id;
    let _ = app.update(Message::OpenDetail(one));
    assert!(!app.detail_actions().contains(&Action::MainVersion));
}

#[test]
fn a_main_version_chosen_is_the_games_tile_everywhere_with_its_builds_and_its_history() {
    let (mut app, game) = on_a_game_of_three_versions();
    app.favourites.insert(game.rom_id);
    app.downloads.adopt(vec![installed(game.rom_id, &game.title, 1 << 20)]);
    let shown = app.library.all_games().len();
    let version = crate::downloads::choice::versions(&game).remove(2);
    assert_eq!(version.rom_id, 9_002);

    // RomM names only the American build beside it: the European one is not lost for that.
    let rom = rom_answer(9_002, "Zauberlaterne", "Zauberlaterne (Japan) (Rev 1)", &[(game.rom_id, "Lantern Legend (USA)")]);
    let _ = app.update(Message::MainVersionSet { version, result: Ok(Some(rom)) });

    assert_eq!(app.library.all_games().len(), shown, "one tile for another");
    assert!(app.library.game(game.rom_id).is_none(), "the old build has no tile of its own");
    let now = app.library.game(9_002).expect("the new tile").clone();
    assert_eq!((now.title.as_str(), now.system_id.as_str()), ("Zauberlaterne", game.system_id.as_str()));
    let mut builds: Vec<i64> = now.builds().collect();
    builds.sort_unstable();
    let mut before: Vec<i64> = game.builds().collect();
    before.sort_unstable();
    assert_eq!(builds, before);
    assert_eq!(now.file_stems.len(), 3, "each still found by its save's name");
    assert_eq!(now.last_played, game.last_played, "played as any build of it");

    // The page is still the game's, its grid's cursor on it, and what is here still plays.
    assert!(matches!(&app.screen, Screen::Browsing(Route::Detail { rom_id: 9_002, .. })), "{}", app.screen_name());
    assert_eq!(app.game_state(9_002), crate::downloads::SyncState::Installed);
    assert!(app.shelves.iter().any(|s| s.id == "installed" && s.games.iter().any(|g| g.rom_id == 9_002)));
    assert!(app.banner.as_deref().unwrap().starts_with("Japan · Rev 1 is the main version"), "{:?}", app.banner);
    let view = app.scope_view(&Scope::System(game.system_id.clone())).0;
    let at = view.position_of(9_002);
    assert_eq!(at, Some(app.browse.focus.index()));

    // Its system is read again, whatever its count says — by this start or the next.
    assert!(!app.system_counts.contains_key(&game.system_id));
    let _ = app.view();
}

#[test]
fn a_main_version_chosen_has_the_games_like_it_asked_for_again() {
    // How much is set going, when the games like the new tile are known already or not.
    let asked = |known: bool| {
        let (mut app, game) = on_a_game_of_three_versions();
        if known {
            app.discovery.similar.insert(9_001, Vec::new());
        }
        let version = crate::downloads::choice::versions(&game).remove(1);
        let rom = rom_answer(9_001, "Lantern Legend", "Lantern Legend (Europe)", &[(game.rom_id, "Lantern Legend (USA)")]);
        app.update(Message::MainVersionSet { version, result: Ok(Some(rom)) }).units()
    };
    assert_eq!(asked(false), asked(true) + 1, "they are kept by the tile, so the page would lose its row of them");
}

#[test]
fn a_library_read_from_before_a_main_version_was_chosen_does_not_bring_the_old_one_back() {
    let (mut app, game) = on_a_game_of_three_versions();
    let loaded = |app: &App, version_edits: u64, library: &Library| {
        Message::LibraryProgress(Progress::Loaded(Arc::new(Loaded {
            library: library.clone(),
            collections: Vec::new(),
            counts: app.library.systems.iter().map(|s| (s.id.clone(), 10)).collect(),
            read_at: None,
            version_edits,
        })))
    };
    let (before, began) = (Library::clone(&app.library), app.version_edits);
    let version = crate::downloads::choice::versions(&game).remove(1);
    let rom = rom_answer(9_001, "Lantern Legend", "Lantern Legend (Europe)", &[(game.rom_id, "Lantern Legend (USA)"), (9_002, "Zauberlaterne (Japan) (Rev 1)")]);
    let _ = app.update(Message::MainVersionSet { version, result: Ok(Some(rom)) });

    let _ = app.update(loaded(&app, began, &before));
    assert!(app.library.game(9_001).is_some(), "the sync that was already running is not taken");
    assert!(!app.system_counts.contains_key(&game.system_id), "nor its counts");

    // One begun after it is — here one where the choice was made anew in RomM's web app since.
    let _ = app.update(loaded(&app, app.version_edits, &before));
    assert!(app.library.game(game.rom_id).is_some());
    assert!(matches!(&app.screen, Screen::Browsing(Route::Detail { rom_id, .. }) if *rom_id == game.rom_id), "and the page goes with it");
}

#[test]
fn a_main_version_romm_refuses_leaves_the_game_as_it_was() {
    let (mut app, game) = on_a_game_of_three_versions();
    let versions = crate::downloads::choice::versions(&game);
    let _ = app.update(Message::MainVersionSet { version: versions[1].clone(), result: Err("Could not reach the server (timed out).".into()) });
    assert!(app.library.game(game.rom_id).is_some());
    assert!(app.banner.as_deref().unwrap().contains("keeps its main version"), "{:?}", app.banner);
    assert!(app.system_counts.contains_key(&game.system_id));

    // Taken, but the rom could not be read after: said, and left to the library's own read.
    let _ = app.update(Message::MainVersionSet { version: versions[1].clone(), result: Ok(None) });
    assert!(app.library.game(game.rom_id).is_some());
    assert!(!app.system_counts.contains_key(&game.system_id));
    let _ = app.view();
}

#[test]
fn a_hack_of_the_build_that_was_the_main_version_stays_with_the_game() {
    use crate::ui::detail::Action;
    let (mut app, game) = on_a_game_of_three_versions();
    let mut hack = installed(HACK, &game.title, 1 << 20);
    (hack.inside, hack.build) = (Some(game.rom_id), Some("Hack · Redux".into()));
    app.downloads.finish(HACK, Ok(hack));
    let actions = app.detail_actions();
    assert!(actions.contains(&Action::Versions) && actions.contains(&Action::MainVersion), "{actions:?}");
    // Main version is about RomM's builds, which a hack in a game's folder is not.
    let _ = app.update(Message::DetailAction(Action::MainVersion));
    assert_eq!(app.pick.take().expect("the picker").picker.rows.len(), 3);

    let version = crate::downloads::choice::versions(&game).remove(1);
    let rom = rom_answer(9_001, "Lantern Legend", "Lantern Legend (Europe)", &[(game.rom_id, "Lantern Legend (USA)")]);
    let _ = app.update(Message::MainVersionSet { version, result: Ok(Some(rom)) });
    assert_eq!(app.game_of(HACK).map(|g| g.rom_id), Some(9_001), "the hack is of the game under its new tile");
    assert_eq!(app.game_state(9_001), crate::downloads::SyncState::Installed);
    let _ = app.update(Message::DetailAction(Action::Download));
    assert_eq!(app.playback.rom_id, Some(HACK), "and Play starts it");
}
