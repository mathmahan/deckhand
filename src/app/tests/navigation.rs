//! Getting about: the pad, the keys, the tabs and the grid.

use super::*;

#[test]
fn the_pad_drives_the_app_except_while_a_game_has_it() {
    use crate::input::gamepad::Pad;
    let mut app = paired_fixtures(12);
    let _ = app.update(Message::Pad(Pad::Start));
    assert!(matches!(app.screen, Screen::Browsing(Route::Settings)));
    let _ = app.update(Message::Pad(Pad::Search));
    assert!(matches!(app.screen, Screen::Browsing(Route::Search { .. })));
    let _ = app.update(Message::Pad(Pad::Confirm));
    assert_eq!(app.search_focus.query, "q", "A types the key under the cursor");
    let _ = app.update(Message::Pad(Pad::Erase));
    assert_eq!(app.search_focus.query, "");
    let _ = app.update(Message::Pad(Pad::Back));
    assert!(matches!(app.screen, Screen::Browsing(Route::Settings)));

    app.playback.rom_id = Some(1);
    let _ = app.update(Message::Pad(Pad::Select));
    assert!(matches!(app.screen, Screen::Browsing(Route::Settings)), "the game's buttons are not the app's");
}

#[test]
fn the_system_list_opens_what_its_cursor_is_on_and_gives_back_the_grid_it_left() {
    use crate::pages::focus::BrowseZone;
    let (mut app, _) = App::new(Some(60));
    let _ = app.update(Message::TabSelected(Tab::Browse));
    let open = |app: &App| match &app.screen {
        Screen::Browsing(Route::Browse { scope: Scope::System(system) }) => system.clone(),
        _ => panic!("not on Browse"),
    };
    let first = open(&app);
    let first_index = app.library.systems.iter().position(|s| s.id == first).unwrap();

    // Down a row, then off its left edge into the list.
    let _ = app.update(Message::Nav(Direction::Down));
    let tile = app.browse.focus.index();
    let _ = app.update(Message::Nav(Direction::Left));
    assert_eq!(app.browse.focus.zone(), BrowseZone::SystemList);
    assert_eq!(app.browse.focus.system, first_index, "the list opens on the system you are in");
    let _ = app.view();

    // Right straight back undoes it: same system, same tile, not reopened at the top.
    let _ = app.update(Message::Nav(Direction::Right));
    assert_eq!(app.browse.focus.zone(), BrowseZone::Grid);
    assert_eq!(app.browse.focus.index(), tile);
    assert_eq!(open(&app), first);

    // Walking the list moves only its cursor; Enter opens the system it is on.
    let _ = app.update(Message::Nav(Direction::Left));
    let _ = app.update(Message::Nav(Direction::Down));
    assert_eq!(open(&app), first, "walking the list opens nothing");
    let _ = app.update(Message::Activate);
    assert_eq!(open(&app), app.library.systems[first_index + 1].id);
    assert_eq!(app.browse.focus.zone(), BrowseZone::Grid, "and lands in its grid");
}

#[test]
fn a_hover_is_only_cleared_by_leaving_the_card_it_is_on() {
    let (mut app, _) = App::new(Some(60));
    let _ = app.update(Message::TabSelected(Tab::Browse));
    let (a, b) = (Cursor::BrowseTile(0), Cursor::BrowseTile(1));
    let _ = app.update(Message::Hovered(a));
    // Straight from one card to the next: the new card's enter can land before the old exit.
    let _ = app.update(Message::Hovered(b));
    let _ = app.update(Message::Unhovered(a));
    assert_eq!(app.hovered, Some(b));
    let _ = app.view();

    let _ = app.update(Message::Unhovered(b));
    assert_eq!(app.hovered, None);
}

#[test]
fn changing_page_drops_the_hover_rather_than_lighting_whatever_sits_there_next() {
    let (mut app, _) = App::new(Some(60));
    let _ = app.update(Message::Hovered(Cursor::HomeCard(0, 2)));
    let _ = app.view();
    let _ = app.update(Message::TabSelected(Tab::Browse));
    assert_eq!(app.hovered, None);
}

#[test]
fn every_scroll_changes_the_background_by_less_than_a_display_can_show() {
    // A background unchanged across a scroll is what drops tiny-skia back to drawing the frame
    // in pieces — see `App::style`. One changed by a visible amount would flicker.
    let (mut app, _) = App::new(Some(60));
    let theme = app.theme();
    let mut last = app.style(&theme).background_color;
    for message in [Message::Scrolled, Message::GridScrolled(40.0)].into_iter().cycle().take(128) {
        let _ = app.update(message);
        let now = app.style(&theme).background_color;
        assert_ne!(now, last, "a scroll left the background as it was");
        assert_eq!(now.into_rgba8(), theme::BACKGROUND.into_rgba8());
        last = now;
    }
}

#[test]
fn a_cursor_step_leaves_the_grid_to_the_layout_but_a_letter_still_goes_to_the_top() {
    let (mut app, _) = App::new(Some(60));
    let _ = app.update(Message::TabSelected(Tab::Browse));
    assert_eq!(app.browse.focus.zone(), crate::pages::focus::BrowseZone::Grid);

    // A step no longer pins its row to the top. Whether the page moves at all is measured
    // against the real viewport, which only the runtime has, so the mirror waits for that.
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Nav(Direction::Down));
    assert_eq!(app.browse.grid_scroll, 0.0);

    // A letter is a jump to a heading, and still puts its row at the top.
    let Screen::Browsing(Route::Browse { scope }) = &app.screen else { panic!("on Browse") };
    let (spec, packing) = app.layout(scope);
    let target = packing.rows()[3].start;
    let _ = app.update(Message::JumpToLetter(target));
    assert_eq!(app.browse.grid_scroll, crate::ui::browse::row_top(&spec, 3));
}

#[test]
fn every_destination_is_reached_with_the_shoulders_and_with_the_d_pad_alone() {
    use crate::input::gamepad::Pad;
    let (mut app, _) = App::new(Some(60));
    let tab = |app: &App| match &app.screen {
        Screen::Browsing(route) => route.tab(),
        _ => panic!("not browsing"),
    };
    // The shoulders walk all seven, wrapping: the header's icons in their order, the cloud among them.
    let mut seen = vec![tab(&app)];
    for _ in 0..7 {
        let _ = app.update(Message::Pad(Pad::NextTab));
        seen.push(tab(&app));
    }
    assert_eq!(seen, [Tab::Home, Tab::Browse, Tab::Collections, Tab::Search, Tab::Downloads, Tab::Sync, Tab::Settings, Tab::Home]);
    let _ = app.update(Message::Pad(Pad::PrevTab));
    assert_eq!(tab(&app), Tab::Settings);

    // The d-pad: up off the top of a page is the tab bar; along it, each destination opens.
    app.banner = None;
    let _ = app.update(Message::TabSelected(Tab::Home));
    for _ in 0..12 {
        let _ = app.update(Message::Pad(Pad::Nav(Direction::Up)));
    }
    assert_eq!(app.chrome, Some(Chrome::Tabs), "up off the top of Home is the bar");
    for _ in 0..6 {
        let _ = app.update(Message::Pad(Pad::Nav(Direction::Right)));
    }
    assert_eq!(tab(&app), Tab::Settings, "Downloads, the save sync page and Settings are on the way");
    assert_eq!(app.chrome, Some(Chrome::Tabs), "the cursor stays on the bar while walking it");
    let _ = app.view();
    let _ = app.update(Message::Pad(Pad::Nav(Direction::Down)));
    assert_eq!(app.chrome, None, "down is into the page");
    assert_eq!(app.settings_page.focus.row(), SettingRow::ServerAddress);
    let _ = app.update(Message::Pad(Pad::Nav(Direction::Up)));
    assert_eq!(app.chrome, Some(Chrome::Tabs), "and up from its first row is the bar again");
    let _ = app.update(Message::Pad(Pad::Back));
    assert_eq!(app.chrome, None, "B goes back down into the page");

    // The banner's Dismiss is above the bar, and dismisses — nothing else.
    app.banner = Some("Something to read.".into());
    let _ = app.update(Message::Pad(Pad::Nav(Direction::Up)));
    let _ = app.update(Message::Pad(Pad::Nav(Direction::Up)));
    assert_eq!(app.chrome, Some(Chrome::Banner));
    let _ = app.view();
    let _ = app.update(Message::Pad(Pad::Confirm));
    assert_eq!(app.banner, None);
    assert_eq!(app.chrome, Some(Chrome::Tabs), "back on the bar");
    assert_eq!(tab(&app), Tab::Settings, "still where it was");
}

#[test]
fn up_from_anywhere_on_browse_reaches_the_bar_with_the_pointer_resting_on_a_tile() {
    use crate::input::gamepad::Pad;
    // Random walks over Browse — the grid, the chips, the system list, the rail, filters, other
    // systems — each followed by Up until the bar. A pointer resting on the grid makes a tile
    // report it entering after every press, as the page is rebuilt under it; that once pulled
    // the cursor straight back off the bar, so it is in every walk.
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for round in 0..150 {
        let (mut app, _) = App::new(Some(60));
        app.banner = None;
        let _ = app.update(Message::TabSelected(Tab::Browse));
        let mut walk = Vec::new();
        let resting = Message::Hovered(Cursor::BrowseTile(next(8) as usize));
        for _ in 0..(5 + next(40)) {
            let pad = match next(9) {
                0 => Pad::Nav(Direction::Up),
                1 | 2 => Pad::Nav(Direction::Down),
                3 | 4 => Pad::Nav(Direction::Left),
                5 | 6 => Pad::Nav(Direction::Right),
                7 => Pad::NextSystem,
                _ => Pad::Confirm,
            };
            walk.push(format!("{pad:?}"));
            let _ = app.update(Message::Pad(pad));
            let _ = app.update(resting.clone());
            if !matches!(app.screen, Screen::Browsing(Route::Browse { .. })) || app.chrome.is_some() {
                break;
            }
        }
        if !matches!(app.screen, Screen::Browsing(Route::Browse { .. })) || app.chrome.is_some() {
            continue;
        }
        for _ in 0..100 {
            let _ = app.update(Message::Pad(Pad::Nav(Direction::Up)));
            let _ = app.update(resting.clone());
            if app.chrome.is_some() {
                break;
            }
        }
        assert_eq!(app.chrome, Some(Chrome::Tabs), "round {round}: stuck on the page after {walk:?}: {:?}", app.browse.focus);
        let _ = app.update(Message::PointerUsed);
        assert_eq!(app.chrome, None, "the mouse in use is the page in use");
    }
}

#[test]
fn browse_follows_its_filter_the_favourites_and_a_play_without_rebuilding_every_frame() {
    use crate::pages::view_model::{Filter, Sort};
    let (mut app, _) = App::new(Some(30));
    let id = app.library.systems[0].id.clone();
    let scope = Scope::System(id.clone());
    let _ = app.update(Message::OpenSystem(id.clone()));
    let all = app.scope_view(&scope).0.len();
    assert_eq!(app.chip_counts(&scope).all, all);

    let _ = app.update(Message::FilterSelected(Filter::Favourites));
    let before = app.chip_counts(&scope).favourites;
    let first = app.library.games_for(&id)[0].rom_id;
    app.favourites.insert(first);
    assert_eq!(app.chip_counts(&scope).favourites, before + 1, "a new favourite is counted");
    assert!(app.scope_view(&scope).0.position_of(first).is_some(), "and shown");

    let _ = app.update(Message::FilterSelected(Filter::All));
    let _ = app.update(Message::SortSelected(Sort::Played));
    let last = app.library.games_for(&id).last().unwrap().rom_id;
    Arc::make_mut(&mut app.library).mark_played(last, "2099-01-01T00:00:00Z".into());
    assert_eq!(app.scope_view(&scope).0.games[0].rom_id, last, "a game just played leads the played sort");
    assert_eq!(app.scope_view(&scope).0.len(), all);
}
