//! Home's spotlight and shelves, and the header.

use super::*;

#[test]
fn the_library_spotlight_follows_the_grid_cursor_and_makes_way_in_a_short_window() {
    let mut app = paired_fixtures(30);
    let _ = app.update(Message::OpenSystem("snes".into()));
    let grid: Vec<i64> = app.scope_view(&Scope::System("snes".into())).0.games.iter().map(|g| g.rom_id).collect();
    assert_eq!(app.spotlit_id(), Some(grid[0]), "on the first tile");
    let _ = app.update(Message::Nav(Direction::Right));
    assert_eq!(app.spotlit_id(), Some(grid[1]), "and on the next");
    assert_eq!(app.backdrop.waiting().or_else(|| app.backdrop.layers(std::time::Instant::now()).last().map(|(id, _)| id)), Some(grid[1]), "its picture with it");
    let _ = app.view();

    // Up on the chips, it stays on the game the grid's cursor rests on.
    while app.browse.focus.zone() != crate::pages::focus::BrowseZone::Chips {
        let _ = app.update(Message::Nav(Direction::Up));
    }
    assert_eq!(app.spotlit_id(), Some(grid[1]));

    app.window.content_height = crate::ui::tab_bar::TAB_BAR_HEIGHT + crate::ui::browse::HERO_BELOW - 1.0;
    assert_eq!(app.spotlit_id(), None, "a short window gives the grid the room");
    let _ = app.view();
}

#[test]
fn an_empty_library_still_builds_home_rather_than_dividing_by_nothing() {
    let (mut app, _) = App::new(Some(0));
    app.screen = Screen::Browsing(Route::Home);
    assert!(app.shelves.is_empty());
    assert!(app.focus.spotlit(&app.shelves).is_none());
    let _ = app.view();
    // And the pad on it goes nowhere rather than off the end of nothing.
    for direction in [Direction::Up, Direction::Down, Direction::Left, Direction::Right] {
        let _ = app.update(Message::Nav(direction));
    }
    let _ = app.update(Message::Activate);
    let _ = app.update(Message::Pad(crate::input::gamepad::Pad::Erase));
    let _ = app.view();
}

#[test]
fn arrow_keys_walk_the_shelves_without_leaving_the_cursor_off_a_card() {
    let (mut app, _) = App::new(Some(60));
    assert!(app.focus.is_focused(&app.shelves, 0, 0), "Home opens on its first card");
    let first = app.shelves[0].games[0].rom_id;
    assert_eq!(app.spotlit_id(), Some(first), "with the spotlight on it");

    // Two steps along the first shelf: the spotlight follows the cursor.
    for direction in [Direction::Right, Direction::Right] {
        let _ = app.update(Message::Nav(direction));
        let _ = app.view();
    }
    let third = app.shelves[0].games[2].rom_id;
    assert_eq!(app.spotlit_id(), Some(third), "two rights from the first card lands on the third");

    // Down to the next shelf and back up: the first shelf is where it was left, not reset.
    let _ = app.update(Message::Nav(Direction::Down));
    assert_eq!(app.focus.shelf_pos(), 1);
    let _ = app.view();
    let _ = app.update(Message::Nav(Direction::Up));
    assert_eq!(app.spotlit_id(), Some(third), "coming back up restores the column");

    // Up once more is the tab bar, the spotlight still on that card.
    let _ = app.update(Message::Nav(Direction::Up));
    assert_eq!(app.chrome, Some(Chrome::Tabs));
    assert_eq!(app.spotlit_id(), Some(third));
    let _ = app.view();
}

#[test]
fn the_spotlight_follows_the_cursor_and_the_shelves_slide_to_it() {
    let (mut app, _) = App::new(Some(60));
    let now = std::time::Instant::now();
    let _ = app.update(Message::Nav(Direction::Right));
    assert_eq!(app.backdrop.layers(now + std::time::Duration::from_secs(5)).last().map(|(id, _)| id), app.spotlit_id(),
        "a fixture has no picture to wait for, so its spotlight is up at once");
    let _ = app.update(Message::Nav(Direction::Down));
    assert!(app.glide.is_animating(std::time::Instant::now()), "the column slides down a shelf");
    assert_eq!(app.glide.window(now + std::time::Duration::from_secs(5)), (1, 0.0), "and lands on it");
}

#[test]
fn a_spotlight_picture_still_on_its_way_is_shown_when_it_lands() {
    let (mut app, _) = App::new(Some(60));
    let mut games = app.library.all_games().to_vec();
    let next = app.shelves[0].games[1].rom_id;
    let shot = "https://romm.lan/assets/romm/resources/roms/1/1/screenshots/0.jpg".to_string();
    for game in &mut games {
        if game.rom_id == next {
            game.screenshots = vec![shot.clone()];
        }
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.rebuild_shelves();

    let _ = app.update(Message::Nav(Direction::Right));
    assert_eq!(app.backdrop.waiting(), Some(next), "the picture is not in, so the old one stays up");
    let picture = Arc::new((iced::widget::image::Handle::from_rgba(1, 1, vec![0; 4]), covers::CoverMeta { ratio: 1.5, dominant: Color::BLACK }));
    let _ = app.update(Message::CoverLoaded(app.art_generation, covers::key(&shot, covers::Kind::Spotlight), Some(picture)));
    assert_eq!(app.backdrop.waiting(), None, "it landed");
    let later = std::time::Instant::now() + std::time::Duration::from_secs(5);
    assert_eq!(app.backdrop.layers(later).last().map(|(id, _)| id), Some(next));
}

#[test]
fn confirm_on_a_card_opens_its_page_on_any_shelf_whether_or_not_the_game_is_here() {
    use crate::input::gamepad::Pad;
    let (mut app, _) = App::new(Some(60));
    let opened = |app: &App, card: i64| matches!(&app.screen, Screen::Browsing(Route::Detail { rom_id, .. }) if *rom_id == card);

    // Not on this device: its page, where fetching it is a press of its own.
    let card = app.spotlit_id().unwrap();
    let _ = app.update(Message::Activate);
    assert!(opened(&app, card), "the card's page opened, got {:?}", app.screen_name());
    assert!(app.downloads.in_progress().next().is_none(), "and nothing started downloading");
    let _ = app.update(Message::Back);
    assert_eq!(app.spotlit_id(), Some(card), "back on Home, the cursor is still on it");

    // On this device, on a lower shelf: its page too, where playing it is.
    let _ = app.update(Message::Nav(Direction::Down));
    let card = app.spotlit_id().unwrap();
    let game = app.library.game(card).unwrap().clone();
    app.downloads.adopt(vec![installed(card, &game.title, 1 << 20)]);
    app.rebuild_shelves();
    let _ = app.view();
    let _ = app.update(Message::Activate);
    assert!(opened(&app, card), "got {:?}", app.screen_name());
    assert_eq!(app.playback.rom_id, None, "nothing was started");
    let _ = app.update(Message::Back);

    // X is Random, whichever card the cursor is on: its saves are on the game's own page.
    let _ = app.update(Message::Pad(Pad::Erase));
    assert!(matches!(app.screen, Screen::Browsing(Route::Detail { .. })), "got {:?}", app.screen_name());
    assert!(!matches!(app.sync.status, SaveSync::Running), "and no save was touched");
}

#[test]
fn a_click_puts_the_spotlight_on_a_card_and_a_second_click_presses_it() {
    let (mut app, _) = App::new(Some(60));
    let target = app.shelves[1].games[2].rom_id;
    let _ = app.update(Message::HomeCardClicked(1, 2));
    assert_eq!(app.spotlit_id(), Some(target));
    assert_eq!(app.focus.shelf_pos(), 1, "the shelf it is on comes up to the top");
    assert!(matches!(app.screen, Screen::Browsing(Route::Home)), "one click only moves the spotlight");
    let _ = app.update(Message::HomeCardClicked(1, 2));
    assert!(matches!(&app.screen, Screen::Browsing(Route::Detail { rom_id, .. }) if *rom_id == target), "got {:?}", app.screen_name());
}

#[test]
fn the_wheel_walks_the_shelves_and_stops_at_the_first() {
    use iced::mouse::ScrollDelta;
    let (mut app, _) = App::new(Some(60));
    let _ = app.update(Message::HomeWheel(ScrollDelta::Lines { x: 0.0, y: -1.0 }));
    assert_eq!(app.focus.shelf_pos(), 1, "a notch down is a shelf down");
    // A touchpad's pixels add up to a step.
    for _ in 0..3 {
        let _ = app.update(Message::HomeWheel(ScrollDelta::Pixels { x: 0.0, y: 25.0 }));
    }
    assert_eq!(app.focus.shelf_pos(), 0, "75 px up is one shelf");
    let _ = app.update(Message::HomeWheel(ScrollDelta::Lines { x: 0.0, y: 3.0 }));
    assert_eq!(app.focus.shelf_pos(), 0, "and stops at the first shelf");
    assert_eq!(app.chrome, None, "never climbing into the bar");
}

#[test]
fn the_header_says_what_is_coming_and_where_the_saves_stand() {
    use crate::ui::tab_bar::Saves;
    let (mut app, _) = App::new(Some(12));
    assert_eq!(app.header_status().downloads, None, "nothing coming: the chip names the page");
    assert_eq!(app.header_status().saves, Saves::Quiet, "nothing synced yet, so nothing to say");

    let games: Vec<Game> = app.library.all_games()[..2].to_vec();
    for game in &games {
        app.downloads.enqueue(QueueItem { rom_id: game.rom_id, title: game.title.clone(), system_id: game.system_id.clone(), ..Default::default() });
    }
    let first = app.downloads.start_next().expect("a download to start");
    app.downloads.progress(first.rom_id, 0.5);
    let (count, done) = app.header_status().downloads.expect("two coming");
    assert_eq!(count, 2);
    assert!((done - 0.25).abs() < 1e-4, "half of one of two: {done}");

    app.sync.status = SaveSync::Running;
    assert_eq!(app.header_status().saves, Saves::Syncing);
    app.sync.status = SaveSync::Failed("no RetroArch".into());
    assert_eq!(app.header_status().saves, Saves::Failed);
    let _ = app.view();
}

#[test]
fn a_cover_opened_from_its_grid_is_a_copy_of_its_own_not_the_tiles() {
    let (mut app, _) = App::new(Some(60));
    let mut games = app.library.all_games().to_vec();
    let url = format!("https://romm.lan/assets/romm/resources/roms/{}/cover/big.png", games[0].rom_id);
    games[0].cover_url = Some(url.clone());
    app.library = Arc::new(Library::new(app.library.systems.clone(), games.clone()));
    // What the grid holds: RomM's small copy, cut to the tile.
    let pixel = |v: u8| iced::widget::image::Handle::from_rgba(1, 1, vec![v; 4]);
    let (tile, page) = (pixel(1), pixel(2));
    let meta = covers::CoverMeta { ratio: 0.58, dominant: Color::BLACK };
    app.covers.insert(url.clone(), covers::Cover::Ready(tile.clone(), meta));

    let _ = app.update(Message::OpenDetail(games[0].rom_id));
    let wanted = app.wanted_art();
    let (_, target, kind) = wanted.iter().find(|(u, _, _)| *u == url).expect("the cover is asked for");
    assert_eq!(*kind, covers::Kind::Feature, "under a key of its own, so the grid's copy does not answer for it");
    // Drawn as tall as the facts beside it: RomM's small copy has the rows for that on a 1x panel,
    // and only its big copy on a 2x one.
    assert_eq!(covers::source_url(&url, *target), url.replace("big.png", "small.png"), "from RomM's small copy at 1x");
    app.window.panel_density = 2.0;
    let wanted = app.wanted_art();
    let (_, target, _) = wanted.iter().find(|(u, _, _)| *u == url).expect("the cover is asked for");
    assert_eq!(covers::source_url(&url, *target), url, "from RomM's big copy at 2x");

    // The tile's copy until the page's own has come, then that.
    assert_eq!(app.covers.feature(&url).map(|(h, _)| h), Some(tile));
    app.covers.insert(covers::key(&url, covers::Kind::Feature), covers::Cover::Ready(page.clone(), meta));
    assert_eq!(app.covers.feature(&url).map(|(h, _)| h), Some(page));
    let _ = app.view();
}

#[test]
fn the_spotlight_asks_for_its_picture_and_its_neighbours() {
    let (mut app, _) = App::new(Some(60));
    let mut games = app.library.all_games().to_vec();
    let around: Vec<i64> = app.shelves[0].games[..3].iter().map(|g| g.rom_id).collect();
    for game in &mut games {
        game.screenshots = vec![format!("https://romm.lan/shots/{}.jpg", game.rom_id)];
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.rebuild_shelves();
    let _ = app.update(Message::Nav(Direction::Right));
    let wanted = app.wanted_art();
    let pictures: Vec<&str> = wanted.iter().filter(|(_, _, kind)| *kind == covers::Kind::Spotlight).map(|(url, _, _)| url.as_str()).collect();
    assert_eq!(pictures.len(), 3, "the card the cursor is on and one either side: {pictures:?}");
    assert!(pictures[0].ends_with(&format!("{}.jpg", around[1])), "the one under the cursor first: {pictures:?}");
    assert!(wanted.iter().any(|(url, _, kind)| *kind == covers::Kind::Ambient && url.ends_with(&format!("{}.jpg", around[1]))));

    // Off Home there is no spotlight to ask for.
    let _ = app.update(Message::TabSelected(Tab::Settings));
    assert!(app.wanted_art().iter().all(|(_, _, kind)| *kind != covers::Kind::Spotlight));
}

#[test]
fn pressing_the_current_tab_returns_to_the_top() {
    let (mut app, _) = App::new(Some(60));
    for direction in [Direction::Down, Direction::Right] {
        let _ = app.update(Message::Nav(direction));
    }
    assert_eq!(app.focus.shelf_pos(), 1);

    let _ = app.update(Message::TabSelected(Tab::Home));
    assert_eq!(app.focus.shelf_pos(), 0, "back to the top of the page");
    assert!(app.focus.is_focused(&app.shelves, 0, 0), "on the game played last");
}
