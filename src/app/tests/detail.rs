//! A game's page.

use super::*;

#[test]
fn the_detail_pages_action_row_does_what_it_says_at_each_stage() {
    use crate::downloads::SyncState;
    use crate::ui::detail::Action;
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[0].clone();
    let _ = app.update(Message::OpenDetail(game.rom_id));

    // Not here yet: Download is live, and Remove has nothing to take.
    let _ = app.update(Message::DetailAction(Action::Remove));
    assert!(app.banner.as_deref().unwrap().contains("nothing to remove"), "{:?}", app.banner);
    let _ = app.update(Message::DetailAction(Action::Download));
    assert!(matches!(app.downloads.state(game.rom_id), SyncState::Downloading(_)));

    // Here: Download becomes Play, which starts it — once.
    let _ = app.update(Message::DownloadEvent(crate::downloads::Event::Finished(
        game.rom_id,
        Ok(Box::new(installed(game.rom_id, &game.title, 1 << 20))),
    )));
    let _ = app.update(Message::DetailAction(Action::Download));
    assert_eq!(app.playback.rom_id, Some(game.rom_id));
    assert!(app.playback.handover.is_some_and(|h| h.rom_id == game.rom_id && !h.closing), "the window says it is opening");
    let _ = app.view();
    let _ = app.update(Message::DetailAction(Action::Download));
    assert!(app.banner.as_deref().unwrap().contains("still running"), "{:?}", app.banner);
    // Keys pressed while it opens are for no page under it.
    let screen = app.screen_name();
    let _ = app.update(Message::Dismiss);
    let _ = app.update(Message::CycleTab(1));
    assert_eq!(app.screen_name(), screen);

    // It runs, then closes and its save goes up while the window says so; then it is over.
    let _ = app.update(Message::LaunchEvent(crate::launch::Event::Running(game.rom_id)));
    assert!(app.playback.handover.is_none(), "the game has the screen");
    let _ = app.update(Message::LaunchEvent(crate::launch::Event::Saving(game.rom_id)));
    assert!(app.playback.handover.is_some_and(|h| h.closing));
    let _ = app.view();

    // It ends, saying what went wrong and that its save went up.
    let exit = crate::launch::Exit { success: false, code: Some(1), last_line: Some("no BIOS".into()) };
    let session = crate::launch::Session {
        exit,
        played_at: Some("2999-01-01T00:00:00Z".into()),
        notes: vec!["saves synced".into()],
        report: None,
    };
    let _ = app.update(Message::LaunchEvent(crate::launch::Event::Ended(game.rom_id, Ok(session))));
    assert_eq!(app.playback.rom_id, None);
    assert!(app.playback.handover.is_none());
    let banner = app.banner.clone().unwrap();
    assert!(banner.contains("code 1: no BIOS") && banner.contains("saves synced"), "{banner}");
    assert_eq!(
        app.shelves.first().and_then(|s| s.games.first()).map(|g| g.rom_id),
        Some(game.rom_id),
        "the game just played leads Home"
    );

    let _ = app.update(Message::DetailAction(Action::Remove));
    assert_eq!(app.downloads.state(game.rom_id), SyncState::RemoteOnly);
}

#[test]
fn a_game_romm_has_no_file_for_is_not_downloaded_and_its_button_says_why() {
    use crate::ui::detail::Action;
    let mut app = paired_fixtures(12);
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    games[0].unavailable = true;
    let rom_id = games[0].rom_id;
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));

    let _ = app.update(Message::Download(rom_id));
    assert!(app.banner.as_deref().unwrap().contains("isn't on RomM's disk"), "{:?}", app.banner);
    assert_eq!(app.downloads.in_progress().count(), 0, "nothing queued");

    let _ = app.update(Message::OpenDetail(rom_id));
    app.banner = None;
    let _ = app.update(Message::DetailAction(Action::Download));
    assert!(app.banner.as_deref().unwrap().contains("rescan its platform"), "{:?}", app.banner);
    let _ = app.view();
}

#[test]
fn the_detail_page_asks_for_a_game_s_achievements_once_and_scrolls_down_to_them() {
    use crate::romm::models::Achievement;
    let mut app = paired_fixtures(12);
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    games[0].achievements = 2;
    let (with, without) = (games[0].rom_id, games[1].rom_id);
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));

    assert_eq!(app.load_achievements(without).units(), 0, "a game with none asks for nothing");
    assert!(app.load_achievements(with).units() > 0);
    let _ = app.update(Message::OpenDetail(with));
    let list = vec![
        Achievement { title: "First".into(), points: Some(5), num_awarded: Some(19_293), display_order: Some(1), badge_id: Some("1".into()), ..Default::default() },
        Achievement { title: "Second".into(), points: Some(10), badge_id: Some("2".into()), ..Default::default() },
    ];
    let user: crate::romm::models::UserInfo = serde_json::from_value(serde_json::json!({
        "id": 1, "ra_username": "player",
        "ra_progression": { "results": [{ "rom_ra_id": 7, "earned_achievements": [{ "id": "2", "date": "2026-08-06 19:19:21" }] }] }
    }))
    .unwrap();
    let game = crate::library::achievements::GameAchievements::new(list, Some(&user), Some(7));
    assert_eq!(game.earned_count(), 1);
    let _ = app.update(Message::AchievementsLoaded(with, Ok(Arc::new(game))));
    assert!(app.load_achievements(with).units() > 0, "asked again on every visit: earning happens in between");
    let _ = app.view();
    assert!(app.update(Message::Nav(Direction::Down)).units() > 0, "Down scrolls the page");
    assert_eq!(app.detail.focus.zone, crate::ui::detail::Zone::Achievements, "to their heading");
}

#[test]
fn the_game_page_stands_on_its_own_games_picture() {
    let (app, game) = detail_with(2, 0);
    assert_eq!(app.spotlit_id(), Some(game.rom_id), "the backdrop follows the page's game");
    let wanted = app.wanted_art();
    for kind in [covers::Kind::Spotlight, covers::Kind::Ambient] {
        assert!(wanted.iter().any(|(url, _, k)| *k == kind && *url == game.screenshots[0]), "its first screenshot, as {kind:?}");
    }
}

/// A game's page with `shots` screenshots arrived, and `achievements` to earn.
fn detail_with(shots: usize, achievements: u32) -> (App, Game) {
    let mut app = paired_fixtures(12);
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    let host = app.host().to_string();
    games[0].screenshots = (0..shots).map(|i| format!("{host}/assets/screenshots/{i}.png")).collect();
    games[0].achievements = achievements;
    let game = games[0].clone();
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    let meta = covers::CoverMeta { ratio: 4.0 / 3.0, dominant: Color::BLACK };
    for url in &game.screenshots {
        app.covers.insert(url.clone(), covers::Cover::Ready(iced::widget::image::Handle::from_rgba(4, 3, vec![0; 48]), meta));
    }
    let _ = app.update(Message::OpenDetail(game.rom_id));
    (app, game)
}

#[test]
fn the_game_pages_cursor_walks_the_actions_the_screenshots_and_the_achievements() {
    use crate::ui::detail::Zone;
    let (mut app, _) = detail_with(3, 12);
    assert_eq!(app.detail_zones(), [Zone::Actions, Zone::Shots, Zone::Achievements]);

    let _ = app.update(Message::Nav(Direction::Down));
    assert_eq!(app.detail.focus.zone, Zone::Shots);
    for _ in 0..4 {
        let _ = app.update(Message::Nav(Direction::Right));
    }
    assert_eq!(app.detail.focus.shot, 2, "held at the last");
    let _ = app.update(Message::Nav(Direction::Down));
    assert_eq!(app.detail.focus.zone, Zone::Achievements);
    assert!(!app.detail.achievements_open, "folded until opened");
    let _ = app.update(Message::Activate);
    assert!(app.detail.achievements_open);
    let _ = app.view();
    let _ = app.update(Message::Activate);
    assert!(!app.detail.achievements_open, "and folded again");

    // Up reads an opened list back up before the cursor leaves it: the page says which.
    let _ = app.update(Message::DetailClimbed(Some(300.0)));
    assert_eq!(app.detail.focus.zone, Zone::Achievements, "a step up the list keeps the cursor in it");
    let _ = app.update(Message::DetailClimbed(None));
    assert_eq!(app.detail.focus.zone, Zone::Shots, "the heading in view, on to the row above");
    let _ = app.update(Message::DetailClimbed(None));
    assert_eq!(app.detail.focus.zone, Zone::Actions);
    assert_eq!(app.detail.focus.shot, 2, "the screenshots keep their place for the way back");
    let _ = app.update(Message::Nav(Direction::Up));
    assert_eq!(app.chrome, None, "scrolled down the page, Up goes up it first");
    let _ = app.update(Message::DetailScrolled(0.0));
    let _ = app.update(Message::Nav(Direction::Up));
    assert_eq!(app.chrome, Some(Chrome::Tabs), "from the top of the page, up into the bar");

    // A game with neither has its actions alone, and Down reads on down the page.
    let (mut app, _) = detail_with(0, 0);
    assert_eq!(app.detail_zones(), [Zone::Actions]);
    assert!(app.update(Message::Nav(Direction::Down)).units() > 0);
    assert_eq!(app.detail.focus.zone, Zone::Actions);
}

#[test]
fn a_screenshot_opens_over_the_window_steps_along_and_closes_back_to_the_page() {
    use crate::ui::detail::Zone;
    let (mut app, game) = detail_with(3, 0);
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Nav(Direction::Right));
    let _ = app.update(Message::Activate);
    assert_eq!(app.detail.focus.viewing, Some(1));
    let full: Vec<String> = app.wanted_art().into_iter().filter(|(_, _, kind)| *kind == covers::Kind::Full).map(|(url, _, _)| url).collect();
    assert_eq!(full, [game.screenshots[1].clone(), game.screenshots[0].clone(), game.screenshots[2].clone()], "the one open first, then either side");
    let _ = app.view();

    for _ in 0..2 {
        let _ = app.update(Message::Nav(Direction::Right));
    }
    assert_eq!(app.detail.focus.viewing, Some(2), "held at the last");
    // Keys that would act on the page under it wait until it is closed.
    let _ = app.update(Message::CycleTab(1));
    let _ = app.update(Message::Nav(Direction::Down));
    assert!(matches!(app.screen, Screen::Browsing(Route::Detail { .. })));
    assert_eq!(app.detail.focus.viewing, Some(2));

    let _ = app.update(Message::Pad(crate::input::gamepad::Pad::Back));
    assert_eq!(app.detail.focus.viewing, None);
    assert!(matches!(app.screen, Screen::Browsing(Route::Detail { .. })), "Back closes the picture, not the page");
    assert_eq!((app.detail.focus.zone, app.detail.focus.shot), (Zone::Shots, 2), "the cursor on the last one looked at");

    // A click on one opens it too, and a click on the backdrop closes it.
    let _ = app.update(Message::ViewShot(0));
    assert_eq!(app.detail.focus.viewing, Some(0));
    let _ = app.update(Message::CloseShot);
    assert_eq!(app.detail.focus.viewing, None);
    assert!(app.wanted_art().iter().all(|(_, _, kind)| *kind != covers::Kind::Full), "nothing full-size kept asking once closed");
}
