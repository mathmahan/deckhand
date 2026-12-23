//! Search.

use super::*;

#[test]
fn search_is_typed_walked_into_and_left_back_where_it_was_opened() {
    let mut app = paired_fixtures(30);
    let game = app.library.all_games()[7].clone();
    let _ = app.update(Message::KeyChar("/".into(), false));
    assert!(matches!(&app.screen, Screen::Browsing(Route::Search { from }) if **from == Route::Home));

    // Typed on a real keyboard, capitals and all; the shortcut keys type too while here.
    for c in game.title.chars() {
        let _ = app.update(Message::KeyChar(c.to_string(), false));
    }
    assert_eq!(app.search_focus.query, game.title.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect::<String>());
    let results = app.search_results();
    let at = results.iter().position(|g| g.rom_id == game.rom_id).expect("the game finds itself");
    let _ = app.view();

    for _ in 0..4 {
        let _ = app.update(Message::Nav(Direction::Down));
    }
    assert!(app.search_focus.in_results);
    let _ = app.update(Message::SearchResultClicked(at));
    assert!(matches!(&app.screen, Screen::Browsing(Route::Detail { rom_id, .. }) if *rom_id == game.rom_id));

    let _ = app.update(Message::Dismiss);
    assert!(matches!(app.screen, Screen::Browsing(Route::Search { .. })), "back to the search, query intact");
    assert!(!app.search_focus.query.is_empty());
    let _ = app.update(Message::Dismiss);
    assert!(matches!(app.screen, Screen::Browsing(Route::Home)));
}

#[test]
fn search_results_are_kept_per_query_and_follow_a_new_library() {
    let (mut app, _) = App::new(Some(12));
    let _ = app.update(Message::TabSelected(Tab::Search));
    let title = app.library.all_games()[0].title.clone();
    let word: String = title.split_whitespace().next().unwrap().chars().filter(|c| c.is_alphanumeric()).collect();
    let _ = app.update(Message::KeyChar(word, false));
    let first: Vec<i64> = app.search_results().iter().map(|g| g.rom_id).collect();
    assert!(!first.is_empty());
    assert_eq!(app.search_results().iter().map(|g| g.rom_id).collect::<Vec<_>>(), first, "asked again, the same");
    app.library = Arc::new(Library::new(app.library.systems.clone(), Vec::new()));
    assert!(app.search_results().is_empty(), "a new library is searched, not the old one's index");
}

#[test]
fn search_is_a_tab_and_goes_back_to_the_search_a_game_was_opened_from() {
    let (mut app, _) = App::new(Some(60));
    let tab = |app: &App| match &app.screen {
        Screen::Browsing(route) => Some(route.tab()),
        _ => None,
    };
    let _ = app.update(Message::TabSelected(Tab::Search));
    assert!(matches!(&app.screen, Screen::Browsing(Route::Search { from }) if **from == Route::Home));
    assert_eq!(tab(&app), Some(Tab::Search), "lit in the bar");

    let title = app.library.all_games()[0].title.clone();
    let word: String = title.split_whitespace().next().unwrap().chars().filter(|c| c.is_alphanumeric()).collect();
    let _ = app.update(Message::KeyChar(word.clone(), false));
    let _ = app.update(Message::SearchResultClicked(0));
    assert!(matches!(app.screen, Screen::Browsing(Route::Detail { .. })));
    assert_eq!(tab(&app), Some(Tab::Search), "a game opened from it stays under it");

    let _ = app.update(Message::TabSelected(Tab::Search));
    assert!(matches!(app.screen, Screen::Browsing(Route::Search { .. })), "back to the results");
    assert_eq!(app.search_focus.query, word.to_lowercase(), "query intact");
    let _ = app.update(Message::Dismiss);
    assert!(matches!(app.screen, Screen::Browsing(Route::Home)), "Esc goes where it was opened from");
}
