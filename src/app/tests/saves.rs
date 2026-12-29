//! Syncing saves, and the page that says what a sync did.

use super::*;

#[test]
fn the_save_folders_are_not_looked_over_while_a_game_from_here_runs_or_a_sync_does() {
    let mut app = paired_fixtures(12);
    app.playback.rom_id = Some(app.library.all_games()[0].rom_id);
    assert_eq!(app.update(Message::WatchTick).units(), 0, "the launch syncs when it ends");
    app.playback.rom_id = None;
    app.sync.status = SaveSync::Running;
    assert_eq!(app.update(Message::WatchTick).units(), 0, "one sync at a time");
    app.sync.status = SaveSync::Idle;
    assert!(app.update(Message::WatchTick).units() > 0, "looked over off the UI thread");
    assert_eq!(app.update(Message::WatchTick).units(), 0, "and not twice at once");
    let _ = app.update(Message::WatchScanned(None, crate::sync::watch::Snapshot::default()));
    assert!(!app.watch.looking);
    // A setting written by default stays out of the file, and off is kept.
    let off = Settings { watch_saves: false, ..Settings::default() };
    assert!(serde_json::to_string(&Settings::default()).unwrap().find("watch_saves").is_none());
    let read: Settings = serde_json::from_str(&serde_json::to_string(&off).unwrap()).unwrap();
    assert!(!read.watch_saves);
    let fresh: Settings = serde_json::from_str("{}").unwrap();
    assert!(fresh.watch_saves, "on unless turned off");
}

#[test]
fn a_conflict_takes_the_keys_until_it_is_answered_and_the_answer_reaches_the_sync() {
    use crate::sync::{Choice, Conflict};
    let mut app = paired_fixtures(12);
    let rom_id = app.library.all_games()[0].rom_id;
    app.playback.rom_id = Some(rom_id);
    let (reply, mut answer) = futures::channel::oneshot::channel();
    let conflict = Conflict { name: "Game.srm".into(), local_time: None, remote_time: None, local_bytes: 8192, newer: Choice::Remote };
    let _ = app.update(Message::LaunchEvent(crate::launch::Event::Conflict(rom_id, conflict, crate::launch::Reply::new(reply))));
    let _ = app.view();
    assert_eq!(app.conflict.as_ref().map(|c| c.keep), Some(Choice::Remote), "the cursor starts on the newer");

    // Played-game pad input normally goes nowhere; the chooser is the exception.
    let _ = app.update(Message::Pad(crate::input::gamepad::Pad::Nav(Direction::Left)));
    assert_eq!(app.conflict.as_ref().map(|c| c.keep), Some(Choice::Local));
    let screen = matches!(app.screen, Screen::Browsing(Route::Home));
    let _ = app.update(Message::Nav(Direction::Down));
    assert!(app.conflict.is_some() && screen == matches!(app.screen, Screen::Browsing(Route::Home)), "other keys do nothing to it");

    let _ = app.update(Message::Pad(crate::input::gamepad::Pad::Confirm));
    assert!(app.conflict.is_none());
    assert_eq!(answer.try_recv().unwrap(), Some(Choice::Local));
    assert!(app.banner.as_deref().unwrap().contains("keeping this device's Game.srm"), "{:?}", app.banner);
}

#[test]
fn x_syncs_the_saves_from_the_saves_section_and_nowhere_else() {
    use crate::input::gamepad::Pad;
    use crate::ui::settings::Section;
    let (mut app, _) = App::new(Some(60));
    app.settings.connection = None;
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::Pad(Pad::Erase));
    assert!(matches!(app.sync.status, SaveSync::Idle), "not from the server's section");
    let _ = app.update(Message::SettingsSection(Section::Saves));
    let _ = app.update(Message::Pad(Pad::Erase));
    assert!(matches!(&app.sync.status, SaveSync::Failed(why) if why.contains("not paired")), "X is the card's Sync now");
    let _ = app.view();
}

#[test]
fn the_cloud_opens_what_the_last_sync_did_and_back_returns() {
    use crate::input::gamepad::Pad;
    use crate::ui::save_sync::Filter;
    let (mut app, _) = App::new(Some(60));
    app.banner = None;
    app.settings.connection = None;
    let ids = with_a_sync(&mut app);
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::TabSelected(Tab::Sync));
    assert!(matches!(&app.screen, Screen::Browsing(Route::Sync { from }) if **from == Route::Settings));
    let _ = app.view();

    // A card per game, the failed one first; the save in sync only counted.
    let cards: Vec<Option<i64>> = app.sync_groups().iter().map(|g| g.game.map(|g| g.rom_id)).collect();
    assert_eq!(cards, [Some(ids[2]), Some(ids[0]), None]);
    let _ = app.update(Message::Nav(Direction::Down));
    assert_eq!(app.sync.focus.card, 1);

    // The triggers walk the filters the run has anything for.
    let _ = app.update(Message::CycleSystem(1));
    assert_eq!((app.sync.focus.filter, app.sync.focus.card), (Filter::Up, 0), "Went up, from its first card");
    let _ = app.update(Message::CycleSystem(-1));
    assert_eq!(app.sync.focus.filter, Filter::All);
    let _ = app.view();

    // X syncs again — here, unpaired, it says why.
    let _ = app.update(Message::Pad(Pad::Erase));
    assert!(matches!(&app.sync.status, SaveSync::Failed(why) if why.contains("not paired")));
    with_a_sync(&mut app);

    // A on a game's card is its page; back from there is back here, and back again is Settings.
    let _ = app.update(Message::Activate);
    assert!(matches!(&app.screen, Screen::Browsing(Route::Detail { rom_id, .. }) if *rom_id == ids[2]));
    let _ = app.update(Message::Back);
    assert!(matches!(app.screen, Screen::Browsing(Route::Sync { .. })));
    let _ = app.update(Message::Pad(Pad::Back));
    assert!(matches!(app.screen, Screen::Browsing(Route::Settings)));
}

#[test]
fn a_save_the_sync_only_named_is_put_with_its_game() {
    use crate::sync::{Event, Happened, Report};
    let (mut app, _) = App::new(Some(60));
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    games[4].file_stems = vec![(games[4].rom_id, "Ember Blade (USA)".into())];
    let game = games[4].clone();
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    let mut report = Report {
        events: vec![Event { rom_id: None, name: "Ember Blade (USA).srm".into(), state: false, happened: Happened::Failed("could not keep a copy".into()) }],
        ..Default::default()
    };
    app.name_games(&mut report);
    assert_eq!(report.events[0].rom_id, Some(game.rom_id));
}

#[test]
fn syncing_saves_unpaired_says_why_instead_of_starting() {
    let (mut app, _) = App::new(Some(60));
    app.settings.connection = None;
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::SyncNow);
    assert!(matches!(&app.sync.status, SaveSync::Failed(why) if why.contains("not paired")));
}

#[test]
fn a_save_sync_runs_once_at_a_time_and_its_answer_lands_on_the_page() {
    let (mut app, _) = App::new(Some(60));
    app.settings.connection = Some(Connection {
        host: "https://romm.lan".into(),
        token: "rmm_test".into(),
        insecure: false,
        token_id: None,
        token_name: None,
        device_id: None,
    });
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::SyncNow);
    assert!(matches!(app.sync.status, SaveSync::Running));

    // Leaving and coming back while it runs does not lose it, or start a second.
    let _ = app.update(Message::TabSelected(Tab::Home));
    let _ = app.update(Message::TabSelected(Tab::Settings));
    assert!(matches!(app.sync.status, SaveSync::Running));

    let folder = std::path::PathBuf::from("/saves");
    let report = crate::sync::Report { folder: folder.clone(), in_sync: 2, ..Default::default() };
    assert!(app.sync.finished_at.is_none(), "nothing has finished yet to count from");
    let _ = app.update(Message::SavesSynced(Ok(report)));
    assert!(matches!(&app.sync.status, SaveSync::Done(r) if r.in_sync == 2));
    assert!(app.sync.finished_at.is_some_and(|at| at.elapsed().as_secs() < 5), "the card counts its \"ago\" from now");
    assert!(matches!(&app.settings_page.save_folder, Some(Ok(f)) if *f == folder));

    // The next run keeps that one's outcome for the card to go on showing while it runs.
    let _ = app.update(Message::SyncNow);
    assert!(matches!(app.sync.status, SaveSync::Running));
    assert!(matches!(&app.sync.previous, SaveSync::Done(r) if r.in_sync == 2));
    let _ = app.view();
}

#[test]
fn the_saves_from_before_playthroughs_are_explained_once_and_only_when_there_are_any() {
    use crate::sync::leftovers::Leftovers;
    let mut app = paired_fixtures(12);

    // A sync finished and RomM still holds what this device sent the old way: said, with numbers.
    assert!(app.explain_old_records().units() > 0, "counted first");
    assert!(app.settings_page.old_records_counted);
    let _ = app.update(Message::OldRecordsCounted(Ok(Leftovers { saves: 2, states: 1 })));
    let pick = app.pick.as_ref().expect("the note");
    assert!(pick.picker.note.contains("2 saves and 1 save state"), "{}", pick.picker.note);
    assert!(pick.picker.note.contains("Deckhand leaves them alone"), "{}", pick.picker.note);

    // Read: remembered, and never brought up again.
    let _ = app.update(Message::Picked(0));
    assert!(app.settings.old_records_explained);
    app.settings_page.old_records_counted = false;
    assert_eq!(app.explain_old_records().units(), 0, "said once");

    // A device that only ever synced through playthroughs is told nothing, and is not counted again.
    let mut app = paired_fixtures(12);
    let _ = app.update(Message::OldRecordsCounted(Ok(Leftovers::default())));
    assert!(app.pick.is_none(), "nothing to say");
    assert!(app.settings.old_records_explained, "and nothing left to look for");

    // RomM could not be asked: nothing is claimed either way, and the next sync tries again.
    let mut app = paired_fixtures(12);
    app.settings_page.old_records_counted = true;
    let _ = app.update(Message::OldRecordsCounted(Err("RomM is out of reach".into())));
    assert!(app.pick.is_none() && !app.settings.old_records_explained);
    assert!(app.explain_old_records().units() > 0, "asked again");
}
