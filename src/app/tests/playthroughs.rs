//! A game's playthroughs, and going back to a moment of one.

use super::*;

#[test]
fn a_games_playthroughs_are_counted_on_its_page_and_its_history_is_walked_inside_one() {
    use crate::sync::game_saves::Level;
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[2].clone();
    let _ = app.update(Message::OpenDetail(game.rom_id));
    let channel = "01a26600-0000-7000-8000-00000000000c";
    let (channels, history) = a_games_channels(game.rom_id, channel, &[1, 2, 3]);
    let _ = app.update(Message::SavesLoaded(game.rom_id, Ok(Arc::new(channels))));
    // The detail page counts the playthroughs and the moments in them.
    let _ = app.view();

    let _ = app.update(Message::DetailAction(crate::ui::detail::Action::Saves));
    assert!(matches!(&app.screen, Screen::Browsing(Route::Saves { rom_id, .. }) if *rom_id == game.rom_id));
    assert_eq!(app.saves_focus.level, Level::Channels, "the playthroughs come first");
    let _ = app.view();

    // A opens the one under the cursor, which asks RomM for its history.
    let _ = app.update(Message::Activate);
    assert_eq!(app.saves_focus.level, Level::History);
    let _ = app.view();
    let _ = app.update(Message::HistoryLoaded(channel.to_string(), Ok(Arc::new(history))));
    let _ = app.view();

    // Down walks the moments, newest first, and stops at the oldest.
    for _ in 0..5 {
        let _ = app.update(Message::Nav(Direction::Down));
    }
    assert_eq!(app.saves_focus.row(3), 2, "clamped at the oldest moment");
    let _ = app.view();

    // Back is out to the playthroughs, keeping the row it went in on; only then off the page.
    let _ = app.update(Message::Dismiss);
    assert_eq!(app.saves_focus.level, Level::Channels);
    assert!(matches!(&app.screen, Screen::Browsing(Route::Saves { .. })), "still on the page");
    let _ = app.update(Message::Dismiss);
    assert!(matches!(&app.screen, Screen::Browsing(Route::Detail { rom_id, .. }) if *rom_id == game.rom_id));
}

/// The saves page of a game with two playthroughs, the device on the first, and the game here so a
/// restore has somewhere to put a save.
fn on_a_game_with_two_playthroughs(
    others: impl FnOnce(i64) -> Vec<crate::romm::models::Channel>,
) -> (App, crate::library::Game) {
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[2].clone();
    let channel = "01a26600-0000-7000-8000-00000000000f";
    let (mut channels, _) = a_games_channels(game.rom_id, channel, &[1, 2]);
    channels.channels.extend(others(game.rom_id));
    app.downloads.enqueue(QueueItem {
        rom_id: game.rom_id,
        title: game.title.clone(),
        system_id: game.system_id.clone(),
        ..Default::default()
    });
    app.downloads.start_next();
    app.downloads.finish(game.rom_id, Ok(installed(game.rom_id, &game.title, 1024)));
    let _ = app.update(Message::OpenDetail(game.rom_id));
    let _ = app.update(Message::SavesLoaded(game.rom_id, Ok(Arc::new(channels))));
    let _ = app.update(Message::DetailAction(crate::ui::detail::Action::Saves));
    (app, game)
}

#[test]
fn moving_to_another_playthrough_asks_first_and_brings_its_newest_moment_down() {
    let (mut app, game) =
        on_a_game_with_two_playthroughs(|rom| vec![another_playthrough("01a26600-0000-7000-8000-000000000010", "Second run", rom, Some(9))]);

    // The cursor starts on the one this device is on, which is not a move.
    let _ = app.update(Message::PinSnapshot(game.rom_id));
    assert!(app.banner.as_deref().unwrap().contains("is on already"), "{:?}", app.banner);
    assert!(app.pick.is_none(), "and nothing is asked");

    // The other one asks first, on the safe answer, and staying changes nothing.
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::PinSnapshot(game.rom_id));
    let picker = &app.pick.as_ref().expect("asks first").picker;
    assert_eq!((picker.title.as_str(), picker.cursor), ("Play on in \"Second run\"?", 1));
    let _ = app.view();
    assert_eq!(app.update(Message::Picked(1)).units(), 0, "stayed: nothing happens");

    // Taken, it brings that playthrough's newest moment down — the same path a moment of history
    // is restored by, which is what points this device at the playthrough it came from.
    let _ = app.update(Message::PinSnapshot(game.rom_id));
    assert!(app.update(Message::Picked(0)).units() > 0, "under way");
    assert!(app.banner.as_deref().unwrap().starts_with("Moving to that playthrough"), "{:?}", app.banner);
}

#[test]
fn a_new_playthrough_is_named_first_and_will_not_take_a_name_the_game_already_has() {
    let (mut app, _) = on_a_game_with_two_playthroughs(|rom| {
        vec![another_playthrough("01a26600-0000-7000-8000-000000000014", "Second run", rom, Some(9))]
    });
    // Back to the game page, where a playthrough is started.
    let _ = app.update(Message::Dismiss);
    let _ = app.update(Message::DetailAction(crate::ui::detail::Action::NewPlaythrough));
    let entry = app.entry.as_ref().expect("asks what to call it");
    assert_eq!(entry.entry.title, "Name the new playthrough");

    // Nameless, and then a name the game already uses — in any case — are refused under the field,
    // with the field still open to correct.
    for (typed, expected) in [("   ", "give the playthrough a name"), ("DEFAULT", "already has a playthrough called")] {
        app.entry.as_mut().unwrap().entry.text = typed.to_string();
        let _ = app.finish_entry();
        let error = app.entry.as_ref().expect("still open").entry.error.clone().unwrap_or_default();
        assert!(error.contains(expected), "typed {typed:?}, said {error:?}");
    }

    // A name of its own gets as far as the question every new playthrough is asked.
    app.entry.as_mut().unwrap().entry.text = "Speedrun".into();
    let _ = app.finish_entry();
    assert!(app.entry.is_none(), "the field is done with");
    let picker = &app.pick.as_ref().expect("asks how it starts").picker;
    assert!(picker.title.contains("Speedrun"), "named in the question: {:?}", picker.title);
    let rows: Vec<&str> = picker.rows.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(rows, ["From the save here", "With nothing", "Not now"]);

    // Backing out of that question starts nothing.
    assert_eq!(app.update(Message::Picked(2)).units(), 0, "stayed: nothing happens");
    assert!(app.pick.is_none(), "the question is done with");
    assert!(!app.banner.as_deref().unwrap_or_default().contains("Starting"), "{:?}", app.banner);
}

/// Both answers to that question start the playthrough — what differs is what the engine is asked
/// for, which [`what_is_said_of_a_playthrough_that_was_asked_for`] covers.
#[test]
fn either_way_a_named_playthrough_is_under_way_once_the_question_is_answered() {
    for row in [0, 1] {
        let (mut app, _) = on_a_game_with_two_playthroughs(|rom| {
            vec![another_playthrough("01a26600-0000-7000-8000-000000000014", "Second run", rom, Some(9))]
        });
        let _ = app.update(Message::Dismiss);
        let _ = app.update(Message::DetailAction(crate::ui::detail::Action::NewPlaythrough));
        app.entry.as_mut().unwrap().entry.text = "Speedrun".into();
        let _ = app.finish_entry();
        assert!(app.update(Message::Picked(row)).units() > 0, "row {row}: under way");
        assert!(app.banner.as_deref().unwrap().contains("Starting \"Speedrun\""), "row {row}: {:?}", app.banner);
    }
}

/// What the player is told once the engine has answered, which is the only place the two kinds of
/// start are told apart.
#[test]
fn what_is_said_of_a_playthrough_that_was_asked_for() {
    use crate::app::browse::started;
    use crate::sync::channels::Start;
    use crate::sync::{Event, Happened, Report};
    let report = |fill: fn(&mut Report)| {
        let mut report = Report::default();
        fill(&mut report);
        Ok(report)
    };
    let said = |from, result: &Result<Report, String>| started(from, result);

    assert!(said(Start::Here, &Err("not paired".into())).contains("Couldn't start it: not paired"));
    assert!(
        said(Start::Clean, &report(|r| r.failed.push("a.srm: RomM refused it".into()))).contains("RomM refused it"),
        "a failure is said whichever kind it was"
    );

    let pushed = report(|r| r.pushed.push("a.srm".into()));
    assert!(said(Start::Here, &pushed).contains("is its first"), "{}", said(Start::Here, &pushed));

    // Nothing failed and nothing went up: there was nothing here to carry on from, and the engine
    // said so in its own words rather than the banner guessing.
    let empty_handed = report(|r| {
        r.events.push(Event {
            rom_id: Some(1),
            name: "a.srm".into(),
            state: false,
            happened: Happened::LeftAlone("there is no save on this device to start a playthrough from".into()),
        });
    });
    assert!(said(Start::Here, &empty_handed).contains("no save on this device"), "{}", said(Start::Here, &empty_handed));

    let set_aside = report(|r| r.removed.push("a.srm: set aside in /tmp".into()));
    assert!(said(Start::Clean, &set_aside).contains("save-backups"), "{}", said(Start::Clean, &set_aside));
    assert!(
        said(Start::Clean, &report(|_| {})).contains("no save here to set aside"),
        "a clean start with nothing to set aside does not claim it kept one"
    );
}

#[test]
fn a_playthrough_this_device_cannot_play_on_in_says_why_and_asks_nothing() {
    let (mut app, game) = on_a_game_with_two_playthroughs(|rom| {
        vec![
            another_playthrough("01a26600-0000-7000-8000-000000000011", "Fresh run", rom, None),
            crate::romm::models::Channel {
                is_own: false,
                owner_username: "ada".into(),
                ..another_playthrough("01a26600-0000-7000-8000-000000000012", "Ada's run", rom, Some(8))
            },
            crate::romm::models::Channel {
                is_hardcore: true,
                ..another_playthrough("01a26600-0000-7000-8000-000000000013", "Hardcore", rom, Some(7))
            },
        ]
    });

    for expected in ["nothing in it yet", "ada's", "hardcore run"] {
        let _ = app.update(Message::Nav(Direction::Down));
        let _ = app.update(Message::PinSnapshot(game.rom_id));
        let said = app.banner.as_deref().unwrap_or_default().to_lowercase();
        assert!(said.contains(expected), "expected {expected:?}, said {said:?}");
        assert!(app.pick.is_none(), "nothing is asked about a playthrough it cannot move to");
    }
}

/// Going back to a moment inside a playthrough this device cannot play on in would record that
/// playthrough as this device's — and a sync passes over exactly those, leaving the device pointed
/// at one nothing would sync it with. So it says why instead.
#[test]
fn going_back_to_a_moment_of_a_playthrough_this_device_cannot_play_on_in_says_why() {
    let theirs = "01a26600-0000-7000-8000-000000000021";
    let (mut app, game) = on_a_game_with_two_playthroughs(|rom| {
        vec![crate::romm::models::Channel {
            is_own: false,
            owner_username: "ada".into(),
            ..another_playthrough(theirs, "Ada's run", rom, Some(8))
        }]
    });
    // Down to theirs, and into its history — reading it is allowed; it is putting it back here
    // that is not.
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Activate);
    let (_, history) = a_games_channels(game.rom_id, theirs, &[5, 6]);
    let _ = app.update(Message::HistoryLoaded(theirs.to_string(), Ok(Arc::new(history))));

    let _ = app.update(Message::Activate);
    let said = app.banner.as_deref().unwrap_or_default().to_lowercase();
    assert!(said.contains("ada's"), "{said:?}");
    assert!(app.pick.is_none(), "and nothing is asked");
}

#[test]
fn going_back_to_a_moment_asks_first_and_only_for_a_game_that_is_here() {
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[2].clone();
    let channel = "01a26600-0000-7000-8000-00000000000d";
    let (channels, mut history) = a_games_channels(game.rom_id, channel, &[1, 2]);
    // The newest is the one this device plays from.
    history.snapshots[0].held_by =
        serde_json::from_value(serde_json::json!([{ "device": { "id": "deck", "name": "Steam Deck" } }])).unwrap();
    let _ = app.update(Message::OpenDetail(game.rom_id));
    let _ = app.update(Message::SavesLoaded(game.rom_id, Ok(Arc::new(channels))));
    let _ = app.update(Message::DetailAction(crate::ui::detail::Action::Saves));
    let _ = app.update(Message::Activate);
    let _ = app.update(Message::HistoryLoaded(channel.to_string(), Ok(Arc::new(history))));

    // The newest is where this device already is: nothing to go back to.
    let _ = app.update(Message::Activate);
    assert!(app.banner.as_deref().unwrap().contains("already"), "{:?}", app.banner);
    assert!(app.pick.is_none());

    // The older one, for a game not downloaded here: download it first.
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Activate);
    assert!(app.banner.as_deref().unwrap().contains("download it first"), "{:?}", app.banner);

    // Downloaded, it asks — on the safe answer — and staying changes nothing.
    app.downloads.enqueue(QueueItem { rom_id: game.rom_id, title: game.title.clone(), system_id: game.system_id.clone(), ..Default::default() });
    app.downloads.start_next();
    let record_here = installed(game.rom_id, &game.title, 1024);
    app.downloads.finish(game.rom_id, Ok(record_here));
    let _ = app.update(Message::Activate);
    let picker = &app.pick.as_ref().expect("asks first").picker;
    assert_eq!((picker.title.as_str(), picker.cursor), ("Go back to this save?", 1));
    let _ = app.view();
    assert_eq!(app.update(Message::Picked(1)).units(), 0, "stayed: nothing happens");
    let _ = app.update(Message::Activate);
    assert!(app.update(Message::Picked(0)).units() > 0, "go back to it: under way");
    assert!(app.banner.as_deref().unwrap().starts_with("Going back"), "{:?}", app.banner);
}

#[test]
fn a_moment_is_pinned_from_inside_a_playthrough_and_the_row_keeps_its_place() {
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[2].clone();
    let channel = "01a26600-0000-7000-8000-00000000000e";
    let (channels, history) = a_games_channels(game.rom_id, channel, &[1, 2]);
    let _ = app.update(Message::OpenDetail(game.rom_id));
    let _ = app.update(Message::SavesLoaded(game.rom_id, Ok(Arc::new(channels))));
    let _ = app.update(Message::DetailAction(crate::ui::detail::Action::Saves));

    // On the playthroughs X means the other thing it means there — move to that playthrough — and
    // this is the one the device is on.
    let _ = app.update(Message::PinSnapshot(game.rom_id));
    assert!(app.banner.as_deref().unwrap().contains("is the playthrough this device is on already"), "{:?}", app.banner);

    let _ = app.update(Message::Activate);
    let _ = app.update(Message::HistoryLoaded(channel.to_string(), Ok(Arc::new(history))));
    let _ = app.update(Message::Nav(Direction::Down));
    assert!(app.update(Message::PinSnapshot(game.rom_id)).units() > 0, "asks RomM");
    assert!(app.banner.as_deref().unwrap().contains("Pinning"), "{:?}", app.banner);

    // RomM's answer goes back into the row it came from, so the cursor keeps its place.
    let pinned: crate::romm::models::Snapshot = serde_json::from_value(serde_json::json!({
        "id": 1, "kind": "channel", "channel_id": channel, "is_pinned": true, "pin_count": 1,
    }))
    .unwrap();
    let _ = app.update(Message::SnapshotPinned(1, Ok(Box::new(pinned))));
    assert_eq!(app.saves_focus.row(2), 1, "the cursor did not move");
    let held = app.channel_history.get(channel).unwrap().as_ref().unwrap();
    assert!(held.snapshots[1].is_pinned, "the row shows the pin");
    assert_eq!(held.snapshots.len(), 2, "and the rest of the history is untouched");
    assert!(app.banner.as_deref().unwrap().contains("Pinned"), "{:?}", app.banner);
    let _ = app.view();
}
