//! Collections and favourites.

use super::*;

#[test]
fn the_triggers_walk_the_collection_kinds_and_leave_the_cursor_in_its_band() {
    use crate::pages::collections::{Kind, Zone};
    let (mut app, _) = with_collections(30);
    let _ = app.update(Message::TabSelected(Tab::Collections));
    assert_eq!(app.collections_page.resolved.kinds(), [Kind::Yours, Kind::Genre]);
    let _ = app.update(Message::Nav(Direction::Right));
    let _ = app.update(Message::CycleSystem(1));
    assert_eq!((app.collections_page.focus.kind, app.collections_page.focus.zone, app.collections_page.focus.cards.index()), (1, Zone::Cards, 0), "R2: genres, from its first card");
    let _ = app.update(Message::CycleSystem(1));
    assert_eq!(app.collections_page.focus.kind, 1, "nothing past the last kind");
    let _ = app.view();

    // Up on the strip, the triggers still walk it, and the cursor stays up there.
    let _ = app.update(Message::Nav(Direction::Up));
    let _ = app.update(Message::CycleSystem(-1));
    assert_eq!((app.collections_page.focus.kind, app.collections_page.focus.zone), (0, Zone::Kinds));
    let _ = app.view();
}

#[test]
fn a_collection_opens_as_a_grid_that_steps_through_its_kind_and_leads_back_to_the_page() {
    use crate::pages::collections::Kind;
    let (mut app, ids) = with_collections(30);
    let _ = app.update(Message::TabSelected(Tab::Collections));
    assert!(matches!(app.screen, Screen::Browsing(Route::Collections)));
    assert_eq!(app.collections_page.resolved.kinds(), [Kind::Yours, Kind::Genre], "the player's own first");
    let _ = app.view();

    // Up off the cards to the chips, over to genres, down into its cards, and open the first.
    let _ = app.update(Message::Nav(Direction::Up));
    let _ = app.update(Message::Nav(Direction::Right));
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Activate);
    let open = |app: &App| match &app.screen {
        Screen::Browsing(route @ Route::Browse { scope: Scope::Collection(key) }) => (key.clone(), route.tab()),
        _ => panic!("not on a collection's grid"),
    };
    assert_eq!(open(&app), ("virtual:g-1".to_string(), Tab::Collections), "Action, under the Collections tab");
    assert_eq!(app.scope_view(&Scope::Collection("virtual:g-1".into())).0.len(), 6, "every system it touches");
    let names: Vec<String> = app.places(&Scope::Collection("virtual:g-1".into())).into_iter().map(|p| p.name).collect();
    assert_eq!(names, ["Action", "Puzzle"], "beside it, the other genres — not the player's own");
    let _ = app.view();

    // A game opened from it says where it is in the collection, and back returns to it.
    let first = app.scope_view(&Scope::Collection("virtual:g-1".into())).0.games[0].rom_id;
    assert!(ids[..6].contains(&first));
    let _ = app.update(Message::Activate);
    assert!(matches!(&app.screen, Screen::Browsing(Route::Detail { rom_id, .. }) if *rom_id == first));
    let _ = app.view();
    let _ = app.update(Message::Back);
    assert_eq!(open(&app).0, "virtual:g-1");

    // ] steps to the next genre, and Esc goes back to the page of collections.
    let _ = app.update(Message::CycleSystem(1));
    assert_eq!(open(&app).0, "virtual:g-2");
    let _ = app.update(Message::Dismiss);
    assert!(matches!(app.screen, Screen::Browsing(Route::Collections)));
    assert_eq!(app.collections_page.focus.kind, 1, "where it was left");
}

fn favourites_answer(rom_ids: Vec<i64>) -> Collection {
    Collection {
        id: 9,
        name: Some("Favourites".into()),
        rom_count: rom_ids.len() as i64,
        rom_ids,
        is_favorite: true,
        is_virtual: false,
        is_smart: false,
    }
}

#[test]
fn favourites_lead_the_collections_page_as_their_games_and_follow_a_heart() {
    use crate::pages::collections::Kind;
    let (mut app, ids) = with_collections(30);
    let title = |app: &App, id: i64| app.library.game(id).unwrap().title.clone();
    let _ = app.update(Message::TabSelected(Tab::Collections));
    assert_eq!(app.collections_page.resolved.kinds(), [Kind::Yours, Kind::Genre], "no favourites, no chip for them");

    // Over to the genres, then two hearts pressed: the chip comes in ahead, and the cursor stays on
    // the genres it was on.
    let _ = app.update(Message::Nav(Direction::Up));
    let _ = app.update(Message::Nav(Direction::Right));
    let _ = app.toggle_favourite(ids[20]);
    let _ = app.toggle_favourite(ids[4]);
    assert_eq!(app.collections_page.resolved.kinds(), [Kind::Favourites, Kind::Yours, Kind::Genre]);
    assert_eq!(app.collections_page.focus.kind, 2, "still on the genres");
    for tile in [ids[20], ids[4]] {
        let result = Ok(favourites_answer(vec![ids[4], ids[20]]));
        let _ = app.update(Message::FavouriteChanged { tile, adding: true, ids: vec![tile], result });
    }

    // Over to favourites: its cards are the games themselves, in library order, each with its system.
    let _ = app.update(Message::Nav(Direction::Left));
    let _ = app.update(Message::Nav(Direction::Left));
    let cards = app.collection_cards();
    let names: Vec<String> = cards.iter().map(|c| c.name.to_string()).collect();
    assert_eq!(names, [title(&app, ids[4]), title(&app, ids[20])]);
    let system = &app.library.game(ids[4]).unwrap().system_id;
    assert_eq!(cards[0].note, app.library.system_name(system));
    drop(cards);
    let _ = app.view();

    // A card opens its game's page, still under the Collections tab.
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Nav(Direction::Right));
    let _ = app.update(Message::Activate);
    assert!(matches!(&app.screen, Screen::Browsing(route @ Route::Detail { rom_id, .. }) if *rom_id == ids[20] && route.tab() == Tab::Collections));

    // Taken out of favourites there: back on the page, the cursor is on the card that is left.
    let _ = app.toggle_favourite(ids[20]);
    let result = Ok(favourites_answer(vec![ids[4]]));
    let _ = app.update(Message::FavouriteChanged { tile: ids[20], adding: false, ids: vec![ids[20]], result });
    let _ = app.update(Message::Back);
    assert!(matches!(app.screen, Screen::Browsing(Route::Collections)));
    assert_eq!(app.collection_cards().len(), 1);
    assert_eq!(app.collections_page.focus.cards.index(), 0);
    let _ = app.view();

    // The last one out takes the chip with it, and the cursor to the kind now in its place.
    let _ = app.toggle_favourite(ids[4]);
    assert_eq!(app.collections_page.resolved.kinds(), [Kind::Yours, Kind::Genre]);
    assert_eq!(app.collections_page.focus.kind, 0);
    let _ = app.view();
}

#[test]
fn a_collection_made_on_romm_while_the_app_is_open_is_on_the_page_the_next_time_it_opens() {
    use crate::pages::collections::Kind;
    let (mut app, ids) = with_collections(30);
    let testing = Collection {
        id: 2,
        name: Some("Testing".into()),
        rom_count: 1,
        rom_ids: vec![ids[12]],
        is_favorite: false,
        is_virtual: false,
        is_smart: false,
    };
    let mut own = app.collections.clone();
    own.push(testing);
    let _ = app.update(Message::TabSelected(Tab::Collections));
    let edits = app.favourite_edits;
    let _ = app.update(Message::OwnCollectionsLoaded { edits, result: Ok((own.clone(), None)) });
    let yours: Vec<&str> = app.collections_page.resolved.of_kind(Kind::Yours).map(|c| c.name.as_str()).collect();
    assert_eq!(yours, ["Couch co-op", "Testing"]);
    assert!(app.shelves.iter().any(|s| s.title == "Testing"), "and on Home, as a shelf of its own");

    // Favourites made on RomM's web app come with them.
    own.push(favourites_answer(vec![ids[0]]));
    let _ = app.update(Message::OwnCollectionsLoaded { edits, result: Ok((own.clone(), None)) });
    assert!(app.favourites.contains(&ids[0]));
    assert_eq!(app.collections_page.resolved.favourites(), [ids[0]]);

    // An answer asked for before a heart was pressed here does not undo it.
    let _ = app.toggle_favourite(ids[1]);
    let _ = app.update(Message::OwnCollectionsLoaded { edits, result: Ok((own.clone(), None)) });
    assert!(app.favourites.contains(&ids[1]));
    assert_eq!(app.collections_page.resolved.favourites(), [ids[0], ids[1]]);

    // One that fails leaves the page as it was.
    let edits = app.favourite_edits;
    let _ = app.update(Message::OwnCollectionsLoaded { edits, result: Err("timed out".into()) });
    assert!(app.collections_page.resolved.get("manual:2").is_some());
    let _ = app.view();
}

#[test]
fn a_favourite_shows_at_once_and_goes_back_if_romm_says_no() {
    use crate::romm::models::Collection;
    use crate::ui::detail::Action;
    let (mut app, _) = App::new(Some(30));
    let game = app.library.all_games()[2].clone();
    let other = app.library.all_games()[5].clone();
    let _ = app.update(Message::OpenDetail(game.rom_id));
    app.banner = None;

    // In fixture mode there is no RomM to tell: the press is simply so, and says no reason why not.
    let _ = app.update(Message::DetailAction(Action::Favourite));
    assert!(app.favourites.contains(&game.rom_id));
    assert_eq!(app.banner, None, "favourites are written now, not explained away");
    let _ = app.view();
    let _ = app.update(Message::DetailAction(Action::Favourite));
    assert!(!app.favourites.contains(&game.rom_id), "and a second press takes it back out");

    // A press while RomM has the last one still in hand waits for it.
    app.favouriting.insert(game.rom_id);
    let _ = app.update(Message::DetailAction(Action::Favourite));
    assert!(!app.favourites.contains(&game.rom_id));

    // RomM refuses: back the way it was, and the banner says why.
    app.favourites.insert(game.rom_id);
    let _ = app.update(Message::FavouriteChanged { tile: game.rom_id, adding: true, ids: vec![game.rom_id], result: Err("HTTP 403".into()) });
    assert!(!app.favourites.contains(&game.rom_id));
    assert!(app.banner.as_deref().is_some_and(|b| b.contains("could not be added to favourites") && b.contains("HTTP 403")), "{:?}", app.banner);
    assert!(!app.favouriting.contains(&game.rom_id), "and the next press is free to go");

    // RomM agrees: its collection as it now is, with what another device favourited meanwhile.
    let collection = Collection {
        id: 9,
        name: Some("Favourites".into()),
        rom_count: 2,
        rom_ids: vec![game.rom_id, other.rom_id],
        is_favorite: true,
        is_virtual: false,
        is_smart: false,
    };
    let _ = app.update(Message::FavouriteChanged { tile: game.rom_id, adding: true, ids: vec![game.rom_id], result: Ok(collection) });
    assert!(app.favourites.contains(&game.rom_id) && app.favourites.contains(&other.rom_id));
    assert!(app.collections.iter().any(|c| c.is_favorite && c.id == 9), "kept, so the next press goes to it");
    let _ = app.view();
}

#[test]
fn a_failed_collections_refresh_keeps_the_ones_on_screen() {
    use crate::romm::models::VirtualCollection;
    let (mut app, _) = App::new(Some(30));
    let ids: Vec<i64> = app.library.all_games()[..3].iter().map(|g| g.rom_id).collect();
    let genre = VirtualCollection { id: "genre-action".into(), name: Some("Action".into()), kind: "genre".into(), rom_ids: ids };
    let _ = app.update(Message::CollectionsLoaded(Ok((Vec::new(), vec![genre]))));
    let kinds = app.collections_page.resolved.kinds().len();
    assert!(kinds > 0, "the genre is a kind on the page");

    // The refresh after a sync fails: what was there stays, rather than an error in its place.
    let _ = app.update(Message::CollectionsLoaded(Err("timed out".into())));
    assert!(matches!(app.collections_page.sources, Some(Ok(_))));
    assert_eq!(app.collections_page.resolved.kinds().len(), kinds);

    // With nothing to show, the page says why.
    let (mut fresh, _) = App::new(Some(30));
    let _ = fresh.update(Message::CollectionsLoaded(Err("timed out".into())));
    assert!(matches!(fresh.collections_page.sources, Some(Err(_))));
}
