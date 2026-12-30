//! Window geometry and scaling for desktop and fullscreen layouts.

use super::*;

pub(super) struct WindowState {
    /// The window's current logical width, which the grid geometry divides up.
    ///
    /// Tracked rather than assumed because the whole point of the derivation is that a wider
    /// surface makes each poster bigger: pinned to the reference width, a maximised window would
    /// have shown reference-sized covers with the slack going to the right margin.
    pub(super) content_width: f32,
    /// The window's current logical height. Used as a deliberate *over*-estimate of the Browse
    /// grid's viewport — the grid sits below the tab bar, the header and two bands of chrome, so
    /// the window is always taller. Erring high only builds a few more rows than are strictly
    /// visible, where erring low would leave a band of the page empty.
    pub(super) content_height: f32,
    /// The window fills the screen — Game Mode, or `DECKHAND_FULLSCREEN` — so the layout is scaled
    /// to fit it rather than the window sized to fit the layout. See [`App::layout_scale`].
    fullscreen: bool,
    /// The window's size in the system's own logical pixels — the physical size over the system's
    /// scale, and *not* over this app's. What the screen is fitted against; see
    /// [`App::layout_scale`].
    size: (f32, f32),
    /// The scale factor iced is applying: what [`App::scale_factor`] last told it, which iced asks
    /// for at the end of every update. Every size iced reports is divided by it as well as by the
    /// system's scale, so it is what turns a report back into the system's pixels.
    applied_scale: std::cell::Cell<f32>,
    /// The panel's device-pixel ratio — 1 on an ordinary screen, 2 on a HiDPI one.
    ///
    /// Kept because it decides how much art is worth decoding: a cover drawn 250 units tall needs
    /// 250 rows on a 1x screen and 500 on a 2x one, and decoded art is essentially all of this
    /// app's memory. Starts at 1 and is corrected by [`Message::PanelDensity`] once the window can
    /// be asked — the safe direction to be wrong in briefly, since too *few* pixels only means one
    /// early cover is soft until it is drawn again.
    pub(super) panel_density: f32,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            content_width: crate::pages::grid::REFERENCE_CONTENT_W,
            content_height: crate::pages::grid::REFERENCE_CONTENT_H,
            fullscreen: false,
            size: (0.0, 0.0),
            applied_scale: std::cell::Cell::new(1.0),
            panel_density: 1.0,
        }
    }
}

impl WindowState {
    /// How many of the window's logical pixels a layout unit takes: the UI scale — or, filling the
    /// screen, whatever fits the 1280x800 the layout is designed against into it.
    ///
    /// A window of its own is sized to the design, 1280x800 times the UI scale, and a resize
    /// reflows the page. The screen is whatever size it is, in whatever units the system says:
    /// Game Mode reports a Deck's panel at a scale of about 2, from its density, which left half
    /// the design's width to lay out in and drew the page twice as big. Fitted, the Deck gets the
    /// page it was designed for, a 16:9 TV the same 800 units of height a little wider, and a 4K
    /// one the same at its size.
    ///
    /// At the default step the screen holds the design exactly — what Game Mode showed before the
    /// window filled the screen, when gamescope shrank a window of 1280x800 times the UI scale to
    /// fit — and the other steps draw larger or smaller from there.
    ///
    /// The fit is taken against the window in the *system's* pixels, which iced never reports: it
    /// divides every size by the scale it has applied, this app's included — see
    /// [`Message::Resized`]. Fitted against iced's sizes directly, the page fed back into itself: a
    /// Deck settled at 87% whatever the step, and a screen that sent one more resize swung to twice
    /// the size.
    fn layout_scale(&self, ui_scale: f32) -> f32 {
        let ui = ui_scale.max(0.1);
        let (width, height) = self.size;
        if !self.fullscreen || width <= 0.0 || height <= 0.0 {
            return ui;
        }
        let fit = (width / crate::PANEL.0).min(height / crate::PANEL.1);
        fit * ui / crate::theme::ui_scale::DEFAULT
    }

    /// Return whether the new size changed the scale enough to require another measurement.
    fn resize(&mut self, width: f32, height: f32, ui_scale: f32) -> bool {
        // iced divides a window's size by every scale it applies — the system's and this
        // app's — so the size is in layout units already: what the page has to lay out in.
        // Multiplied back by the scale iced applied, it is the window in the system's own
        // pixels, which the screen is fitted against.
        let applied = self.applied_scale.get();
        let before = self.layout_scale(ui_scale);
        self.size = (width * applied, height * applied);
        let scale = self.layout_scale(ui_scale);
        self.content_width = self.size.0 / scale;
        self.content_height = self.size.1 / scale;
        (scale - before).abs() > before * 1e-3
    }
}

impl App {
    /// The UI-scale ladder is applied here rather than per-widget, so every size in `theme` stays
    /// the literal spec number and one setting moves all of them together.
    /// iced's hook: the scale to lay the page out at. Remembered as it is handed over, because
    /// iced applies it then — see `WindowState::applied_scale`.
    pub fn scale_factor(&self) -> f32 {
        let scale = self.layout_scale();
        self.window.applied_scale.set(scale);
        scale
    }

    /// Open as the whole screen — see [`App::layout_scale`].
    pub fn set_fullscreen(&mut self, fullscreen: bool) {
        self.window.fullscreen = fullscreen;
    }

    pub(super) fn layout_scale(&self) -> f32 {
        self.window.layout_scale(self.settings.ui_scale)
    }

    /// Change the UI scale in place, keeping the layout the size it was.
    ///
    /// iced's scale factor multiplies the whole layout, so a larger scale on an unchanged window
    /// leaves fewer layout units to fill — at Huge the 420-unit hero would take two thirds of the
    /// height. `main` avoids that at launch by opening the window at the panel size times the
    /// scale; this does the same to the window already open, by the ratio of the two scales, so a
    /// window the user has sized keeps its proportions rather than snapping back to the default.
    ///
    /// Where the window cannot grow — maximised, or a fullscreen Deck — no resize event comes back,
    /// so the layout size is set here to what that window holds at the new scale. When the resize
    /// does land, its event puts it back.
    pub(super) fn set_ui_scale(&mut self, scale: f32) -> Task<Message> {
        let old = self.settings.ui_scale.max(0.1);
        if (scale - old).abs() < 0.001 {
            return Task::none();
        }
        let before = self.layout_scale();
        // The room the page has now, which the window keeps for it at the new scale.
        let layout = iced::Size::new(self.window.content_width, self.window.content_height);
        self.settings.ui_scale = scale;
        // Until the window follows, the layout is what the window holds at the new scale.
        self.window.content_width *= before / self.layout_scale();
        self.window.content_height *= before / self.layout_scale();

        // Art was decoded for the pixels the old scale drew. A larger scale draws it bigger, and it
        // would stay soft for as long as it was held — the same trade as a move to a denser panel.
        if scale > old {
            self.covers.drop_art();
            self.art_generation += 1;
        }
        // Filling the screen, the window stays as it is and the layout scales inside it.
        if self.window.fullscreen {
            return self.fetch_art();
        }
        // In layout units, as iced takes a size it is asked to make a window: it applies the new
        // scale itself, so the layout keeps the room it had — and the window grows with the type.
        let min_size = iced::Size::new(crate::PANEL.0, crate::PANEL.1) * 0.7;
        Task::batch([
            iced::window::latest().and_then(move |id| iced::window::resize(id, layout)),
            iced::window::latest().and_then(move |id| iced::window::set_min_size(id, Some(min_size))),
            self.fetch_art(),
        ])
    }

    /// Ask iced for the window's size — answered as a [`Message::Resized`].
    pub(super) fn ask_window_size(&self) -> Task<Message> {
        iced::window::latest().and_then(iced::window::size).map(|size| Message::Resized(size.width, size.height))
    }

    /// The window took a new size, in the units iced lays the page out in.
    pub(super) fn resized(&mut self, width: f32, height: f32) -> Task<Message> {
        let changed = self.window.resize(width, height, self.settings.ui_scale);
        // A size reported under one scale and read under another is the one way that can
        // be wrong: the screen's own resize and the size asked for at launch can cross. So
        // when the scale moves, the size is asked again — iced applies the new scale before
        // it answers — and that answer settles it.
        let confirm = if changed { self.ask_window_size() } else { Task::none() };
        // A resize changes the column count, which moves every row: the art window has to
        // be recomputed against the new geometry rather than kept from the old one. The
        // density is re-read with it because a window dragged to another monitor reports
        // the move as a resize and nothing else.
        Task::batch([
            iced::window::latest()
                .and_then(iced::window::scale_factor)
                .map(Message::PanelDensity),
            self.fetch_art(),
            confirm,
        ])
    }
}
