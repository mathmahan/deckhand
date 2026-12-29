//! Where a page stays scrolled to as the window changes around it — what a person sees between two
//! frames, and so what only a window kept from one frame to the next can show. iced keeps each
//! scrollable's offset in the widget tree, by the scrollable's place in it, and a view that moves
//! the page to another place starts it over at the top.

use super::*;
use iced::widget::scrollable::AbsoluteOffset;
use iced_test::core::widget::{operation, Id, Operation};
use iced_test::core::{Rectangle, Size, Vector};
use iced_test::runtime::user_interface::{Cache, UserInterface};

/// The window as iced keeps it between frames: each view built over the state the last one
/// left, the way the running app's is.
struct Window {
    renderer: iced::Renderer,
    cache: Cache,
}

impl Window {
    fn new() -> Self {
        use iced_test::core::renderer::Headless;
        let renderer = iced_test::futures::futures::executor::block_on(<iced::Renderer as Headless>::new(
            crate::theme::REGULAR,
            iced::Pixels(16.0),
            None,
        ))
        .expect("a headless renderer");
        Self { renderer, cache: Cache::default() }
    }

    /// Draw `app` as the next frame, and run `operation` on it.
    fn frame(&mut self, app: &App, operation: &mut dyn Operation) {
        let size = Size::new(1280.0, 800.0);
        let mut ui = UserInterface::build(app.view(), size, std::mem::take(&mut self.cache), &mut self.renderer);
        ui.operate(&self.renderer, operation);
        self.cache = ui.into_cache();
    }

    /// Send `message` and see it through, as the runtime does: the scrolls it asks for run on the
    /// page it leads to, and what comes back from them goes to the app in turn. For an app paired
    /// with nothing, whose messages wait on no server.
    fn send(&mut self, app: &mut App, message: Message) {
        use iced_test::futures::futures::executor::block_on_stream;
        use iced_test::runtime::{task::into_stream, Action};
        let mut messages = std::collections::VecDeque::from([message]);
        while let Some(message) = messages.pop_front() {
            let Some(actions) = into_stream(app.update(message)) else { continue };
            for action in block_on_stream(actions) {
                match action {
                    Action::Output(message) => messages.push_back(message),
                    Action::Widget(mut operation) => loop {
                        self.frame(app, operation.as_mut());
                        match operation.finish() {
                            operation::Outcome::Chain(next) => operation = next,
                            _ => break,
                        }
                    },
                    _ => {}
                }
            }
        }
    }

    /// Scroll the scrollable `id` to `y`, as a wheel or the cursor would.
    fn scroll(&mut self, app: &App, id: Id, y: f32) {
        self.frame(app, &mut operation::scrollable::scroll_to(id, AbsoluteOffset { x: None, y: Some(y) }));
    }

    /// How far down the scrollable `id` is, drawing `app` as the next frame.
    fn offset(&mut self, app: &App, id: Id) -> f32 {
        self.translation(app, id).y
    }

    /// How far along a scrollable that goes sideways is.
    fn along(&mut self, app: &App, id: Id) -> f32 {
        self.translation(app, id).x
    }

    fn translation(&mut self, app: &App, id: Id) -> Vector {
        struct Offset {
            id: Id,
            at: Option<Vector>,
        }
        impl Operation for Offset {
            fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
                operate(self);
            }
            fn scrollable(&mut self, id: Option<&Id>, _: Rectangle, _: Rectangle, at: Vector, _: &mut dyn operation::Scrollable) {
                if id == Some(&self.id) {
                    self.at = Some(at);
                }
            }
        }
        let mut offset = Offset { id, at: None };
        self.frame(app, &mut offset);
        offset.at.expect("the page is on screen")
    }
}

/// The Downloads page with thirty games on it: a list that runs well past the window.
fn long_page() -> (App, Id) {
    let mut app = paired_fixtures(40);
    app.banner = None;
    let games: Vec<Game> = app.library.all_games()[..30].to_vec();
    for game in &games {
        app.downloads.finish(game.rom_id, Ok(installed(game.rom_id, &game.title, 1 << 20)));
    }
    let _ = app.update(Message::TabSelected(Tab::Downloads));
    (app, crate::ui::downloads::downloads_id())
}

#[test]
fn a_banner_coming_or_going_leaves_the_page_where_it_was() {
    let (mut app, page) = long_page();
    let mut window = Window::new();
    window.scroll(&app, page.clone(), 600.0);

    // Each a step a person sees: an update found and its banner timing out, a second one.
    app.say("Deckhand 9.9.9 is out".into());
    assert_eq!(window.offset(&app, page.clone()), 600.0, "as the banner comes");
    app.banner = None;
    assert_eq!(window.offset(&app, page.clone()), 600.0, "as it goes");
    app.say("Deckhand 9.9.9 is in place".into());
    assert_eq!(window.offset(&app, page), 600.0, "and as another comes");
}

#[test]
fn removing_the_last_game_on_downloads_leaves_the_list_at_its_end() {
    let mut app = paired_fixtures(40);
    app.banner = None;
    let games: Vec<Game> = app.library.all_games()[..30].to_vec();
    for (i, game) in games.iter().enumerate() {
        app.downloads.finish(game.rom_id, Ok(installed(game.rom_id, &game.title, (100 - i as u64) << 20)));
    }
    let _ = app.update(Message::TabSelected(Tab::Downloads));
    for _ in 1..games.len() {
        let _ = app.update(Message::Nav(Direction::Down));
    }
    let list = crate::ui::downloads::downloads_id();
    let mut window = Window::new();
    window.scroll(&app, list.clone(), 10_000.0);
    let end = window.offset(&app, list.clone());
    assert!(end > 0.0, "thirty games run past the window");

    let _ = app.update(Message::RemoveFocusedDownload);
    let _ = app.update(Message::DownloadRemoved(games[29].title.clone(), Ok(1)));
    let shorter = window.offset(&app, list.clone());
    assert!(shorter > end - 100.0, "a row shorter, still at the end, not at the top: {shorter}");
    app.banner = None;
    // The list has the banner's height back, so its end is that much further up.
    let after = window.offset(&app, list);
    assert!(after > shorter - 100.0, "still at the end once the banner goes, not at the top: {after}");
}

/// The same place, give or take the whole pixel the layout draws it at.
fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.0
}

#[test]
fn back_from_a_game_is_back_to_the_part_of_the_grid_it_was_opened_from() {
    let (mut app, _) = App::new(Some(240));
    let mut window = Window::new();
    window.send(&mut app, Message::OpenSystem("snes".into()));
    for _ in 0..6 {
        window.send(&mut app, Message::Nav(Direction::Down));
    }
    let grid = crate::ui::browse::grid_id();
    let was = window.offset(&app, grid.clone());
    let row = app.browse.focus.index();
    assert!(was > 0.0 && near(was, app.browse.grid_scroll), "six rows down is past the window: {was}, {}", app.browse.grid_scroll);

    // A game opened at random, and one opened under the cursor.
    for open in [Message::RandomGame, Message::Activate] {
        window.send(&mut app, open);
        assert!(page_open(&app).is_some());
        window.send(&mut app, Message::Back);
        assert_eq!(app.browse.focus.index(), row);
        let now = window.offset(&app, grid.clone());
        assert!(near(now, was), "with the cursor's row on screen, not at the top: {now}, was {was}");
        assert!(near(app.browse.grid_scroll, was), "which is also what says whose covers to fetch");
    }
}

#[test]
fn back_from_a_similar_game_shows_the_card_it_was_opened_from() {
    let (mut app, _) = App::new(Some(60));
    let mut games = app.library.all_games().to_vec();
    games[0].summary = Some("A long tale. ".repeat(400));
    let ids: Vec<i64> = games.iter().map(|g| g.rom_id).collect();
    app.library = Arc::new(Library::new(app.library.systems.clone(), games));
    let mut window = Window::new();
    window.send(&mut app, Message::OpenDetail(ids[0]));
    window.send(&mut app, Message::SimilarLoaded(ids[0], Ok(ids[10..22].to_vec())));
    window.send(&mut app, Message::Nav(Direction::Down));
    for _ in 0..9 {
        window.send(&mut app, Message::Nav(Direction::Right));
    }
    let (page, strip) = (crate::ui::detail::detail_id(), crate::ui::detail::similar_strip_id());
    let was = window.offset(&app, page.clone());
    let along = window.along(&app, strip.clone());
    assert!(was > 0.0 && along > 0.0, "the row is under the description, and longer than the window");

    window.send(&mut app, Message::Activate);
    assert_eq!(page_open(&app), Some(ids[19]));
    assert_eq!(window.offset(&app, page.clone()), 0.0, "the next page opens at its top");
    window.send(&mut app, Message::Back);
    assert_eq!(window.offset(&app, page), was);
    assert_eq!(window.along(&app, strip), along);
    assert!(near(app.detail.offset, was), "and Up reads back up the page from there");
}

#[test]
fn closing_a_picker_leaves_the_page_where_it_was() {
    let (mut app, page) = long_page();
    let mut window = Window::new();
    window.scroll(&app, page.clone(), 600.0);

    app.pick = Some(PendingPick {
        picker: crate::ui::picker::Picker { title: "Emulator".into(), note: String::new(), rows: Vec::new(), cursor: 0 },
        then: Then::Remove { builds: Vec::new() },
    });
    window.frame(&app, &mut operation::scrollable::scroll_by(Id::new("nothing"), AbsoluteOffset::default()));
    let _ = app.update(Message::Dismiss);
    assert!(app.pick.is_none());
    assert_eq!(window.offset(&app, page), 600.0);
}
