//! The window's size and scale, and its banner.

use super::*;

/// A window's size as iced 0.14 reports it: the physical size over the system's scale *and* over
/// the scale the app last handed iced — asked for here, the way iced asks at the end of an update.
fn reported(app: &App, physical: (f32, f32), system: f32) -> Message {
    let applied = app.scale_factor();
    Message::Resized(physical.0 / (system * applied), physical.1 / (system * applied))
}

#[test]
fn filling_the_screen_fits_the_design_whatever_scale_the_system_reports() {
    let (mut app, _) = App::new(Some(12));
    let _ = app.set_ui_scale(crate::theme::ui_scale::DEFAULT);
    app.set_fullscreen(true);
    let units = |app: &App| (app.window.content_width.round(), app.window.content_height.round());
    // How big the page is drawn: the system's scale times this app's.
    let drawn = |app: &App, system: f32| system * app.scale_factor();

    // A Deck in Game Mode: its 1280x800 panel, at a system scale of 2. The page it was designed for.
    let _ = app.update(reported(&app, (1280.0, 800.0), 2.0));
    assert_eq!(units(&app), (1280.0, 800.0));
    assert!((drawn(&app, 2.0) - 1.0).abs() < 1e-3, "drawn at {}", drawn(&app, 2.0));
    // And it stays there however often the screen says so. Fitted against iced's sizes as they
    // came, each report was divided by the scale the last one set, and the page swung between 87%
    // and twice its size with every resize.
    for _ in 0..5 {
        let _ = app.update(reported(&app, (1280.0, 800.0), 2.0));
        assert_eq!(units(&app), (1280.0, 800.0));
    }

    // A 4K TV at a system scale of 1: the same 800 units of height a little wider, drawn 2.7 times
    // over — the Deck's page at the TV's size.
    let _ = app.update(reported(&app, (3840.0, 2160.0), 1.0));
    assert_eq!(units(&app), (1422.0, 800.0));
    assert!((drawn(&app, 1.0) - 2.7).abs() < 1e-3, "drawn at {}", drawn(&app, 1.0));
    let _ = app.update(reported(&app, (3840.0, 2160.0), 1.0));
    assert_eq!(units(&app), (1422.0, 800.0), "steady on the next report too");

    // A larger step is larger type on the same screen, not a window resized under the screen.
    let _ = app.set_ui_scale(1.5);
    let _ = app.update(reported(&app, (3840.0, 2160.0), 1.0));
    assert_eq!(app.window.content_height.round(), (800.0 * crate::theme::ui_scale::DEFAULT / 1.5_f32).round());
    // A window of its own is sized to the design, and the UI scale alone scales it.
    app.set_fullscreen(false);
    assert!((app.scale_factor() - 1.5).abs() < 1e-4);
}

#[test]
fn a_size_reported_under_an_old_scale_is_asked_again_rather_than_kept() {
    let (mut app, _) = App::new(Some(12));
    app.set_fullscreen(true);
    // Two reports of a Deck's panel, both taken under the scale the window opened at — the size
    // asked for at launch and the screen's own resize — and read one update apart.
    let first = reported(&app, (1280.0, 800.0), 2.0);
    let second = reported(&app, (1280.0, 800.0), 2.0);
    let _ = app.update(first);
    let _ = app.scale_factor(); // iced applies the new scale at the end of the update
    let _ = app.update(second); // and the second is read under it: wrong, for now
    // The scale moved, so the size is asked again; the answers settle it.
    for _ in 0..3 {
        let _ = app.update(reported(&app, (1280.0, 800.0), 2.0));
    }
    assert_eq!((app.window.content_width.round(), app.window.content_height.round()), (1280.0, 800.0));
    assert!((2.0 * app.scale_factor() - 1.0).abs() < 1e-3);
}

#[test]
fn a_banner_goes_by_itself_once_it_has_been_up_long_enough() {
    use crate::input::gamepad::Pad;
    use std::time::Instant;
    let (mut app, _) = App::new(Some(60));
    app.say("Something to read.".into());
    let _ = app.update(Message::BannerTick);
    assert!(app.banner.is_some(), "not yet");
    app.banner_since = Some(Instant::now() - BANNER_LASTS);
    let _ = app.update(Message::BannerTick);
    assert_eq!(app.banner, None);

    // The same words said again are up for as long again.
    app.say("Something to read.".into());
    app.banner_since = Some(Instant::now() - BANNER_LASTS / 2);
    app.say("Something to read.".into());
    app.banner_since = app.banner_since.map(|since| since - BANNER_LASTS / 2);
    let _ = app.update(Message::BannerTick);
    assert!(app.banner.is_some(), "its time started over");

    // One set without `say` has its time start at the first look.
    app.banner = Some("Set by hand.".into());
    app.banner_since = None;
    let _ = app.update(Message::BannerTick);
    assert!(app.banner.is_some() && app.banner_since.is_some());

    // Going with the pad's cursor on its Dismiss leaves the cursor on the bar.
    let _ = app.update(Message::TabSelected(crate::ui::tab_bar::Tab::Settings));
    let _ = app.update(Message::Pad(Pad::Nav(Direction::Up)));
    let _ = app.update(Message::Pad(Pad::Nav(Direction::Up)));
    assert_eq!(app.chrome, Some(Chrome::Banner));
    app.banner_since = Some(Instant::now() - BANNER_LASTS);
    let _ = app.update(Message::BannerTick);
    assert_eq!((app.banner.as_deref(), app.chrome), (None, Some(Chrome::Tabs)));
}

#[test]
fn the_banners_dismiss_hides_it_without_leaving_the_page() {
    let (mut app, _) = App::new(Some(60));
    let rom_id = app.library.all_games()[0].rom_id;
    let _ = app.update(Message::OpenDetail(rom_id));
    app.banner = Some("Something to read.".into());
    let _ = app.update(Message::DismissBanner);
    assert_eq!(app.banner, None);
    assert!(matches!(&app.screen, Screen::Browsing(Route::Detail { rom_id: open, .. }) if *open == rom_id), "still on the game");
    // On a detail page scrolled down, Up reads back up the page before it reaches the bar.
    let _ = app.update(Message::DetailScrolled(320.0));
    assert!(app.update(Message::Nav(Direction::Up)).units() > 0);
    assert_eq!(app.chrome, None);
    let _ = app.update(Message::DetailScrolled(0.0));
    let _ = app.update(Message::Nav(Direction::Up));
    assert_eq!(app.chrome, Some(Chrome::Tabs));
}

#[test]
fn a_ui_scale_change_keeps_the_layout_the_size_it_was_once_the_window_follows() {
    let (mut app, _) = App::new(Some(60));
    app.settings.ui_scale = 1.15;
    // A window of its own at the design: 1280x800 layout units at 1.15, on a system scale of 1.
    let _ = app.update(reported(&app, (1280.0 * 1.15, 800.0 * 1.15), 1.0));
    assert!((app.window.content_width - 1280.0).abs() < 0.01, "{}", app.window.content_width);
    let _ = app.update(Message::TabSelected(Tab::Settings));

    let _ = app.update(Message::SettingsPick(SettingRow::UiScale, 3));
    assert_eq!(app.settings.ui_scale, 1.5);
    // Until the window grows, the layout is what the old window holds at the new scale — and
    // on a window that cannot grow, that is all it will ever hold.
    assert!((app.window.content_width - 1280.0 * 1.15 / 1.5).abs() < 0.01);

    // The resize lands: iced made the window 1280x800 layout units at the new scale.
    let _ = app.update(reported(&app, (1280.0 * 1.5, 800.0 * 1.5), 1.0));
    assert!((app.window.content_width - 1280.0).abs() < 0.01);
    assert!((app.window.content_height - 800.0).abs() < 0.01);
}
