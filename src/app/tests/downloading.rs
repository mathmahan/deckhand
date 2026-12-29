//! Downloading, removing and making room.

use super::*;

#[test]
fn a_download_press_shows_at_once_and_a_second_one_says_it_is_already_coming() {
    use crate::downloads::SyncState;
    let mut app = paired_fixtures(12);
    let rom_id = app.library.all_games()[0].rom_id;

    let _ = app.update(Message::Download(rom_id));
    assert!(
        matches!(app.downloads.state(rom_id), SyncState::Downloading(_)),
        "the badge is optimistic — before anything is asked of the server"
    );
    assert!(app.banner.as_deref().unwrap().starts_with("Downloading"), "{:?}", app.banner);

    let _ = app.update(Message::Download(rom_id));
    assert!(app.banner.as_deref().unwrap().contains("already downloading"));
    assert_eq!(app.downloads.in_progress().count(), 1, "not a second download of one rom");
}

#[test]
fn an_unpaired_press_says_why_rather_than_queueing_something_nothing_can_fetch() {
    let (mut app, _) = App::new(Some(12));
    let rom_id = app.library.all_games()[0].rom_id;
    let _ = app.update(Message::Download(rom_id));
    assert!(app.banner.as_deref().unwrap().contains("Not paired"), "{:?}", app.banner);
    assert_eq!(app.downloads.in_progress().count(), 0);
}

#[test]
fn a_finished_download_reaches_the_shelves_the_chips_and_the_filter() {
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[0].clone();
    let system = Scope::System(game.system_id.clone());
    assert_eq!(app.chip_counts(&system).installed, 0);
    assert!(!app.shelves.iter().any(|s| s.id == "installed"), "nothing to put on it yet");

    let _ = app.update(Message::DownloadEvent(crate::downloads::Event::Finished(
        game.rom_id,
        Ok(Box::new(installed(game.rom_id, &game.title, 8 << 20))),
    )));

    assert_eq!(app.chip_counts(&system).installed, 1, "the chip counts it");
    let shelf = app
        .shelves
        .iter()
        .find(|s| s.id == "installed")
        .expect("the shelf appears the first time it has an answer");
    assert_eq!(shelf.games.len(), 1);
    assert!(app.banner.as_deref().unwrap().contains("8 MB"), "{:?}", app.banner);

    // And the filter, which could only ever be empty before.
    let _ = app.update(Message::OpenSystem(game.system_id));
    let _ = app.update(Message::FilterSelected(crate::pages::view_model::Filter::Installed));
    assert_eq!(app.scope_view(&system).0.len(), 1);
    let _ = app.view();
}

#[test]
fn an_install_asked_in_romm_is_downloaded_and_answered_and_one_called_off_there_stops() {
    use crate::downloads::SyncState;
    use crate::romm::models::InstallRequest;
    let mut app = paired_fixtures(12);
    let games = app.library.all_games().to_vec();
    let (first, second, here) = (games[0].clone(), games[1].clone(), games[2].clone());
    let request = |id: &str, rom_id: i64| InstallRequest { id: id.into(), rom_id };
    let _ = app.update(Message::DownloadEvent(crate::downloads::Event::Finished(
        here.rom_id,
        Ok(Box::new(installed(here.rom_id, &here.title, 1 << 20))),
    )));

    let taken = vec![request("a", first.rom_id), request("b", second.rom_id), request("c", here.rom_id)];
    let _ = app.update(Message::InstallsClaimed(Ok(taken.clone())));
    assert_eq!(app.remote_installs.status, Installs::Taking, "RomM answered: this device takes installs");
    assert!(matches!(app.downloads.state(first.rom_id), SyncState::Downloading(_)));
    assert!(matches!(app.downloads.state(second.rom_id), SyncState::Downloading(_)));
    assert!(app.banner.as_deref().is_some_and(|b| b.starts_with("RomM sent")), "{:?}", app.banner);
    assert!(!app.remote_installs.requests.contains_key("c"), "one already here is answered at once");

    // RomM hands back what it holds taken until it is answered: none of it is taken twice.
    let _ = app.update(Message::InstallsClaimed(Ok(taken)));
    assert_eq!(app.downloads.in_progress().count(), 2);

    // Called off in RomM: its download stops here too.
    let _ = app.update(Message::InstallsClaimed(Ok(vec![request("a", first.rom_id)])));
    assert!(!matches!(app.downloads.state(second.rom_id), SyncState::Downloading(_)));
    assert!(app.banner.as_deref().is_some_and(|b| b.contains("called off in RomM")), "{:?}", app.banner);

    // Landed: answered, and held no longer.
    let _ = app.update(Message::DownloadEvent(crate::downloads::Event::Finished(
        first.rom_id,
        Ok(Box::new(installed(first.rom_id, &first.title, 1 << 20))),
    )));
    assert!(app.remote_installs.requests.is_empty());

    // A game added to RomM since the library was read: RomM is asked what it is, then it comes.
    let _ = app.update(Message::InstallsClaimed(Ok(vec![request("d", 9_999)])));
    assert!(app.remote_installs.requests.contains_key("d"), "held while RomM is asked, so it is not taken twice");
    let detail: crate::romm::models::RomDetail =
        serde_json::from_value(serde_json::json!({ "id": 9_999, "name": "New Arrival", "platform_slug": "snes", "files": [] })).unwrap();
    let _ = app.update(Message::InstallDetail(request("d", 9_999), Ok(Box::new(detail))));
    assert!(matches!(app.downloads.state(9_999), SyncState::Downloading(_)));
    assert!(app.banner.as_deref().is_some_and(|b| b.contains("New Arrival")), "{:?}", app.banner);
    let _ = app.view();
}

#[test]
fn a_token_romm_tied_to_no_device_takes_no_installs_and_settings_says_how_to() {
    let mut app = paired_fixtures(4);
    assert!(app.remote_installs.status.taking(), "asked until RomM says otherwise");
    let refused = |status| ApiError { status, message: String::new(), detail: None };

    // Out of reach: asked again next time.
    let _ = app.update(Message::InstallsClaimed(Err(refused(-1))));
    assert!(app.remote_installs.status.taking());

    // Paired by code: RomM will not hand this token any.
    let _ = app.update(Message::InstallsClaimed(Err(refused(403))));
    assert_eq!(app.remote_installs.status, Installs::NotTied);
    assert!(!app.remote_installs.status.taking(), "and is not asked again this run");

    // A RomM before 5.4, or with installs off.
    app.remote_installs.status = Installs::Unknown;
    let _ = app.update(Message::InstallsClaimed(Err(refused(404))));
    assert_eq!(app.remote_installs.status, Installs::Unavailable);
}

#[test]
fn the_downloads_page_opens_a_game_but_takes_delete_to_remove_one() {
    use crate::downloads::SyncState;
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[0].clone();
    app.downloads.finish(game.rom_id, Ok(installed(game.rom_id, &game.title, 1 << 20)));
    let _ = app.update(Message::TabSelected(Tab::Downloads));

    // Confirm opens the game, as it does from every other list in the app.
    let _ = app.update(Message::Activate);
    assert!(
        matches!(app.screen, Screen::Browsing(Route::Detail { rom_id, .. }) if rom_id == game.rom_id),
        "{}",
        app.screen_name()
    );

    // Delete is what removes it, and only on the page that says so.
    let _ = app.update(Message::TabSelected(Tab::Downloads));
    let _ = app.update(Message::RemoveFocusedDownload);
    assert_eq!(app.downloads.state(game.rom_id), SyncState::RemoteOnly);
    assert_eq!(app.downloads.installed_count(), 0);
    assert!(!app.shelves.iter().any(|s| s.id == "installed"), "and off the shelf with it");
}

/// A game on this device in a folder of its own, its page open, and RomM's word on what it holds:
/// the game, its update and a manual.
fn with_extras_on_romm(manual_here: bool) -> (App, Game) {
    use crate::romm::models::{RomDetail, RomFile};
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[0].clone();
    let mut record = installed(game.rom_id, &game.title, 1 << 20);
    record.files = vec!["Game/Game.sfc".into(), "Game/update/Game.ips".into(), "Game/update/noload.txt".into()];
    if manual_here {
        record.files.extend(["Game/manual/Game.pdf".to_string(), "Game/manual/noload.txt".to_string()]);
    }
    app.downloads.finish(game.rom_id, Ok(record));
    let _ = app.update(Message::OpenDetail(game.rom_id));
    let file = |id: i64, category: &str, name: &str| RomFile {
        id,
        file_name: name.into(),
        file_size_bytes: 10,
        file_path: if category == "game" { "roms/snes/Game".into() } else { format!("roms/snes/Game/{category}") },
        category: Some(category.into()),
        ..Default::default()
    };
    let detail = RomDetail {
        id: game.rom_id,
        fs_name: Some("Game".into()),
        fs_path: Some("roms/snes".into()),
        files: vec![file(1, "game", "Game.sfc"), file(2, "update", "Game.ips"), file(3, "manual", "Game.pdf")],
        ..Default::default()
    };
    let _ = app.update(Message::FilesLoaded(game.rom_id, Ok(Box::new(detail))));
    (app, game)
}

#[test]
fn a_game_s_extras_on_romm_get_a_button_that_comes_in_without_moving_the_cursor() {
    use crate::ui::detail::Action;
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[0].clone();
    let mut record = installed(game.rom_id, &game.title, 1 << 20);
    record.files = vec!["Game/Game.sfc".into()];
    app.downloads.finish(game.rom_id, Ok(record));
    let _ = app.update(Message::OpenDetail(game.rom_id));
    assert_eq!(app.detail_actions(), Action::shown(false, false, false), "nothing known of its extras yet");

    // On Favourite, past where Extras comes in, as RomM answers.
    let favourite = Action::shown(false, false, false).iter().position(|a| *a == Action::Favourite).unwrap();
    for _ in 0..favourite {
        let _ = app.update(Message::Nav(Direction::Right));
    }
    let (with, _) = with_extras_on_romm(false);
    let detail = with.detail.rom_files.get(&game.rom_id).cloned().expect("the answer kept");
    let _ = app.update(Message::FilesLoaded(game.rom_id, Ok(Box::new((*detail).clone()))));
    assert!(app.detail_actions().contains(&Action::Extras));
    assert_eq!(app.detail_actions()[app.detail.focus.action], Action::Favourite, "the cursor stays on the action it was on");
}

#[test]
fn picking_an_extra_queues_it_alone_into_the_game_here() {
    let (mut app, game) = with_extras_on_romm(false);
    let _ = app.update(Message::DetailAction(crate::ui::detail::Action::Extras));
    let picker = &app.pick.as_ref().expect("the extras, to pick from").picker;
    let rows: Vec<(&str, &str, bool)> = picker.rows.iter().map(|r| (r.label.as_str(), r.detail.as_str(), r.mark.is_some())).collect();
    assert_eq!(rows, [("Manual", "Game.pdf", false)], "the update came with the game, so it is no extra");

    let _ = app.update(Message::Activate);
    let queued: Vec<QueueItem> = app.downloads.in_progress().map(|(item, _)| item.clone()).collect();
    assert_eq!(queued.len(), 1);
    assert_eq!((queued[0].rom_id, queued[0].files.clone(), queued[0].label.as_deref(), queued[0].extra), (game.rom_id, Some(vec![3]), Some("Manual"), true));
}

#[test]
fn an_extra_here_is_marked_and_taking_it_off_keeps_the_game() {
    let (mut app, game) = with_extras_on_romm(true);
    let _ = app.update(Message::DetailAction(crate::ui::detail::Action::Extras));
    let picker = &app.pick.as_ref().expect("the extras").picker;
    assert_eq!(picker.rows[0].mark.as_deref(), Some("on this device"));

    // What `downloads::shed` answers once the file is gone.
    let mut left = app.downloads.installed(game.rom_id).cloned().unwrap();
    left.files.retain(|f| !f.starts_with("Game/manual/"));
    let _ = app.update(Message::ExtraRemoved(game.rom_id, "Manual".into(), Ok(Box::new(left))));
    let record = app.downloads.installed(game.rom_id).expect("the game is still here");
    assert!(!record.files.iter().any(|f| f.contains("manual")));
    assert!(app.banner.as_deref().is_some_and(|b| b.contains("Manual is off this device")), "{:?}", app.banner);
}

#[test]
fn deleting_a_failed_row_of_a_game_here_dismisses_the_failure_and_keeps_the_game() {
    let (mut app, game) = with_extras_on_romm(false);
    app.downloads.enqueue(QueueItem {
        rom_id: game.rom_id,
        system_id: game.system_id.clone(),
        title: game.title.clone(),
        files: Some(vec![3]),
        label: Some("Manual".into()),
        extra: true,
        ..Default::default()
    });
    app.downloads.start_next();
    app.downloads.finish(game.rom_id, Err("the server went away".into()));
    let _ = app.update(Message::TabSelected(Tab::Downloads));
    assert!(matches!(app.download_rows()[0].state, crate::downloads::SyncState::Failed(_)), "the failure leads the page");

    let _ = app.update(Message::RemoveFocusedDownload);
    assert_eq!(app.downloads.failures().count(), 0, "the failure is dismissed");
    assert!(app.downloads.installed(game.rom_id).is_some(), "and the game it was for is still here");
}

#[test]
fn delete_outside_the_downloads_page_removes_nothing() {
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[0].clone();
    app.downloads.finish(game.rom_id, Ok(installed(game.rom_id, &game.title, 1 << 20)));

    // The key is bound app-wide, because one page owning a key binding is not something the
    // subscription can express — so the handler is what has to ignore it everywhere else.
    for tab in [Tab::Home, Tab::Browse, Tab::Collections, Tab::Settings] {
        let _ = app.update(Message::TabSelected(tab));
        let _ = app.update(Message::RemoveFocusedDownload);
    }
    assert_eq!(app.downloads.installed_count(), 1);
}

#[test]
fn a_failed_download_is_retried_by_confirming_it_and_dismissed_by_deleting_it() {
    use crate::downloads::SyncState;
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[0].clone();
    app.downloads.enqueue(QueueItem {
        host: String::new(),
        rom_id: game.rom_id,
        system_id: game.system_id.clone(),
        title: game.title.clone(),
        ..Default::default()
    });
    app.downloads.start_next();
    let _ = app.update(Message::DownloadEvent(crate::downloads::Event::Finished(
        game.rom_id,
        Err("the download stopped early".into()),
    )));
    assert!(matches!(app.downloads.state(game.rom_id), SyncState::Failed(_)));

    let _ = app.update(Message::TabSelected(Tab::Downloads));
    let _ = app.update(Message::Activate);
    assert!(
        matches!(app.downloads.state(game.rom_id), SyncState::Downloading(_)),
        "Confirm on a row that failed is the retry, not the detail page"
    );
    assert!(matches!(app.screen, Screen::Browsing(Route::Downloads)), "{}", app.screen_name());

    // Fail it again, then dismiss: the reason goes and the game is fetchable once more.
    let _ = app.update(Message::DownloadEvent(crate::downloads::Event::Finished(
        game.rom_id,
        Err("the download stopped early".into()),
    )));
    let _ = app.update(Message::RemoveFocusedDownload);
    assert_eq!(app.downloads.state(game.rom_id), SyncState::RemoteOnly);
}

#[test]
fn a_download_over_the_space_budget_first_removes_the_least_recently_used_game() {
    let mut app = paired_fixtures(12);
    app.settings.storage_budget_gb = Some(16);
    let games: Vec<Game> = app.library.all_games().to_vec();
    let gib = 1024 * 1024 * 1024u64;
    // Three games of 5 GB: one pinned, one played last week, one played years ago.
    for (game, played, pinned) in [(&games[0], "2020-01-01T00:00:00Z", true), (&games[1], "2026-09-25T00:00:00Z", false), (&games[2], "2021-01-01T00:00:00Z", false)] {
        app.downloads.enqueue(QueueItem { rom_id: game.rom_id, title: game.title.clone(), system_id: game.system_id.clone(), ..Default::default() });
        app.downloads.start_next();
        let mut record = installed(game.rom_id, &game.title, 5 * gib);
        record.played_at = Some(played.into());
        record.pinned = pinned;
        app.downloads.finish(game.rom_id, Ok(record));
    }

    // 4 GB more would make 19 of 16: the oldest unpinned one goes, the pinned oldest of all stays.
    let item = QueueItem { rom_id: games[3].rom_id, title: games[3].title.clone(), system_id: games[3].system_id.clone(), bytes: Some(4 * gib), ..Default::default() };
    app.downloads.enqueue(item.clone());
    app.downloads.start_next();
    let _ = app.make_room(&item);
    assert!(app.downloads.installed(games[2].rom_id).is_none(), "played longest ago, and not pinned");
    assert!(app.downloads.installed(games[0].rom_id).is_some(), "pinned");
    assert!(app.downloads.installed(games[1].rom_id).is_some(), "recent");
    assert!(app.banner.as_deref().is_some_and(|b| b.contains(&games[2].title) && b.contains("stay in your library")), "{:?}", app.banner);
}

#[test]
fn without_a_budget_nothing_is_ever_removed_to_make_room() {
    let mut app = paired_fixtures(4);
    let games: Vec<Game> = app.library.all_games().to_vec();
    app.downloads.enqueue(QueueItem { rom_id: games[0].rom_id, title: "A".into(), system_id: games[0].system_id.clone(), ..Default::default() });
    app.downloads.start_next();
    app.downloads.finish(games[0].rom_id, Ok(installed(games[0].rom_id, "A", u64::MAX / 4)));
    let item = QueueItem { rom_id: games[1].rom_id, bytes: Some(u64::MAX / 4), ..Default::default() };
    let _ = app.make_room(&item);
    assert!(app.downloads.installed(games[0].rom_id).is_some());
}

#[test]
fn download_asks_which_build_and_queues_the_one_picked() {
    let mut app = paired_fixtures(6);
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    let tile = games[0].rom_id;
    games[0].sibling_ids = vec![777];
    games[0].file_stems = vec![(tile, "Game (USA)".into()), (777, "Game (Japan)".into())];
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));

    let _ = app.offer_choices(tile, Vec::new());
    let pick = app.pick.as_ref().expect("a choice to make");
    let labels: Vec<&str> = pick.picker.rows.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(labels, ["USA", "Japan"]);
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Activate);
    assert!(app.pick.is_none());
    let queued: Vec<i64> = app.downloads.in_progress().map(|(i, _)| i.rom_id).collect();
    assert_eq!(queued, [777], "the build picked, under the game's title");
    assert_eq!(app.game_state(tile), crate::downloads::SyncState::Downloading(0.0), "and the tile says so");
}

#[test]
fn games_found_in_the_folder_count_as_here_unless_a_download_of_theirs_is_under_way() {
    let (mut app, _) = App::new(Some(60));
    app.banner = None;
    let remote: Vec<Game> =
        app.library.all_games().iter().filter(|g| app.downloads.state(g.rom_id) == crate::downloads::SyncState::RemoteOnly).take(2).cloned().collect();
    let (left, fetching) = (&remote[0], &remote[1]);
    app.downloads.enqueue(QueueItem { rom_id: fetching.rom_id, title: fetching.title.clone(), system_id: fetching.system_id.clone(), ..Default::default() });
    let _ = app.update(Message::GamesFound(vec![installed(left.rom_id, &left.title, 1024), installed(fetching.rom_id, &fetching.title, 512)]));
    assert_eq!(app.downloads.state(left.rom_id), crate::downloads::SyncState::Installed);
    assert_eq!(app.downloads.state(fetching.rom_id), crate::downloads::SyncState::Downloading(0.0), "its download records it when done, not the look");
    assert_eq!(app.banner.as_deref(), Some("Found a game already in the downloads folder: it's marked as on this device."));
    // Found again on the next look: already recorded, so nothing new and nothing said.
    app.banner = None;
    let _ = app.update(Message::GamesFound(vec![installed(left.rom_id, &left.title, 1024)]));
    assert_eq!(app.banner, None);
}

#[test]
fn cancel_stops_a_running_download_and_takes_a_queued_one_off_the_queue() {
    use crate::downloads::SyncState;
    let (mut app, _) = App::new(Some(12));
    let games: Vec<Game> = app.library.all_games().to_vec();
    for g in &games[..2] {
        app.downloads.enqueue(QueueItem { rom_id: g.rom_id, title: g.title.clone(), system_id: g.system_id.clone(), ..Default::default() });
    }
    app.downloads.start_next();
    let _ = app.update(Message::RemoveDownload(games[0].rom_id));
    let _ = app.update(Message::RemoveDownload(games[1].rom_id));
    assert_eq!(app.downloads.state(games[0].rom_id), SyncState::RemoteOnly, "the running one stopped");
    assert_eq!(app.downloads.state(games[1].rom_id), SyncState::RemoteOnly, "the queued one is gone");
}
