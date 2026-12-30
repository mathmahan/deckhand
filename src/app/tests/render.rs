//! Pages drawn headlessly to PNGs, for a person to look at — not asserted on, so ignored by
//! default. `DECKHAND_SNAPSHOTS=<dir> cargo test render_ -- --ignored` writes them there.

use super::*;
use crate::pages::saves::{Level, SavesFocus};
use crate::sync::game_saves::{GameChannels, History};
use crate::romm::models::{Channel, Snapshot};

/// One moment of a playthrough, as RomM describes it.
fn moment(id: i64, iso: &str, shot: bool, states: usize, device: &str, bytes: i64) -> Snapshot {
    let bank: serde_json::Map<String, serde_json::Value> = (0..states)
        .map(|slot| {
            (slot.to_string(), serde_json::json!({ "id": id * 10 + slot as i64, "file_size_bytes": 1_200_000 }))
        })
        .collect();
    let mut json = serde_json::json!({
        "id": id, "kind": "channel", "channel_id": CHANNEL, "emulator": "snes9x",
        "created_at": iso, "device": { "id": device, "name": device },
        "save": { "id": id, "file_size_bytes": bytes, "content_hash": "a".repeat(32) },
        "states": { "snes9x": bank },
    });
    if shot {
        json["thumbnail"] = serde_json::json!({ "download_path": format!("/api/raw/assets/screenshots/{id}.png") });
    }
    serde_json::from_value(json).unwrap()
}

const CHANNEL: &str = "01a26600-0000-7000-8000-00000000000a";

/// A stand-in screenshot: a diagonal wash in the given hue, with a band across it, so a
/// thumbnail and its preview read as the same picture.
fn picture(hue: [u8; 3]) -> iced::widget::image::Handle {
    picture_sized(320, 240, hue)
}

fn picture_sized(w: u32, h: u32, hue: [u8; 3]) -> iced::widget::image::Handle {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let t = (x + y) as f32 / (w + h) as f32;
            let band = (y as f32 / h as f32 - 0.6).abs() < 0.08;
            for c in hue {
                let v = if band { 235.0 } else { c as f32 * (0.35 + 0.65 * t) };
                rgba.push(v as u8);
            }
            rgba.push(255);
        }
    }
    iced::widget::image::Handle::from_rgba(w, h, rgba)
}

fn snapshot(app: &App, name: &str) {
    snapshot_sized(app, name, (1280.0, 800.0));
}

/// [`snapshot`] in a window of another size — a page the render cannot scroll, drawn tall
/// enough to show all of it.
fn snapshot_sized(app: &App, name: &str, size: (f32, f32)) {
    let dir = std::env::var("DECKHAND_SNAPSHOTS").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let path = dir.join(format!("{name}.png"));
    let fonts = crate::theme::FONT_FACES.iter().chain([&iced_fonts::LUCIDE_FONT_BYTES]).map(|f| std::borrow::Cow::Borrowed(*f)).collect();
    let settings = iced::Settings { fonts, default_font: crate::theme::REGULAR, ..Default::default() };
    let theme = app.theme();
    let mut ui = iced_test::Simulator::with_size(settings, size, app.view());
    // A picture over 2 MiB goes up to the GPU on a worker of iced's own and is drawn from the
    // frame after — the spotlight's, at the panel density these are drawn at. So the frame kept
    // is the second, as a window would show it once the worker asked for a redraw.
    let _ = ui.snapshot(&theme);
    std::thread::sleep(std::time::Duration::from_millis(250));
    let shot = ui.snapshot(&theme).expect("a headless frame");
    // Written fresh each time: `matches_image` only writes when there is no file yet.
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(&format!("{name}-")) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    shot.matches_image(&path).expect("the PNG is written");
}

fn with_saves() -> (App, Game) {
    let mut app = paired_fixtures(30);
    let game = app.library.all_games()[3].clone();
    let snapshots = [
        moment(21, "2026-09-30T21:14:00Z", true, 3, "Steam Deck", 8_192),
        moment(20, "2026-09-30T20:02:11Z", true, 2, "Steam Deck", 8_192),
        moment(19, "2026-09-28T18:40:02Z", true, 2, "Living room PC", 8_192),
        moment(18, "2026-09-21T09:12:45Z", false, 1, "Living room PC", 8_192),
    ];

    let host = app.host().to_string();
    for (snapshot, hue) in snapshots.iter().zip([[90, 140, 220], [220, 120, 70], [80, 190, 120], [0, 0, 0]]) {
        if let Some(url) = crate::ui::saves::screenshot_url(snapshot.thumbnail.as_ref(), &host) {
            let meta = covers::CoverMeta { ratio: 4.0 / 3.0, dominant: Color::BLACK };
            app.covers.insert(url, covers::Cover::Ready(picture(hue), meta));
        }
    }
    // The newest is this device's, and one other device plays from an older one.
    let mut newest = snapshots[0].clone();
    newest.is_pinned = true;
    newest.pin_count = 2;
    newest.held_by = serde_json::from_value(serde_json::json!([{ "device": { "id": "deck", "name": "Steam Deck" } }])).unwrap();
    // `Snapshot` only decodes, so the current is put on after rather than into the JSON.
    let channel = |id: &str, label: &str, moved: &str, count: i64, current: Snapshot| -> Channel {
        let mut channel: Channel = serde_json::from_value(serde_json::json!({
            "id": id, "label": label, "is_own": true, "updated_at": moved, "created_at": "2026-09-01T10:00:00Z",
            "snapshot_count": count, "current_snapshot_id": current.id,
        }))
        .unwrap();
        channel.current = Some(current);
        channel
    };
    let channels = vec![
        channel(CHANNEL, "default", "2026-09-30T21:14:00Z", 4, newest.clone()),
        channel("01a26600-0000-7000-8000-00000000000b", "Second run", "2026-09-12T18:00:00Z", 2, snapshots[3].clone()),
    ];
    let mut history = vec![newest];
    history.extend(snapshots[1..].iter().cloned());
    app.saves.set_channels(
        game.rom_id,
        Ok(Arc::new(GameChannels {
            channels,
            device_id: Some("deck".into()),
            on_this_device: Some(CHANNEL.to_string()),
            ..Default::default()
        })),
    );
    app.saves.add_history(CHANNEL.to_string(), Ok(Arc::new(History { snapshots: history, more: false })));
    (app, game)
}

#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_saves_page() {
    let (mut app, game) = with_saves();
    app.banner = None;
    // A screenshot of the game's behind the page, as its game page draws it.
    let shot = format!("{}/assets/screenshots/behind.png", app.host());
    let mut games = app.library.all_games().to_vec();
    for each in games.iter_mut().filter(|g| g.rom_id == game.rom_id) {
        each.screenshots = vec![shot.clone()];
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    let png = {
        let iced::widget::image::Handle::Rgba { width, height, pixels, .. } = picture_sized(512, 448, [160, 90, 200]) else { unreachable!() };
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(width, height, pixels.to_vec()).unwrap().write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    };
    let (w, h) = crate::ui::home::PICTURE;
    for (kind, target) in [
        (covers::Kind::Spotlight, covers::Target { height_px: (crate::ui::detail::PICTURE_ENDS + 70.0).min(h), box_ratio: Some(w / h) }),
        (covers::Kind::Ambient, covers::Target::tall(40.0)),
    ] {
        let (handle, meta) = covers::prepare(&png, target, kind).unwrap();
        app.covers.insert(covers::key(&shot, kind), covers::Cover::Ready(handle, meta));
    }
    let detail = Route::Detail { rom_id: game.rom_id, from: Box::new(Route::Home) };
    app.screen = Screen::Browsing(Route::Saves { rom_id: game.rom_id, from: Box::new(detail) });
    app.follow_spotlight();
    app.backdrop = settled(std::mem::take(&mut app.backdrop));
    app.saves.focus = SavesFocus::opening();
    // Both levels: the game's playthroughs, then one playthrough's history.
    snapshot(&app, "saves-channels");
    // On the other playthrough, where X means move to it — it is hidden on the one this device
    // is on, which is where the cursor starts.
    let _ = app.update(Message::Nav(Direction::Down));
    snapshot(&app, "saves-channel-to-move-to");
    app.saves.focus = SavesFocus::opening();
    app.saves.focus.enter();
    assert_eq!(app.saves.focus.level, Level::History);
    let _ = app.update(Message::Nav(Direction::Down));
    snapshot(&app, "saves-history");

    // And the question every new playthrough is asked, over the game page it is started from —
    // which only a game on this device has.
    app.downloads.enqueue(QueueItem {
        rom_id: game.rom_id,
        title: game.title.clone(),
        system_id: game.system_id.clone(),
        ..Default::default()
    });
    app.downloads.start_next();
    app.downloads.finish(game.rom_id, Ok(installed(game.rom_id, &game.title, 1024)));
    app.screen = Screen::Browsing(Route::Detail { rom_id: game.rom_id, from: Box::new(Route::Home) });
    let _ = app.update(Message::DetailAction(crate::ui::detail::Action::NewPlaythrough));
    snapshot(&app, "saves-name-playthrough");
    app.entry.as_mut().expect("asks what to call it").entry.text = "Second time through".into();
    let _ = app.finish_entry();
    snapshot(&app, "saves-how-it-starts");
}

#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_collections() {
    let (mut app, ids) = with_collections(30);
    // Stand-in covers, one hue per game, so the cards show what they would.
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    for (i, game) in games.iter_mut().enumerate() {
        game.cover_url = Some(format!("http://127.0.0.1:1/cover/{i}.png"));
        game.rating = Some((i % 5) as f32);
    }
    let hues = [[90, 140, 220], [220, 120, 70], [80, 190, 120], [190, 90, 200], [220, 200, 80]];
    for (i, game) in games.iter().enumerate() {
        let meta = covers::CoverMeta { ratio: 0.71, dominant: Color::BLACK };
        app.covers.insert(game.cover_url.clone().unwrap(), covers::Cover::Ready(picture(hues[i % hues.len()]), meta));
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.rebuild_collections();
    let _ = ids;
    let _ = app.update(Message::TabSelected(Tab::Collections));
    let _ = app.update(Message::Nav(Direction::Up));
    let _ = app.update(Message::Nav(Direction::Right));
    let _ = app.update(Message::Nav(Direction::Down));
    snapshot(&app, "collections");
    let _ = app.update(Message::Activate);
    snapshot(&app, "collection-grid");
}

/// A collection mixing two systems' cover shapes — PSP's tall boxes and PS1's wide jewel
/// cases — which is the grid where a cover of the other shape has to stay inside its tile.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_mixed_grid() {
    use crate::romm::models::VirtualCollection;
    let mut app = paired_fixtures(60);
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    let pick = |system: &str, n: usize, games: &[Game]| -> Vec<i64> {
        games.iter().filter(|g| g.system_id == system).take(n).map(|g| g.rom_id).collect()
    };
    let ids: Vec<i64> = pick("psp", 3, &games).into_iter().chain(pick("psx", 2, &games)).collect();
    let hues = [[90, 140, 220], [220, 120, 70], [80, 190, 120], [190, 90, 200], [220, 200, 80]];
    for (i, id) in ids.iter().enumerate() {
        let game = games.iter_mut().find(|g| g.rom_id == *id).unwrap();
        let url = format!("http://127.0.0.1:1/cover/{id}.png");
        game.cover_url = Some(url.clone());
        let (w, h, ratio) = if game.system_id == "psx" { (464, 400, 1.16) } else { (268, 400, 0.67) };
        let meta = covers::CoverMeta { ratio, dominant: Color::BLACK };
        app.covers.insert(url, covers::Cover::Ready(picture_sized(w, h, hues[i % hues.len()]), meta));
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.collections_page.sources = Some(Ok((
        Vec::new(),
        vec![VirtualCollection { id: "f-1".into(), name: Some("Sky Duel".into()), kind: "franchise".into(), rom_ids: ids }],
    )));
    app.rebuild_collections();
    let _ = app.update(Message::OpenCollection("virtual:f-1".into()));
    snapshot(&app, "mixed-grid");
}

/// Home's spotlight over a stand-in screenshot — the picture faded into the page, the light it
/// casts, and the shelves under it — then the same with the cursor up on its buttons, and a
/// game with no screenshot, whose cover stands in.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_home_spotlight() {
    let mut app = paired_fixtures(30);
    let shot = format!("{}/assets/romm/resources/roms/1/1/screenshots/0.jpg", app.host());
    let mut games = app.library.all_games().to_vec();
    let first = app.shelves[0].games[0].rom_id;
    let second = app.shelves[0].games[1].rom_id;
    for game in &mut games {
        if game.rom_id == first {
            game.screenshots = vec![shot.clone()];
            game.achievements = 40;
        }
        if game.rom_id == second {
            game.cover_url = Some(format!("{}/assets/cover.png", app.host()));
        }
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.rebuild_shelves();
    let bytes = {
        let iced::widget::image::Handle::Rgba { width, height, pixels, .. } = picture_sized(320, 240, [70, 130, 210]) else { unreachable!() };
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(width, height, pixels.to_vec()).unwrap().write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    };
    for (kind, target) in [
        (covers::Kind::Spotlight, covers::Target { height_px: crate::ui::home::PICTURE.1, box_ratio: Some(crate::ui::home::PICTURE.0 / crate::ui::home::PICTURE.1) }),
        (covers::Kind::Ambient, covers::Target::tall(40.0)),
    ] {
        let (handle, meta) = covers::prepare(&bytes, target, kind).unwrap();
        app.covers.insert(covers::key(&shot, kind), covers::Cover::Ready(handle, meta));
    }
    let cover = format!("{}/assets/cover.png", app.host());
    for (kind, target) in [(covers::Kind::Feature, covers::Target::tall(crate::ui::home::CARD_H)), (covers::Kind::Ambient, covers::Target::tall(40.0)), (covers::Kind::Art, covers::Target::tall(crate::ui::home::COVER_H))] {
        let art = picture_sized(300, 420, [200, 90, 60]);
        let iced::widget::image::Handle::Rgba { width, height, pixels, .. } = art else { unreachable!() };
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(width, height, pixels.to_vec()).unwrap().write_to(&mut png, image::ImageFormat::Png).unwrap();
        let (handle, meta) = covers::prepare(png.get_ref(), target, kind).unwrap();
        app.covers.insert(covers::key(&cover, kind), covers::Cover::Ready(handle, meta));
    }
    app.backdrop = Default::default();
    app.follow_spotlight();
    app.backdrop = settled(app.backdrop);
    app.screen = Screen::Browsing(Route::Home);
    snapshot(&app, "home-spotlight");

    let _ = app.update(Message::Nav(Direction::Up));
    app.fade = Default::default();
    snapshot(&app, "home-buttons");

    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Nav(Direction::Right));
    app.fade = Default::default();
    app.backdrop = settled(std::mem::take(&mut app.backdrop));
    snapshot(&app, "home-cover");

    // A desktop window too short for all of it: the description and the facts make way.
    let _ = app.update(Message::Nav(Direction::Left));
    app.fade = Default::default();
    app.backdrop = settled(std::mem::take(&mut app.backdrop));
    app.window.content_height = 600.0;
    app.banner = None;
    snapshot_sized(&app, "home-compact", (1280.0, 600.0));
}

/// RomM's picks on Home, with the cursor on one, and the games like one on its page — with the
/// cursor there too, and in a window too short for the Library's spotlight, its random button.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_suggestions() {
    let mut app = paired_fixtures(60);
    app.banner = None;
    let host = app.host().to_string();
    let mut games = app.library.all_games().to_vec();
    let hues = [[90, 140, 220], [220, 120, 70], [80, 190, 120], [190, 90, 200], [220, 200, 80]];
    for (i, game) in games.iter_mut().enumerate().filter(|(i, _)| i % 7 != 0) {
        let url = format!("{host}/cover/{}.png", game.rom_id);
        let ratio = [0.72, 1.37, 1.0][i % 3];
        app.covers.insert(url.clone(), covers::Cover::Ready(picture_sized((300.0 * ratio) as u32, 300, hues[i % hues.len()]), covers::CoverMeta { ratio, dominant: Color::BLACK }));
        game.cover_url = Some(url);
    }
    let ids: Vec<i64> = games.iter().map(|g| g.rom_id).collect();
    let seed = games[20].clone();
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.downloads.finish(ids[9], Ok(installed(ids[9], "Here", 1 << 20)));
    let _ = app.update(Message::ForYouLoaded(Ok(picks(&ids[7..19].iter().map(|id| (*id, Some((seed.rom_id, "")))).collect::<Vec<_>>()))));
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Nav(Direction::Down));
    assert!(app.picked_because().is_some());
    app.fade = Default::default();
    app.glide.jump(app.focus.shelf_pos());
    snapshot(&app, "for-you");

    let _ = app.update(Message::OpenDetail(ids[1]));
    let _ = app.update(Message::SimilarLoaded(ids[1], Ok(ids[7..19].to_vec())));
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Nav(Direction::Right));
    snapshot(&app, "similar");

    let _ = app.update(Message::OpenSystem("snes".into()));
    app.window.content_height = 600.0;
    snapshot_sized(&app, "library-short", (1280.0, 600.0));
}

/// The Library in Home's look: the spotlight over a stand-in screenshot, the system list on its
/// panel, the pills and the grid — then with the cursor in the list, and up on the pills.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_library() {
    let mut app = paired_fixtures(90);
    app.banner = None;
    let host = app.host().to_string();
    let mut games = app.library.all_games().to_vec();
    let hues = [[90, 140, 220], [220, 120, 70], [80, 190, 120], [190, 90, 200], [220, 200, 80]];
    for (i, game) in games.iter_mut().enumerate() {
        let url = format!("{host}/cover/{}.png", game.rom_id);
        let ratio = app.library.cover_ratio(&game.system_id);
        let meta = covers::CoverMeta { ratio, dominant: Color::BLACK };
        app.covers.insert(url.clone(), covers::Cover::Ready(picture_sized((300.0 * ratio) as u32, 300, hues[i % hues.len()]), meta));
        game.cover_url = Some(url);
        game.screenshots = vec![format!("{host}/shot/{}.jpg", game.rom_id)];
        game.achievements = 40;
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    let _ = app.update(Message::OpenSystem("snes".into()));
    let shot = app.library_spotlit()[0].screenshots[0].clone();
    let bytes = {
        let iced::widget::image::Handle::Rgba { width, height, pixels, .. } = picture_sized(320, 240, [70, 130, 210]) else { unreachable!() };
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(width, height, pixels.to_vec()).unwrap().write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    };
    for (kind, target) in [
        (covers::Kind::Spotlight, covers::Target { height_px: crate::ui::home::PICTURE.1, box_ratio: Some(crate::ui::home::PICTURE.0 / crate::ui::home::PICTURE.1) }),
        (covers::Kind::Ambient, covers::Target::tall(40.0)),
    ] {
        let (handle, meta) = covers::prepare(&bytes, target, kind).unwrap();
        app.covers.insert(covers::key(&shot, kind), covers::Cover::Ready(handle, meta));
    }
    app.backdrop = Default::default();
    app.follow_spotlight();
    app.backdrop = settled(std::mem::take(&mut app.backdrop));
    app.fade = Default::default();
    snapshot(&app, "library");

    let _ = app.update(Message::Nav(Direction::Left));
    let _ = app.update(Message::Nav(Direction::Down));
    app.fade = Default::default();
    snapshot(&app, "library-list");

    let _ = app.update(Message::Nav(Direction::Up));
    let _ = app.update(Message::Nav(Direction::Right));
    let _ = app.update(Message::Nav(Direction::Up));
    let _ = app.update(Message::Nav(Direction::Right));
    app.fade = Default::default();
    snapshot(&app, "library-chips");
}

/// The header's right with a download coming and the saves in each state, and on the Downloads
/// page, whose icon is then filled in.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_header_icons() {
    let mut app = paired_fixtures(30);
    app.banner = None;
    let game = app.library.all_games()[0].clone();
    app.downloads.enqueue(QueueItem { rom_id: game.rom_id, title: game.title.clone(), system_id: game.system_id.clone(), ..Default::default() });
    let started = app.downloads.start_next().expect("a download to start");
    app.downloads.progress(started.rom_id, 0.4);
    app.screen = Screen::Browsing(Route::Home);
    for (name, sync) in [
        ("header-quiet", SaveSync::Idle),
        ("header-syncing", SaveSync::Running),
        ("header-in-sync", SaveSync::Done(Box::default())),
        ("header-failed", SaveSync::Failed("no RetroArch".into())),
    ] {
        app.sync.status = sync;
        snapshot(&app, name);
    }
    let _ = app.update(Message::TabSelected(Tab::Downloads));
    snapshot(&app, "header-downloads-page");
}

/// A backdrop as it is once its hand-off is over — a render is one frame, and the frame wanted
/// is the one after the fade.
fn settled(mut backdrop: crate::ui::animation::Backdrop) -> crate::ui::animation::Backdrop {
    let shown = backdrop.layers(std::time::Instant::now() + std::time::Duration::from_secs(60)).last().map(|(id, _)| id);
    let mut fresh = crate::ui::animation::Backdrop::default();
    if let Some(id) = shown {
        fresh.show(id, std::time::Instant::now() - std::time::Duration::from_secs(60));
    }
    backdrop = fresh;
    backdrop
}

#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_detail_page() {
    let (mut app, game) = with_saves();
    app.screen = Screen::Browsing(Route::Detail { rom_id: game.rom_id, from: Box::new(Route::Home) });
    snapshot(&app, "detail");
    app.favourites.insert(game.rom_id);
    snapshot(&app, "detail-favourited");
}

#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_main_version() {
    let (mut app, _) = on_a_game_of_three_versions();
    app.detail.focus.action = app.detail_actions().iter().position(|a| *a == crate::ui::detail::Action::MainVersion).unwrap();
    snapshot(&app, "main-version-button");
    let _ = app.update(Message::Activate);
    snapshot(&app, "main-version-picker");
}

/// The game page with a wide box's cover, a row of screenshots and the achievements' heading;
/// then the cursor on a screenshot, the list opened, and a screenshot open over the window.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_detail_rows() {
    use crate::romm::models::Achievement;
    let (mut app, game) = with_saves();
    let host = app.host().to_string();
    let cover = format!("{host}/assets/wide-cover.png");
    let shots: Vec<String> = (0..5).map(|i| format!("{host}/assets/screenshots/{i}.png")).collect();
    let mut games = app.library.all_games().to_vec();
    for each in &mut games {
        if each.rom_id == game.rom_id {
            each.cover_url = Some(cover.clone());
            each.screenshots = shots.clone();
            each.achievements = 3;
        }
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    let meta = |ratio: f32| covers::CoverMeta { ratio, dominant: Color::BLACK };
    app.covers.insert(cover, covers::Cover::Ready(picture_sized(548, 400, [200, 60, 50]), meta(1.37)));
    let hues = [[90, 140, 220], [220, 120, 70], [80, 190, 120], [200, 180, 60], [150, 90, 200]];
    for (i, (url, hue)) in shots.iter().zip(hues).enumerate() {
        app.covers.insert(url.clone(), covers::Cover::Ready(picture_sized(256, 224, hue), meta(256.0 / 224.0)));
        if i == 1 {
            app.covers.insert(covers::key(url, covers::Kind::Full), covers::Cover::Ready(picture_sized(768, 672, hue), meta(256.0 / 224.0)));
        }
    }
    let _ = app.update(Message::OpenDetail(game.rom_id));
    app.banner = None;
    // Its first screenshot behind the page, as Home's spotlight draws it.
    let png = {
        let iced::widget::image::Handle::Rgba { width, height, pixels, .. } = picture_sized(512, 448, [90, 140, 220]) else { unreachable!() };
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(width, height, pixels.to_vec()).unwrap().write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    };
    let (w, h) = crate::ui::home::PICTURE;
    for (kind, target) in [
        (covers::Kind::Spotlight, covers::Target { height_px: (crate::ui::detail::PICTURE_ENDS + 70.0).min(h), box_ratio: Some(w / h) }),
        (covers::Kind::Ambient, covers::Target::tall(40.0)),
    ] {
        let (handle, meta) = covers::prepare(&png, target, kind).unwrap();
        app.covers.insert(covers::key(&shots[0], kind), covers::Cover::Ready(handle, meta));
    }
    app.follow_spotlight();
    app.backdrop = settled(std::mem::take(&mut app.backdrop));
    let list = vec![
        Achievement { title: "First steps".into(), description: Some("Clear the opening area".into()), points: Some(5), num_awarded: Some(19_293), ..Default::default() },
        Achievement { title: "Collector".into(), description: Some("Find every hidden item".into()), points: Some(25), num_awarded: Some(1_204), ..Default::default() },
        Achievement { title: "No damage".into(), description: Some("Beat the last boss without a hit".into()), points: Some(50), num_awarded: Some(87), ..Default::default() },
    ];
    app.detail.achievements.insert(game.rom_id, Ok(Arc::new(crate::library::achievements::GameAchievements::new(list, None, None))));
    snapshot(&app, "detail-wide");
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Nav(Direction::Right));
    snapshot(&app, "detail-shots");
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Activate);
    snapshot_sized(&app, "detail-achievements", (1280.0, 1300.0));
    let _ = app.update(Message::ViewShot(1));
    snapshot(&app, "detail-viewer");
}

/// The versions of a game: what Download offers, the page of one that is here, and its playthroughs.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_versions() {
    let (mut app, game) = with_a_hack(&[1, HACK]);
    app.banner = None;
    snapshot(&app, "detail-versions");
    let details = its_folder(&app, &game);
    let _ = app.offer_choices(game.rom_id, details);
    snapshot(&app, "versions-picker");
    app.pick = None;
    a_games_and_its_hacks_playthroughs(&mut app, &game);
    let _ = app.update(Message::DetailAction(crate::ui::detail::Action::Saves));
    snapshot(&app, "saves-versions");
    let _ = app.update(Message::TabSelected(Tab::Downloads));
    snapshot(&app, "downloads-versions");
}

/// What Download offers for a three-disc game with another build — and the drive picker.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_download_pickers() {
    use crate::romm::models::{RomDetail, RomFile};
    let mut app = paired_fixtures(30);
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    let tile = games[1].rom_id;
    games[1].sibling_ids = vec![9001];
    games[1].file_stems = vec![(tile, "Lantern Legend VII (USA)".into()), (9001, "Lantern Legend VII (Europe) (Rev 1)".into())];
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    let disc = |id: i64, n: u32| RomFile {
        id,
        file_name: format!("Lantern Legend VII (USA) (Disc {n}).chd"),
        file_size_bytes: 700 * 1024 * 1024,
        file_path: "roms/psx".into(),
        category: Some("game".into()),
        ..Default::default()
    };
    let detail = RomDetail { id: tile, files: vec![disc(1, 1), disc(2, 2), disc(3, 3)], ..Default::default() };
    let _ = app.update(Message::OpenDetail(tile));
    let _ = app.offer_choices(tile, vec![detail]);
    snapshot(&app, "download-picker");
    app.pick = None;
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.pick_location();
    snapshot(&app, "location-picker");
}

/// A game on this device with an update waiting on RomM, pinned — and the Storage settings.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_storage() {
    use crate::library::Fingerprint;
    let mut app = paired_fixtures(30);
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    games[2].fingerprint = Some(Fingerprint { bytes: 5, md5: Some("new".into()) });
    let rom_id = games[2].rom_id;
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.downloads.enqueue(QueueItem { rom_id, title: "Game".into(), system_id: "gba".into(), ..Default::default() });
    app.downloads.start_next();
    let mut record = installed(rom_id, &app.title_of(rom_id), 3 * 1024 * 1024 * 1024);
    record.fingerprint = Some(Fingerprint { bytes: 5, md5: Some("old".into()) });
    record.pinned = true;
    app.downloads.finish(rom_id, Ok(record));
    app.downloads.check_updates(&app.library);
    app.settings.storage_budget_gb = Some(64);
    app.screen = Screen::Browsing(Route::Detail { rom_id, from: Box::new(Route::Home) });
    snapshot(&app, "detail-update");
    let _ = app.update(Message::TabSelected(Tab::Downloads));
    snapshot(&app, "downloads-notes");
    let _ = app.update(Message::TabSelected(Tab::Settings));
    for _ in 0..3 {
        let _ = app.update(Message::CycleSystem(1));
    }
    snapshot_sized(&app, "settings-storage", (1280.0, 1800.0));
}

/// Search with a query that finds several games, their covers on hand, one on this device, the
/// cursor on the second result — and the page before anything is typed.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_search() {
    let mut app = paired_fixtures(30);
    app.banner = None;
    let _ = app.update(Message::TabSelected(Tab::Search));
    snapshot(&app, "search-start");
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    for (i, game) in games.iter_mut().enumerate() {
        let url = format!("http://127.0.0.1:1/cover/{}.png", game.rom_id);
        game.cover_url = Some(url.clone());
        let hue = [[90, 140, 220], [220, 120, 70], [80, 190, 120], [200, 90, 160], [230, 200, 80]][i % 5];
        app.covers.insert(url, covers::Cover::Ready(picture_sized(144, 200, hue), covers::CoverMeta { ratio: 0.72, dominant: Color::BLACK }));
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games.clone()));
    let _ = app.update(Message::KeyChar("e".into(), false));
    if let Some(game) = app.search_results().first().map(|g| (*g).clone()) {
        app.downloads.finish(game.rom_id, Ok(installed(game.rom_id, &game.title, 1024)));
    }
    let _ = app.update(Message::KeyChar("\u{8}".into(), false));
    let _ = app.update(Message::KeyChar("e".into(), false));
    for _ in 0..4 {
        let _ = app.update(Message::Nav(Direction::Down));
    }
    let _ = app.update(Message::Nav(Direction::Down));
    snapshot(&app, "search-results");
}

/// Downloads with something of everything: two coming, one that failed, and five here with their
/// covers, the cursor on one that is here — and the page with nothing on it.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_downloads() {
    let mut app = paired_fixtures(30);
    app.banner = None;
    let _ = app.update(Message::TabSelected(Tab::Downloads));
    snapshot(&app, "downloads-empty");
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    let hues = [[90, 140, 220], [220, 120, 70], [80, 190, 120], [200, 90, 160], [230, 200, 80], [120, 110, 230], [70, 180, 200], [180, 80, 80]];
    for (game, hue) in games.iter_mut().zip(hues) {
        let url = format!("http://127.0.0.1:1/cover/{}.png", game.rom_id);
        game.cover_url = Some(url.clone());
        app.covers.insert(url, covers::Cover::Ready(picture_sized(144, 200, hue), covers::CoverMeta { ratio: 0.72, dominant: Color::BLACK }));
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games.clone()));
    let queue = |game: &Game| QueueItem { rom_id: game.rom_id, title: game.title.clone(), system_id: game.system_id.clone(), ..Default::default() };
    app.downloads.enqueue(queue(&games[2]));
    app.downloads.start_next();
    app.downloads.finish(games[2].rom_id, Err("RomM stopped answering partway through".into()));
    for game in &games[..2] {
        app.downloads.enqueue(queue(game));
    }
    app.downloads.start_next();
    app.downloads.progress(games[0].rom_id, 0.4);
    for (i, game) in games[3..8].iter().enumerate() {
        let mut record = installed(game.rom_id, &game.title, (900 - i as u64 * 170) * 1024 * 1024);
        record.system_id = game.system_id.clone();
        record.pinned = i == 1;
        app.downloads.finish(game.rom_id, Ok(record));
    }
    for _ in 0..4 {
        let _ = app.update(Message::Nav(Direction::Down));
    }
    snapshot(&app, "downloads-list");
}

/// Real images, from a folder `DECKHAND_ICONS` names: `<slug>.ico` platform icons as RomM
/// serves them and a `badge.png`, decoded the way the art pipeline decodes them.
fn put(app: &mut App, url: String, file: &std::path::Path, height: f32) {
    let bytes = std::fs::read(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    let (handle, meta) = crate::covers::prepare(&bytes, crate::covers::Target::tall(height * 2.0), crate::covers::Kind::Art)
        .unwrap_or_else(|| panic!("{} did not decode", file.display()));
    app.covers.insert(url, Cover::Ready(handle, meta));
}

#[test]
#[ignore = "writes PNGs; run explicitly"]
fn render_login() {
    let (mut app, _) = App::new(Some(0));
    let mut state = LoginState::new("https://romm.example.com".into());
    state.focus = crate::ui::login::Row::Qr;
    app.screen = Screen::Login(state.clone());
    snapshot(&app, "login");
    let mut typed = state.clone();
    typed.code = "ABCD-EFGH".into();
    typed.insecure = true;
    typed.focus = crate::ui::login::Row::Connect;
    typed.status = Some("RomM turned the code down: it may have run out. Ask for a new one.".into());
    app.screen = Screen::Login(typed);
    snapshot(&app, "login-ready");
    state.qr = Some(Box::new(crate::qr_pairing::start_for_test("https://romm.example.com")));
    app.screen = Screen::Login(state);
    snapshot(&app, "login-qr");
    app.screen = Screen::Loading { status: "Super Nintendo — 4 of 12 systems".into() };
    snapshot(&app, "login-loading");
}

#[test]
#[ignore = "writes PNGs; run explicitly"]
fn render_picks() {
    use crate::library::PlayStatus;
    use crate::romm::models::Achievement;
    let icons = std::path::PathBuf::from(std::env::var("DECKHAND_ICONS").expect("DECKHAND_ICONS"));
    let mut app = paired_fixtures(30);
    app.banner = None;
    for system in app.library.systems.clone() {
        let url = app.platform_logo(&system.id);
        put(&mut app, url, &icons.join(format!("{}.ico", system.id)), crate::ui::browse::LOGO_H);
    }
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    games[0].now_playing = true;
    games[1].backlogged = true;
    games[2].backlogged = true;
    games[3].status = Some(PlayStatus::Finished);
    games[3].build = Some("USA · Rev 1".into());
    games[3].achievements = 3;
    let rom_id = games[3].rom_id;
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.rebuild_shelves();
    snapshot(&app, "picks-home");

    let _ = app.update(Message::OpenSystem("snes".into()));
    snapshot(&app, "picks-browse");

    let badge = format!("{}/assets/romm/resources/roms/1/37/retroachievements/badges/60274.png", app.host());
    let list: Vec<Achievement> = ["Don't Spend It All in One Place", "The Fair", "The Last Hour"]
        .iter()
        .enumerate()
        .map(|(i, title)| Achievement {
            title: (*title).into(),
            description: Some("Collect your first coin purse".into()),
            points: Some(2 + i as i64 * 5),
            num_awarded: Some(19_293 / (i as i64 + 1)),
            badge_path: Some("/assets/romm/resources/roms/1/37/retroachievements/badges/60274.png".into()),
            ..Default::default()
        })
        .collect();
    put(&mut app, badge, &icons.join("badge.png"), crate::ui::detail::BADGE);
    let _ = app.update(Message::OpenDetail(rom_id));
    let list: Vec<Achievement> = list.into_iter().enumerate().map(|(i, a)| Achievement { badge_id: Some(i.to_string()), ..a }).collect();
    let user: crate::romm::models::UserInfo = serde_json::from_value(serde_json::json!({
        "id": 1, "ra_username": "player",
        "ra_progression": { "results": [{ "rom_ra_id": 319, "earned_achievements": [
            { "id": "0", "date": "2026-08-06 19:19:21" }, { "id": "1", "date": "2026-08-29 21:58:49", "date_hardcore": "2026-08-29 21:58:49" }
        ] }] }
    }))
    .unwrap();
    let game = crate::library::achievements::GameAchievements::new(list, Some(&user), Some(319));
    let _ = app.update(Message::AchievementsLoaded(rom_id, Ok(Arc::new(game))));
    snapshot_sized(&app, "picks-detail", (1280.0, 1400.0));
}

#[test]
#[ignore = "writes PNGs; run explicitly"]
fn render_tabs_and_rows() {
    let mut app = paired_fixtures(30);
    app.banner = None;
    snapshot(&app, "tweak-home");
    let games: Vec<Game> = app.library.all_games().to_vec();
    let half = games.iter().find(|g| g.beat_label().contains('½')).expect("a fixture with a half hour");
    app.screen = Screen::Browsing(Route::Detail { rom_id: half.rom_id, from: Box::new(Route::Home) });
    snapshot(&app, "tweak-detail");
    let _ = app.update(Message::TabSelected(Tab::Search));
    let word: String = games[0].title.split_whitespace().next().unwrap().chars().filter(|c| c.is_alphanumeric()).collect();
    let _ = app.update(Message::KeyChar(word[..2.min(word.len())].to_string(), false));
    snapshot(&app, "tweak-search");
    // One downloading, one failed, one here.
    for game in &games[..3] {
        app.downloads.enqueue(QueueItem { rom_id: game.rom_id, title: game.title.clone(), system_id: game.system_id.clone(), ..Default::default() });
    }
    app.downloads.start_next();
    app.downloads.progress(games[0].rom_id, 0.18);
    app.downloads.start_next();
    app.downloads.finish(games[1].rom_id, Err("the server answered 500".into()));
    app.downloads.start_next();
    let record = installed(games[2].rom_id, &games[2].title, 700 * 1024 * 1024);
    app.downloads.finish(games[2].rom_id, Ok(record));
    let _ = app.update(Message::TabSelected(Tab::Downloads));
    snapshot(&app, "tweak-downloads");
    let _ = app.update(Message::TabSelected(Tab::Settings));
    snapshot(&app, "tweak-settings");
}

/// The README's screenshots, of a real library: `DECKHAND_SHOT_CACHE=~/.cache/deckhand-rust`
/// names a Deckhand cache directory, whose `library.json` and `covers/` are read and never
/// written. Nothing is fetched: art not in that cache is drawn as it would be offline.
#[test]
#[ignore = "reads the cache named in DECKHAND_SHOT_CACHE; writes PNGs"]
fn render_readme() {
    let Some(dir) = std::env::var_os("DECKHAND_SHOT_CACHE").map(std::path::PathBuf::from) else { return };
    let text = std::fs::read_to_string(dir.join("library.json")).expect("a cached library");
    let host = serde_json::from_str::<serde_json::Value>(&text).unwrap()["host"].as_str().unwrap().to_string();
    let cached: crate::library::cache::Cached = serde_json::from_str(&text).expect("a cache this build reads");
    let mut app = paired_fixtures(1);
    // Only so asset paths resolve to the URLs the cache holds them under.
    app.settings.connection.as_mut().unwrap().host = host;
    app.window.panel_density = 2.0;
    app.banner = None;
    app.library = Arc::new(cached.library());
    app.favourites = favourites_of(&cached.collections);
    app.collections = cached.collections;
    app.rebuild_collections();
    app.rebuild_shelves();
    // Lived in: the last game played and the rest of Continue playing are on this device.
    let here: Vec<Game> = app.shelves.first().map(|s| &s.games[..s.games.len().min(8)]).unwrap_or_default().to_vec();
    app.downloads.adopt(here.iter().map(|g| installed(g.rom_id, &g.title, 700 * 1024 * 1024)).collect());
    app.rebuild_shelves();
    app.screen = Screen::Browsing(Route::Home);
    let hydrate = |app: &mut App| {
        for (url, target, kind) in app.wanted_art() {
            // Whichever of RomM's two copies the cache holds: it was filled at the panel's
            // own density, which may have wanted the small one.
            let sources = [covers::source_url(&url, target), url.clone(), covers::source_url(&url, covers::Target::tall(1.0))];
            let Some(bytes) = sources.iter().find_map(|source| std::fs::read(dir.join("covers").join(covers::cache_name(source))).ok()) else {
                continue;
            };
            if let Some((handle, meta)) = covers::prepare(&bytes, target, kind) {
                app.covers.insert(covers::key(&url, kind), covers::Cover::Ready(handle, meta));
            }
        }
    };
    // The art the page asks for, then its picture settled behind it, as it is once the fade is
    // over — or none, for a game whose picture the cache has not got, rather than the last page's.
    let settle = |app: &mut App| {
        app.fade = Default::default();
        hydrate(app);
        hydrate(app);
        app.backdrop = Default::default();
        app.follow_spotlight();
        app.backdrop = settled(std::mem::take(&mut app.backdrop));
    };
    settle(&mut app);
    readme_shot(&app, "readme-home");
    for system in ["snes", "ps2", "psx", "n64"] {
        let _ = app.update(Message::OpenSystem(system.into()));
        let _ = app.update(Message::Nav(Direction::Down));
        settle(&mut app);
        readme_shot(&app, &format!("readme-library-{system}"));
    }
    if let Some(first) = app.shelves.first().and_then(|s| s.games.first()).map(|g| g.rom_id) {
        let _ = app.update(Message::OpenDetail(first));
        settle(&mut app);
        readme_shot(&app, "readme-game");
    }
}

/// [`snapshot`], and beside it a JPEG of it 1600 px wide — what the README shows, as
/// `screenshots/home.jpg`, `library.jpg` (the PS2 grid) and `game.jpg`.
fn readme_shot(app: &App, name: &str) {
    snapshot(app, name);
    let dir = std::env::var("DECKHAND_SNAPSHOTS").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let frame = image::open(dir.join(format!("{name}-wgpu.png"))).expect("the frame just written");
    let width = 1600;
    let height = frame.height() * width / frame.width();
    let small = frame.resize_exact(width, height, image::imageops::FilterType::Lanczos3).to_rgb8();
    let mut out = std::fs::File::create(dir.join(format!("{name}.jpg"))).expect("a JPEG beside it");
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 86).encode_image(&small).expect("the JPEG written");
}

#[test]
#[ignore = "writes PNGs; run explicitly"]
fn render_handover() {
    let mut app = paired_fixtures(12);
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    let url = format!("http://127.0.0.1:1/cover/{}.png", games[0].rom_id);
    games[0].cover_url = Some(url.clone());
    app.covers.insert(url, covers::Cover::Ready(picture_sized(288, 400, [90, 140, 220]), covers::CoverMeta { ratio: 0.72, dominant: Color::BLACK }));
    app.library = Arc::new(Library::new(app.library.systems.clone(), games.clone()));
    let since = std::time::Instant::now() - std::time::Duration::from_millis(500);
    app.playback.handover = Some(Handover { rom_id: games[0].rom_id, closing: false, since });
    snapshot(&app, "handover-opening");
    app.playback.handover = Some(Handover { rom_id: games[0].rom_id, closing: true, since });
    snapshot(&app, "handover-saving");
    // A game with no cover on hand, its name long enough to wrap.
    let mut long = games[1].clone();
    long.title = "The Chronicle of Embers: Song of the Deep — Master Quest (Europe) (En,Fr,De)".into();
    games[1] = long;
    app.library = Arc::new(Library::new(app.library.systems.clone(), games.clone()));
    app.playback.handover = Some(Handover { rom_id: games[1].rom_id, closing: false, since });
    snapshot(&app, "handover-no-cover");
}

/// A save changed on both sides, the cursor on this device's though RomM's is newer.
#[test]
#[ignore = "draws pages to PNGs for a person to look at"]
fn render_conflict() {
    use crate::sync::{Choice, Conflict};
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[0].clone();
    app.playback.rom_id = Some(game.rom_id);
    let (reply, _answer) = futures::channel::oneshot::channel();
    let at = |s: u64| Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(s));
    let conflict = Conflict {
        name: format!("{}.srm", game.title),
        local_time: at(1_790_000_000),
        remote_time: at(1_790_003_600),
        local_bytes: 8192,
        newer: Choice::Remote,
    };
    let _ = app.update(Message::LaunchEvent(crate::launch::Event::Conflict(game.rom_id, conflict, crate::launch::Reply::new(reply))));
    if let Some(pending) = app.conflict.as_mut() {
        pending.keep = Choice::Local;
    }
    snapshot(&app, "conflict");
}

#[test]
#[ignore = "writes PNGs; run explicitly"]
fn render_collections_favourites() {
    let (mut app, ids) = super::with_collections(30);
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    let hues = [[90, 140, 220], [220, 120, 70], [80, 190, 120], [190, 90, 200], [220, 200, 80]];
    for (i, game) in games.iter_mut().enumerate() {
        let url = format!("http://127.0.0.1:1/cover/{}.png", game.rom_id);
        game.cover_url = Some(url.clone());
        app.covers.insert(url, covers::Cover::Ready(picture_sized(288, 400, hues[i % hues.len()]), covers::CoverMeta { ratio: 0.72, dominant: Color::BLACK }));
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    app.favourites.extend([ids[2], ids[7], ids[13], ids[21], ids[25], ids[28]]);
    app.rebuild_collections();
    // As a start with favourites opens it: on the first chip.
    app.collections_page.focus = Default::default();
    let _ = app.update(Message::TabSelected(Tab::Collections));
    snapshot(&app, "collections-favourites");
    let _ = app.update(Message::Nav(Direction::Up));
    let _ = app.update(Message::Nav(Direction::Right));
    let _ = app.update(Message::Nav(Direction::Down));
    snapshot(&app, "collections-yours");
}

#[test]
#[ignore = "writes PNGs; run explicitly"]
fn render_pad_focus() {
    use crate::input::gamepad::Pad;
    let mut app = paired_fixtures(30);
    // Covers drawn to the edge, as real ones are: the cursor's ring has to show over them.
    let mut games: Vec<Game> = app.library.all_games().to_vec();
    let hues = [[90, 140, 220], [220, 120, 70], [80, 190, 120], [190, 90, 200], [220, 200, 80]];
    for (i, game) in games.iter_mut().enumerate() {
        let url = format!("http://127.0.0.1:1/cover/{}.png", game.rom_id);
        game.cover_url = Some(url.clone());
        let meta = covers::CoverMeta { ratio: 0.72, dominant: Color::BLACK };
        app.covers.insert(url, covers::Cover::Ready(picture_sized(288, 400, hues[i % hues.len()]), meta));
    }
    app.library = Arc::new(Library::new(app.library.systems.clone(), games.clone()));
    app.rebuild_shelves();
    for game in &games[..2] {
        app.downloads.enqueue(QueueItem { rom_id: game.rom_id, title: game.title.clone(), system_id: game.system_id.clone(), ..Default::default() });
    }
    app.downloads.start_next();
    app.downloads.progress(games[0].rom_id, 0.4);
    app.banner = Some("Found 3 games already in the downloads folder: they're marked as on this device.".into());
    let pad = |app: &mut App, pad: Pad| {
        let _ = app.update(Message::Pad(pad));
    };
    for _ in 0..12 {
        pad(&mut app, Pad::Nav(Direction::Up));
    }
    snapshot(&app, "focus-banner");
    pad(&mut app, Pad::Nav(Direction::Down));
    snapshot(&app, "focus-tabs");
    app.banner = None;
    for (tab, name) in [(Tab::Home, "home"), (Tab::Browse, "browse"), (Tab::Collections, "collections"), (Tab::Search, "search"), (Tab::Downloads, "downloads"), (Tab::Settings, "settings")] {
        let _ = app.update(Message::TabSelected(tab));
        pad(&mut app, Pad::Nav(Direction::Down));
        snapshot(&app, &format!("focus-{name}"));
        if tab == Tab::Browse {
            // Up to the grid's first row and on: the chips, on the one that is chosen.
            while app.browse.focus.zone() != crate::pages::focus::BrowseZone::Chips {
                pad(&mut app, Pad::Nav(Direction::Up));
            }
            snapshot(&app, "focus-browse-chip");
        }
    }
    let _ = app.update(Message::OpenDetail(games[3].rom_id));
    snapshot(&app, "focus-detail");
    let _ = app.update(Message::Nav(Direction::Right));
    snapshot(&app, "focus-detail-second");
    let _ = app.update(Message::TabSelected(Tab::Home));
    for _ in 0..3 {
        pad(&mut app, Pad::Nav(Direction::Up));
    }
    pad(&mut app, Pad::Nav(Direction::Down));
    pad(&mut app, Pad::Nav(Direction::Down));
    app.fade = Default::default();
    snapshot(&app, "focus-home-shelf");
}

#[test]
#[ignore = "writes PNGs; run explicitly"]
fn render_system_emulators() {
    let mut app = paired_fixtures(30);
    app.banner = None;
    app.settings.system_commands.insert(
        "psp".into(),
        ["/var/lib/flatpak/exports/bin/org.ppsspp.PPSSPP", "{rom}"].map(String::from).to_vec(),
    );
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::SystemEmulators)));
    app.pick = None;
    snapshot_sized(&app, "emulators-row", (1280.0, 1400.0));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::SystemEmulators)));
    snapshot(&app, "emulators-systems");
    app.retrodeck = false;
    let _ = app.update(Message::Dismiss);
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::SystemEmulators)));
    snapshot(&app, "emulators-systems-none");
    app.retrodeck = true;
    let _ = app.update(Message::Dismiss);
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::SystemEmulators)));
    let _ = app.update(Message::Picked(1));
    snapshot(&app, "emulators-system");
    app.pick = None;
    let _ = app.picked_emulator("psx".into(), std::path::Path::new("/home/deck/Applications/duckstation-qt-x64.AppImage"));
    snapshot(&app, "emulators-entry");
    app.entry = None;
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::Launcher)));
    snapshot(&app, "emulators-default");
}

#[test]
#[ignore = "writes PNGs; run explicitly"]
fn render_settings_editing() {
    let mut app = paired_fixtures(30);
    app.settings.launch_command = Some(["retroarch", "-L", "/usr/lib/libretro/snes9x_libretro.so", "{rom}"].map(String::from).to_vec());
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::Launcher)));
    let _ = app.update(Message::Picked(1));
    let _ = app.update(Message::Pad(crate::input::gamepad::Pad::Nav(Direction::Up)));
    let _ = app.update(Message::Pad(crate::input::gamepad::Pad::Nav(Direction::Up)));
    let _ = app.update(Message::Pad(crate::input::gamepad::Pad::Confirm));
    snapshot(&app, "entry-command");
    let _ = app.update(Message::EntryKey(crate::ui::entry::Key::Control(crate::ui::entry::Control::Symbols)));
    snapshot(&app, "entry-symbols");
    let _ = app.update(Message::Dismiss);
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::RetroArchConfig)));
    let last = app.pick.as_ref().unwrap().picker.rows.len() - 1;
    let _ = app.update(Message::Picked(last));
    snapshot(&app, "browse-retroarch");
}

/// Every section of Settings, one at a time as the page shows them — Saves after a sync that
/// moved some saves, and again after one that could not send one.
#[test]
#[ignore = "writes PNGs; run explicitly"]
fn render_settings_sections() {
    use crate::ui::settings::Section;
    let mut app = paired_fixtures(30);
    app.banner = None;
    let _ = app.update(Message::TabSelected(Tab::Settings));
    app.sync.status = SaveSync::Done(Box::new(crate::sync::Report { in_sync: 124, pushed: vec!["a".into(); 3], pulled: vec!["b".into()], ..Default::default() }));
    app.sync.finished_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(130));
    for (i, section) in Section::ALL.into_iter().enumerate() {
        let _ = app.update(Message::SettingsSection(section));
        snapshot(&app, &format!("settings-{i}-{section:?}").to_lowercase());
    }
    let _ = app.update(Message::SettingsSection(Section::Saves));
    let _ = app.update(Message::Nav(Direction::Down));
    let _ = app.update(Message::Nav(Direction::Down));
    app.sync.status = SaveSync::Done(Box::new(crate::sync::Report {
        in_sync: 120,
        pushed: vec!["a".into(); 2],
        failed: vec!["An empty memory card on RomM has nothing to restore; the save on this device stays.".into()],
        ..Default::default()
    }));
    snapshot(&app, "settings-saves-failing");
    // A sync under way: the card as the last one left it, the icon turning.
    app.sync.previous = std::mem::replace(&mut app.sync.status, SaveSync::Running);
    snapshot(&app, "settings-saves-syncing");
}

/// The save sync page after a sync with a failure, filtered to what went up, and while one runs.
#[test]
#[ignore = "writes PNGs; run explicitly"]
fn render_save_sync() {
    let mut app = paired_fixtures(30);
    app.banner = None;
    let ids = super::with_a_sync(&mut app);
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::TabSelected(Tab::Sync));
    snapshot(&app, "save-sync");
    let _ = app.update(Message::SyncFilter(crate::ui::save_sync::Filter::InSync));
    snapshot(&app, "save-sync-in-sync");
    let _ = app.update(Message::SyncFilter(crate::ui::save_sync::Filter::All));
    app.sync.previous = std::mem::replace(&mut app.sync.status, SaveSync::Running);
    crate::sync::progress::begin(40);
    for _ in 0..14 {
        crate::sync::progress::step();
    }
    crate::sync::progress::at(ids[1]);
    snapshot(&app, "save-sync-running");
    crate::sync::progress::end();
    app.sync.status = SaveSync::Idle;
    snapshot(&app, "save-sync-never");
}

#[test]
#[ignore = "writes PNGs; run explicitly"]
fn render_app_update() {
    use crate::release::Status;
    let mut app = paired_fixtures(30);
    app.updates.appimage = Some("/home/deck/Applications/Deckhand.AppImage".into());
    let mut release = super::release("0.6.0");
    release.headline = Some("New in 0.6.0: unpacked archives, a disc picker, and a space budget".into());
    app.updates.status = Status::Out(Box::new(release.clone()));
    let _ = app.update(Message::TabSelected(Tab::Settings));
    for _ in 0..4 {
        let _ = app.update(Message::CycleSystem(1));
    }
    let _ = app.update(Message::Nav(Direction::Down));
    snapshot_sized(&app, "settings-update-out", (1280.0, 2100.0));
    app.updates.status = Status::Installing(Box::new(release.clone()), 0.43);
    snapshot_sized(&app, "settings-update-installing", (1280.0, 2100.0));
    app.updates.status = Status::Installed(Box::new(release));
    snapshot_sized(&app, "settings-update-installed", (1280.0, 2100.0));
}
