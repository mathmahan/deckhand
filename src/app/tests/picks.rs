//! Random games, RomM's picks and games like one.

use super::*;

#[test]
fn x_opens_a_game_at_random_from_what_the_page_shows() {
    use crate::input::gamepad::Pad;
    let mut app = paired_fixtures(60);

    // On Home, from the whole library — and never the same one twice running.
    let mut before = None;
    for _ in 0..20 {
        let _ = app.update(Message::Pad(Pad::Erase));
        let game = page_open(&app).expect("a game's page");
        assert!(app.library.game(game).is_some());
        assert_ne!(Some(game), before);
        before = Some(game);
        let _ = app.update(Message::Pad(Pad::Back));
        assert!(matches!(app.screen, Screen::Browsing(Route::Home)), "back is back to where it was pressed");
    }

    // In the Library, from the system on show, as filtered: with nothing downloaded there is nothing
    // to open, and with one game there is that one.
    let here = app.library.games_for("snes")[2].clone();
    let _ = app.update(Message::OpenSystem("snes".into()));
    for _ in 0..20 {
        let _ = app.update(Message::Pad(Pad::Erase));
        assert_eq!(app.library.game(page_open(&app).unwrap()).unwrap().system_id, "snes");
        let _ = app.update(Message::Pad(Pad::Back));
    }
    let _ = app.update(Message::FilterSelected(crate::pages::view_model::Filter::Installed));
    let _ = app.update(Message::Pad(Pad::Erase));
    assert_eq!(page_open(&app), None);
    app.downloads.finish(here.rom_id, Ok(installed(here.rom_id, &here.title, 1 << 20)));
    let _ = app.update(Message::KeyChar("r".into(), false));
    assert_eq!(page_open(&app), Some(here.rom_id), "R on a keyboard is X on the pad");

    // On a game's own page X is not this button.
    let _ = app.update(Message::Pad(Pad::Erase));
    assert_eq!(page_open(&app), Some(here.rom_id));
}

#[test]
fn a_random_game_is_one_there_is_a_file_for_and_waits_for_a_question_on_screen() {
    use crate::input::gamepad::Pad;
    let mut app = paired_fixtures(12);
    let mut games = app.library.all_games().to_vec();
    let (there, here) = (games[4].rom_id, games[7].rom_id);
    for game in &mut games {
        game.unavailable = game.rom_id != there;
        game.sibling_ids.clear();
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.downloads.finish(here, Ok(installed(here, "On this device", 1 << 20)));
    app.rebuild_shelves();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..6 {
        let _ = app.update(Message::RandomGame);
        seen.extend(page_open(&app));
        let _ = app.update(Message::Back);
    }
    assert_eq!(seen, [there, here].into(), "gone from RomM's disk, it is picked only when it is on this device");

    let _ = app.pick_location();
    assert!(app.pick.is_some());
    let _ = app.update(Message::Pad(Pad::Erase));
    assert_eq!(page_open(&app), None, "the page does not change under a picker");
}

#[test]
fn romms_picks_are_a_shelf_that_says_which_game_had_each_picked() {
    let mut app = paired_fixtures(30);
    let mut games = app.library.all_games().to_vec();
    let seed = games[0].clone();
    // RomM may name any build of a game: the tile it is filed under is what goes on the shelf.
    games[3].sibling_ids = vec![9001];
    games[5].unavailable = true;
    games[5].sibling_ids.clear();
    let (first, second, gone) = (games[3].rom_id, games[6].rom_id, games[5].rom_id);
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.rebuild_shelves();
    assert!(app.shelves.iter().all(|s| s.id != crate::library::FOR_YOU), "no shelf until RomM has answered");

    let answer = picks(&[(9001, Some((seed.rom_id, "As RomM has it"))), (gone, None), (404_404, None), (first, None), (second, Some((77_777, "Not Here")))]);
    let _ = app.update(Message::ForYouLoaded(Ok(answer)));
    let at = app.shelves.iter().position(|s| s.id == crate::library::FOR_YOU).expect("the shelf");
    assert_eq!(app.shelves[at].games.iter().map(|g| g.rom_id).collect::<Vec<_>>(), [first, second]);
    assert_eq!(app.shelves[at - 1].id, "continue", "after what is under way, with nothing downloaded");

    assert_eq!(app.picked_because(), None, "the cursor is on another shelf");
    let _ = app.update(Message::Nav(Direction::Down));
    assert_eq!(app.picked_because(), Some(seed.title.as_str()), "by the name it has here");
    let _ = app.view();
    let _ = app.update(Message::Nav(Direction::Right));
    assert_eq!(app.picked_because(), Some("Not Here"), "or RomM's, for one that is not");

    // Unreachable, or a RomM from before it made picks: what is there stays.
    let _ = app.update(Message::ForYouLoaded(Err("404".into())));
    assert_eq!(app.shelves[at].games.len(), 2);
    let _ = app.update(Message::SignOut);
    assert!(app.discovery.for_you.is_empty(), "the next account's are its own");
}

#[test]
fn a_shelf_that_comes_above_the_cursor_leaves_it_on_its_card() {
    let mut app = paired_fixtures(30);
    let ids: Vec<i64> = app.library.all_games().iter().map(|g| g.rom_id).collect();
    // At the top the page opens on whatever leads it.
    assert_eq!(app.focus.shelf_pos(), 0);
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Nav(Direction::Right));
    let (on, card) = (app.shelves[1].id.clone(), app.spotlit_id());
    assert_ne!(on, crate::library::FOR_YOU);
    let _ = app.update(Message::ForYouLoaded(Ok(picks(&[(ids[1], None), (ids[2], None)]))));
    assert_eq!((app.focus.shelf_pos(), app.shelves[2].id.as_str()), (2, on.as_str()));
    assert_eq!(app.spotlit_id(), card, "the game in the spotlight is the one that was");
    assert!(!app.glide.is_animating(std::time::Instant::now()), "nothing moved, so nothing slides");
    assert_eq!(app.glide.window(std::time::Instant::now()), (2, 0.0));
}

#[test]
fn the_games_like_one_are_a_row_on_its_page_and_back_returns_to_the_card() {
    use crate::ui::detail::Zone;
    let mut app = paired_fixtures(30);
    let mut games = app.library.all_games().to_vec();
    games[0].achievements = 5;
    games[4].sibling_ids = vec![9001];
    let (game, first, second, third) = (games[0].rom_id, games[4].rom_id, games[8].rom_id, games[9].rom_id);
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    let _ = app.update(Message::OpenDetail(game));
    assert_eq!(app.detail_zones(), [Zone::Actions, Zone::Achievements], "no row until RomM has answered");
    let _ = app.update(Message::SimilarLoaded(game, Ok(vec![9001, game, 404_404, second, first, third])));
    assert_eq!(app.similar_games(game).iter().map(|g| g.rom_id).collect::<Vec<_>>(), [first, second, third]);
    assert_eq!(app.detail_zones(), [Zone::Actions, Zone::Similar, Zone::Achievements]);
    let _ = app.view();

    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Nav(Direction::Left));
    assert_eq!((app.detail.focus.zone, app.detail.focus.similar), (Zone::Similar, 0));
    let _ = app.update(Message::Nav(Direction::Right));
    let _ = app.view();
    let _ = app.update(Message::Activate);
    assert_eq!(page_open(&app), Some(second));
    assert_eq!(app.detail.focus.zone, Zone::Actions, "another game's page opens on its actions");

    let _ = app.update(Message::Dismiss);
    assert_eq!(page_open(&app), Some(game));
    assert_eq!((app.detail.focus.zone, app.detail.focus.similar), (Zone::Similar, 1));
    for _ in 0..3 {
        let _ = app.update(Message::Nav(Direction::Right));
    }
    assert_eq!(app.detail.focus.similar, 2, "the row ends");
    let _ = app.update(Message::Nav(Direction::Down));
    assert_eq!(app.detail.focus.zone, Zone::Achievements);
    let _ = app.update(Message::Dismiss);
    assert!(matches!(app.screen, Screen::Browsing(Route::Home)), "one more back is out");

    // RomM not answering leaves the page as it was, and it is asked again next time.
    let _ = app.update(Message::OpenDetail(second));
    let _ = app.update(Message::SimilarLoaded(second, Err("404".into())));
    assert_eq!(app.detail_zones(), [Zone::Actions]);
    assert!(!app.discovery.similar.contains_key(&second));
}
