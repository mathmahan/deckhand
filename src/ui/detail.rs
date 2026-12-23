//! The game detail page — a port of `browse/ui/DetailView.kt`.
//!
//! Drawn as Home is: the game's picture and its light behind the page, the cover beside the game's
//! name and its facts, the actions in a row under them, then the screenshots, the description, the
//! games like it and the achievements. The game's own facts come off the library snapshot: the RomM
//! list response already carries the summary, the metadata, the size and the screenshot paths, so
//! opening a game costs no fetch and the page draws in the first frame.
//!
//! The pad's cursor walks it in rows: the actions, the screenshots — any one of which opens over the
//! whole window, see [`viewer`] — the games like it, each a way to its own page, and the
//! achievements' heading, which folds their list away.

use iced::widget::{self as widget, button, column, container, image, mouse_area, row, scrollable, text, Space};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Padding, Shadow, Vector};
use iced_fonts::lucide;

use crate::app::Message;
use crate::covers::Covers;
use crate::downloads::{Downloads, SyncState};
use crate::library::Game;
use crate::theme::{self, alpha, glass};
use crate::ui::home;

/// How tall the cover down the left is: about as tall as the facts beside it, so a wide box's
/// cover does not take half the page.
pub const COVER_H: f32 = 190.0;

/// How tall the screenshots are drawn in their row.
pub const SCREENSHOT_H: f32 = 128.0;

/// How many of a game's screenshots the page shows.
pub const SHOTS_SHOWN: usize = 8;

/// Around each screenshot, inside the ring the cursor puts on it.
const SHOT_INSET: f32 = 3.0;

const SHOT_GAP: f32 = 12.0;

/// Between the similar games' cards: more than between screenshots, whose names do not run together.
const CARD_GAP: f32 = 16.0;

/// Between the page's parts: the cover and facts, the actions, and each section under them.
const SECTION_GAP: f32 = 28.0;

/// What a pad step up or down the page moves it by, where a step does not move the cursor.
pub const READ_STEP: f32 = 160.0;

/// Kept clear above or below a row the cursor is brought to.
pub const REVEAL_MARGIN: f32 = 24.0;

/// Around a screenshot opened over the window: room either side for the arrows to the next, and
/// above and below for its count and the way out.
pub const VIEWER_MARGIN: (f32, f32) = (96.0, 72.0);

pub fn detail_id() -> widget::Id {
    widget::Id::new("detail-page")
}

/// The row of actions, the screenshots, the games like this one and the achievements' heading, each as
/// the part of the page the cursor brings into view when it lands there.
pub fn part_id(zone: Zone) -> widget::Id {
    match zone {
        Zone::Actions => widget::Id::new("detail-actions"),
        Zone::Shots => widget::Id::new("detail-shots"),
        Zone::Similar => widget::Id::new("detail-similar"),
        Zone::Achievements => widget::Id::new("detail-achievements"),
    }
}

/// The screenshots' own row, which scrolls sideways.
pub fn shots_strip_id() -> widget::Id {
    widget::Id::new("detail-shots-strip")
}

/// The similar games' own row, which scrolls sideways too.
pub fn similar_strip_id() -> widget::Id {
    widget::Id::new("detail-similar-strip")
}

/// The detail page's own cursor: which row it is on, and where along it.
#[derive(Debug, Default)]
pub struct DetailFocus {
    pub zone: Zone,
    pub action: usize,
    pub shot: usize,
    pub similar: usize,
    /// The screenshot open over the whole window, if one is — see [`viewer`].
    pub viewing: Option<usize>,
}

/// The rows of the page the cursor stops on, top to bottom.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    #[default]
    Actions,
    Shots,
    /// The games like this one.
    Similar,
    /// The heading over the achievements, which opens and closes their list. Last, so that Down reads
    /// on through the open list.
    Achievements,
}

impl Zone {
    /// The rows a page has: the actions always, the screenshots, the similar games and the
    /// achievements where the game has any.
    pub fn of(shots: usize, similar: usize, achievements: u32) -> Vec<Zone> {
        let mut zones = vec![Zone::Actions];
        if shots > 0 {
            zones.push(Zone::Shots);
        }
        if similar > 0 {
            zones.push(Zone::Similar);
        }
        if achievements > 0 {
            zones.push(Zone::Achievements);
        }
        zones
    }
}

/// The actions the page offers. All four are drawn because the page is a poor thing without them —
/// it is where you decide what to do with a game — but what each one does depends on what this
/// device already has of it, and what this build can honestly do. See [`Action::pending_reason`].
///
/// Where the Kotlin page's fourth action is *Pin* — the exemption that keeps a game from being
/// evicted under the storage budget — this one is *Remove*. There is no budget here, so nothing
/// could ever evict a game and a pin would be a button with no opposite; removal is the actual
/// counterpart to a download, and it is what the space back is behind. Pin arrives with the budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Download,
    /// The game's saves and states — see [`crate::ui::saves`].
    Saves,
    /// The game's other builds, and the hacks and translations RomM keeps with it, to put one more on
    /// this device — what Download offered before there was one here. Only on a game with any.
    Versions,
    /// What RomM keeps beside the game — a manual, a soundtrack — to put on this device or take off
    /// it. Only on a game that has any, and only once the game is here.
    Extras,
    /// Which of the game's builds stands for it. Only on a game with more than one.
    MainVersion,
    Favourite,
    /// Keep it when a space budget makes room — see [`crate::downloads::storage`].
    Pin,
    /// Put it in Steam's library, or take it out — see [`crate::steam`].
    Steam,
    Remove,
    /// Start a playthrough of this game, from the save on this device or with nothing — see
    /// [`crate::sync::channels::begin`].
    NewPlaythrough,
}

impl Action {
    pub const ALL: [Action; 10] = [
        Action::Download,
        Action::Saves,
        // Beside the saves, which is what it is about, and before the actions about the game's
        // files rather than its progress.
        Action::NewPlaythrough,
        Action::Versions,
        Action::Extras,
        Action::MainVersion,
        Action::Favourite,
        Action::Pin,
        Action::Steam,
        Action::Remove,
    ];

    /// The actions the page draws, in order: all of them, but Extras only for a game with extras on
    /// this device to offer, Versions only for one with others to put beside the one here, and Main
    /// version only for one with several builds to choose between. Every other action is drawn either
    /// way and says why it can't, when it can't — a game with none of the three is most games, and a
    /// button that is never live is just noise.
    pub fn shown(extras: bool, versions: bool, main_version: bool) -> Vec<Action> {
        Self::ALL
            .into_iter()
            .filter(|action| match action {
                Action::Extras => extras,
                Action::Versions => versions,
                Action::MainVersion => main_version,
                _ => true,
            })
            .collect()
    }

    fn label(self, sync: &SyncState, pinned: bool, missing: bool, in_steam: bool, favourite: bool) -> String {
        match self {
            Action::Download if missing && matches!(sync, SyncState::RemoteOnly | SyncState::Failed(_)) => {
                "Missing on RomM".into()
            }
            Action::Download => match sync {
                SyncState::Installed => "▶  Play".into(),
                SyncState::UpdateAvailable => "Update".into(),
                SyncState::Downloading(progress) => {
                    format!("Downloading… {}%", (progress * 100.0) as i32)
                }
                SyncState::Unpacking(progress) => format!("Unpacking… {}%", (progress * 100.0) as i32),
                SyncState::Failed(_) => "Try again".into(),
                SyncState::RemoteOnly => "Download".into(),
            },
            Action::Saves => "Saves & states".into(),
            Action::Versions => "Other versions".into(),
            Action::Extras => "Extras".into(),
            Action::MainVersion => "Main version".into(),
            // The word carries it, as the Kotlin app has it: a heart glyph comes from a fallback
            // face, set tight against the word.
            Action::Favourite => if favourite { "Favourited".into() } else { "Favourite".into() },
            Action::Pin => if pinned { "Pinned".into() } else { "Pin".into() },
            Action::Steam => if in_steam { "In Steam".into() } else { "Add to Steam".into() },
            Action::Remove => "Remove".into(),
            Action::NewPlaythrough => "New playthrough".into(),
        }
    }

    /// What pressing this cannot do for a game in `sync`, and why. None means it is live.
    ///
    /// State-dependent because two of the four change meaning with it: Download becomes Play once the
    /// game is here, and Remove is live only then. Saying so on the button is the point — a button that lies about what it will do is
    /// worse than one that admits it.
    ///
    /// `missing` is a game RomM holds no file for in any build — gone from its disk since it was
    /// scanned, or never there — so a download has nothing to fetch.
    pub fn pending_reason(self, sync: &SyncState, missing: bool) -> Option<&'static str> {
        match (self, sync) {
            (Action::Download, SyncState::RemoteOnly | SyncState::Failed(_)) if missing => {
                Some("isn't on RomM's disk, so there is nothing to download — rescan its platform in RomM")
            }
            (Action::Download | Action::Saves | Action::MainVersion | Action::Favourite, _) => None,
            // Not while the game itself is being fetched: both would write the one record of it.
            (Action::Extras, s) if s.is_busy() => Some("is downloading — its extras can be picked once that's done"),
            (Action::Versions, s) if s.is_here() => None,
            (Action::Versions, _) => Some("isn't on this device yet — Download asks which version to get"),
            (Action::Extras, s) if s.is_here() => None,
            (Action::Extras, _) => Some("isn't on this device, and its extras go in beside it"),
            (Action::Steam, _) if !cfg!(target_os = "linux") => Some("can only be added to Steam on Linux in this build"),
            (Action::Steam, s) if s.is_here() => None,
            (Action::Steam, _) => Some("isn't on this device, so there's nothing for Steam to start"),
            (Action::Pin, s) if s.is_here() => None,
            (Action::Pin, _) => Some("isn't on this device, so there's nothing to keep"),
            (Action::Remove, SyncState::Installed | SyncState::UpdateAvailable | SyncState::Failed(_)) => None,
            (Action::Remove, _) => Some("isn't on this device, so there's nothing to remove"),
            // A playthrough is this device's: which one it is on is recorded against the save
            // here, whether that save goes up as the first moment or is set aside for a clean
            // start. So the game has to be on this device; what is on RomM is not enough.
            (Action::NewPlaythrough, s) if s.is_here() => None,
            (Action::NewPlaythrough, _) => Some("isn't on this device, so there's nothing here to start a playthrough on"),
        }
    }
}

pub struct DetailContext<'a> {
    pub game: &'a Game,
    pub system_name: &'a str,
    pub system_total: usize,
    pub covers: &'a Covers,
    /// What this device has of each game — see [`crate::downloads`]. The whole action row reads
    /// off it, so the page is rebuilt as a download's progress arrives.
    pub downloads: &'a Downloads,
    pub focus: &'a DetailFocus,
    pub host: &'a str,
    /// Where the cursor sits in the system, so the header can say "3 of 374".
    pub position: Option<usize>,
    /// The game's save channels on RomM, once asked — the stats strip counts them.
    pub saves: Option<&'a crate::sync::game_saves::GameChannels>,
    /// One of its builds is in Steam's library, added from here.
    pub in_steam: bool,
    /// One of its builds is in RomM's favourites.
    pub favourite: bool,
    /// RetroAchievements' list for the game, once asked; None while it is on its way, or for a game
    /// with none.
    pub achievements: Option<&'a Result<std::sync::Arc<crate::library::achievements::GameAchievements>, String>>,
    /// RomM has extras of the build on this device to offer — see [`Action::Extras`].
    pub extras: bool,
    /// RomM has others of the game to put beside the one here — see [`Action::Versions`].
    pub versions: bool,
    /// The game has several builds, one of which stands for it — see [`Action::MainVersion`].
    pub main_version: bool,
    /// The games like this one that are in the library, best first; none until RomM has said.
    pub similar: Vec<&'a Game>,
    /// For the similar games' systems, and the shapes of their covers.
    pub library: &'a crate::library::Library,
    /// The achievements' list is open under its heading.
    pub achievements_open: bool,
    /// For dates: a game played this year says "1 Oct", one played before says the year too.
    pub this_year: i64,
}

/// How the page darkens left to right over the game's picture: further across than Home's, since
/// the facts beside the cover run most of the way over.
pub const SHADE: [(f32, f32); 4] = [(0.0, 1.0), (0.45, 0.94), (0.7, 0.55), (0.92, 0.0)];

/// Where the game's picture behind the page fades out, from the top of the window: under the row of
/// actions, so what is read below it — the screenshots, the description, the achievements — is on
/// the plain ground.
pub const PICTURE_ENDS: f32 = crate::ui::tab_bar::TAB_BAR_HEIGHT + 400.0;

pub fn detail_view<'a>(ctx: &DetailContext<'a>) -> Element<'a, Message> {
    let game = ctx.game;

    // The actions under the cover, across the page, rather than beside it under the facts: a wide
    // box's cover leaves the facts too little room to hold a row of buttons as well, and they wrapped
    // into two and three rows there.
    let mut page = column![
        back_link(ctx),
        Space::new().height(Length::Fixed(12.0)),
        row![art_panel(ctx), Space::new().width(Length::Fixed(28.0)), facts(ctx)].align_y(Alignment::Start),
        Space::new().height(Length::Fixed(24.0)),
        container(actions(ctx)).id(part_id(Zone::Actions)),
    ];
    for section in [screenshots(ctx), about(game), similar(ctx), achievements(ctx)].into_iter().flatten() {
        page = page.push(Space::new().height(Length::Fixed(SECTION_GAP))).push(section);
    }
    let margin = crate::theme::MARGIN;
    let page = page
        .push(Space::new().height(Length::Fixed(SECTION_GAP)))
        .padding(Padding { top: 8.0, right: margin, bottom: 0.0, left: margin });

    // On the game's own picture and light, drawn under the header by the window — see
    // `crate::ui::home::stage`.
    column![
        scrollable(page)
            .id(detail_id())
            .on_scroll(|viewport| Message::DetailScrolled(viewport.absolute_offset().y))
            .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::new().width(4).scroller_width(4).margin(4)))
            .width(Length::Fill)
            .height(Length::Fill),
        hints(ctx),
    ]
    .into()
}

fn back_link<'a>(ctx: &DetailContext<'a>) -> Element<'a, Message> {
    let where_ = match ctx.position {
        Some(i) => format!("←  {} · {} of {}", ctx.system_name, i + 1, ctx.system_total),
        None => format!("←  {} · {} games", ctx.system_name, ctx.system_total),
    };
    button(text(where_).size(theme::text_size::BODY_MEDIUM).color(alpha(theme::INK, 0.72)))
        .padding([4, 2])
        .on_press(Message::Back)
        .style(crate::ui::style::link)
        .into()
}

/// The cover, rounded and stood off the page by its shadow, as Home's cover card is. Glass where
/// there is none yet.
fn art_panel<'a>(ctx: &DetailContext<'a>) -> Element<'a, Message> {
    let cover = ctx.game.cover_url.as_deref().and_then(|url| ctx.covers.feature(url));
    let ratio = cover.as_ref().map(|(_, meta)| meta.ratio).unwrap_or(0.71);
    let width = COVER_H * ratio;
    let art: Element<Message> = match cover {
        Some((handle, _)) => image(handle)
            .content_fit(ContentFit::Cover)
            .width(Length::Fixed(width))
            .height(Length::Fixed(COVER_H))
            .border_radius(12.0)
            .into(),
        None => Space::new().width(Length::Fixed(width)).height(Length::Fixed(COVER_H)).into(),
    };
    container(art)
        .style(|_| container::Style {
            background: Some(Background::Color(glass(0.06))),
            border: Border { color: glass(0.10), width: 1.0, radius: 12.0.into() },
            shadow: Shadow { color: alpha(Color::BLACK, 0.5), offset: Vector::new(0.0, 18.0), blur_radius: 40.0 },
            ..Default::default()
        })
        .into()
}

/// Beside the cover: where the game stands on this device and when it was played, its name, its
/// rating and what it is, and the figures worth knowing.
fn facts<'a>(ctx: &DetailContext<'a>) -> Element<'a, Message> {
    let game = ctx.game;
    let size = crate::ui::home::title_size(&game.title);

    // The rating, then what the game *is* — which build, year, genres — and where this player
    // stands with it, as marked in RomM.
    let mut what = row![].spacing(8).align_y(Alignment::Center);
    if let Some(rating) = game.rating {
        // Five glyphs, filled up to the rating. A half star would need a third glyph; the number
        // beside it carries the precision that rounding loses.
        let filled = rating.round() as usize;
        what = what.push(
            row![
                text((0..5).map(|i| if i < filled { '★' } else { '☆' }).collect::<String>()).size(16.0).color(theme::STAR),
                text(format!("{rating:.1}")).size(15.0).color(alpha(theme::INK, 0.88)),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        );
        what = what.push(Space::new().width(Length::Fixed(6.0)));
    }
    for words in [game.build.clone(), game.year.map(|y| y.to_string())]
        .into_iter()
        .flatten()
        .chain(game.genres.iter().take(2).map(|g| crate::ui::home::short_genre(g).to_string()))
        .chain(game.status.map(|s| s.label().to_string()))
        .chain(game.now_playing.then(|| "Now playing".to_string()))
        .chain(game.backlogged.then(|| "On the backlog".to_string()))
    {
        what = what.push(crate::ui::home::tag(words, false));
    }
    // Which playthrough a sync of this game would take, where that is worth saying — see
    // [`crate::sync::game_saves::GameChannels::playthrough_to_name`]. Filled, because it is this device's
    // own standing, like the eyebrow's: a playthrough is taken per device, and another device may
    // be on another.
    if let Some(label) = ctx.saves.and_then(|saves| saves.playthrough_to_name()) {
        what = what.push(crate::ui::home::tag(format!("Playthrough: {label}"), true));
    }

    column![
        eyebrow(ctx),
        Space::new().height(Length::Fixed(10.0)),
        text(game.title.as_str()).size(size).font(theme::DISPLAY).line_height(iced::widget::text::LineHeight::Relative(1.05)).color(theme::INK),
        Space::new().height(Length::Fixed(12.0)),
        what.wrap().vertical_spacing(8.0),
        Space::new().height(Length::Fixed(16.0)),
        stats(ctx),
    ]
    .width(Length::Fill)
    .into()
}

/// Where the game stands on this device, as a tag — filled while it is here or on its way — then its
/// system and when it was last played.
fn eyebrow<'a>(ctx: &DetailContext<'a>) -> Element<'a, Message> {
    let (words, filled) = match ctx.downloads.state_of(ctx.game.builds()) {
        SyncState::Installed => ("ON THIS DEVICE".to_string(), true),
        SyncState::UpdateAvailable => ("UPDATE ON ROMM".to_string(), true),
        SyncState::Downloading(progress) => (format!("DOWNLOADING {}%", (progress * 100.0) as i32), true),
        SyncState::Unpacking(progress) => (format!("UNPACKING {}%", (progress * 100.0) as i32), true),
        SyncState::Failed(_) => ("DOWNLOAD FAILED".to_string(), false),
        SyncState::RemoteOnly => ("ON ROMM".to_string(), false),
    };
    let played = match ctx.game.last_played.as_deref().and_then(|played| crate::library::short_date(played, ctx.this_year)) {
        Some(day) => format!("Played {day}"),
        None => "Never played".to_string(),
    };
    row![
        crate::ui::home::tag(words, filled),
        text(format!("{}  ·  {played}", ctx.system_name).to_uppercase()).size(13.0).font(theme::SEMIBOLD).color(alpha(theme::INK, 0.82)),
    ]
    .spacing(12)
    .height(Length::Fixed(26.0))
    .align_y(Alignment::Center)
    .into()
}

/// The figures, on a strip of glass. Each names a fact and gives it, and a fact this build cannot
/// know says so rather than showing a confident zero.
fn stats<'a>(ctx: &DetailContext<'a>) -> Element<'a, Message> {
    let game = ctx.game;
    let cells = [
        ("PUBLISHER", game.companies.first().cloned().unwrap_or_else(|| "Unknown".into())),
        ("PLAYERS", game.players.clone().unwrap_or_else(|| "-".into())),
        ("SIZE", game.size_label().unwrap_or_else(|| "-".into())),
        // RomM's counts, once it has answered. Until then a dash: a 0 would claim it holds none.
        ("PLAYTHROUGHS", ctx.saves.map_or_else(|| "-".into(), |s| s.channels.len().to_string())),
        ("SAVES", ctx.saves.map_or_else(|| "-".into(), |s| s.channels.iter().map(|c| c.snapshot_count).sum::<i64>().to_string())),
        // The main story, by HowLongToBeat's players; N/A when RomM has not matched the game there.
        ("HOW LONG TO BEAT", game.beat_label()),
    ];

    let mut strip = row![].spacing(28);
    for (label, value) in cells {
        strip = strip.push(
            column![
                text(label).size(10.0).font(theme::BOLD).color(alpha(theme::INK, 0.55)),
                text(value).size(16.0).font(theme::MEDIUM).color(theme::INK),
            ]
            .spacing(3),
        );
    }
    // Wrapped, for the facts beside a wide box's cover.
    container(strip.wrap().vertical_spacing(10.0))
        .padding([10, 18])
        .style(|_| container::Style {
            background: Some(Background::Color(glass(0.05))),
            border: Border { color: glass(0.10), width: 1.0, radius: 14.0.into() },
            ..Default::default()
        })
        .into()
}

/// The actions, as Home's spotlight has them: the first in the accent, as its View is, the rest on
/// glass, and the one under the cursor ringed in the brightest ink.
fn actions<'a>(ctx: &DetailContext<'a>) -> Element<'a, Message> {
    let state = ctx.downloads.state_of(ctx.game.builds());
    let pinned = ctx.downloads.installed_builds(ctx.game.builds()).iter().any(|i| i.pinned);
    let mut buttons = row![].spacing(12);
    let shown = Action::shown(ctx.extras, ctx.versions, ctx.main_version);
    for (i, action) in shown.iter().enumerate() {
        let primary = i == 0;
        // Held to the row: a button that went (Extras, with the game) can leave the cursor past it.
        let lit = ctx.focus.zone == Zone::Actions && ctx.focus.action.min(shown.len() - 1) == i;
        let label = action.label(&state, pinned, ctx.game.missing(), ctx.in_steam, ctx.favourite);
        // A running download is inert: the percentage is the progress, and a second press on the
        // one button the thumb is already resting on should not be a cancel found by accident.
        let running = *action == Action::Download && state.is_busy();
        let mut press = button(container(text(label).size(16.0).font(if primary { theme::BOLD } else { theme::MEDIUM })).center_y(Length::Fill))
            .height(Length::Fixed(52.0))
            .padding([0, 22]);
        if !running {
            press = press.on_press(Message::DetailAction(*action));
        }
        buttons = buttons.push(press.style(crate::ui::style::spotlight(primary, lit)));
    }
    // Wrapped, so the row never runs off a narrow window or a large UI scale.
    buttons.wrap().vertical_spacing(12.0).into()
}

/// What A does where the cursor is, and that B goes back, said quietly at the foot of the page.
fn hints<'a>(ctx: &DetailContext<'a>) -> Element<'a, Message> {
    let press = match ctx.focus.zone {
        Zone::Actions => {
            let shown = Action::shown(ctx.extras, ctx.versions, ctx.main_version);
            let state = ctx.downloads.state_of(ctx.game.builds());
            let pinned = ctx.downloads.installed_builds(ctx.game.builds()).iter().any(|i| i.pinned);
            let action = shown[ctx.focus.action.min(shown.len() - 1)];
            // The button's own words, less the play glyph some carry.
            let label = action.label(&state, pinned, ctx.game.missing(), ctx.in_steam, ctx.favourite);
            let label = label.trim_start_matches(['▶', ' ']).to_string();
            Some(label)
        }
        Zone::Shots => Some("View".to_string()),
        Zone::Similar => Some("Open".to_string()),
        Zone::Achievements => Some(if ctx.achievements_open { "Hide" } else { "Show" }.to_string()),
    };
    let mut hints: Vec<(&str, String)> = press.map(|words| ("A", words)).into_iter().collect();
    hints.push(("B", "Back".to_string()));
    crate::ui::tab_bar::hint_line(hints)
}

/// A section's name over it, as Home names its shelves.
fn heading<'a>(words: &'a str) -> Element<'a, Message> {
    text(words).size(20.0).font(theme::DISPLAY).color(theme::INK).into()
}

fn about<'a>(game: &'a Game) -> Option<Element<'a, Message>> {
    let summary = game.summary.as_deref()?;
    Some(
        column![
            heading("About"),
            Space::new().height(Length::Fixed(12.0)),
            text(summary.to_string()).size(16.0).line_height(iced::widget::text::LineHeight::Relative(1.5)).color(alpha(theme::INK, 0.76)),
        ]
        .into(),
    )
}

/// A badge's size in the Achievements list, and how many rows it shows before saying how many more.
pub const BADGE: f32 = 48.0;
pub const ACHIEVEMENTS_SHOWN: usize = 60;

/// RetroAchievements' list for the game: each one's badge, title, what it asks, its points and
/// how many players have it — the last being the only rarity RomM carries — and, with an account
/// linked, which this player has: earned ones lit with the day they were earned, the rest locked.
///
/// Folded under a heading that says how many there are and how far along this player is, until it
/// is opened: a list that runs to dozens of rows is not what most visits to the page are for.
fn achievements<'a>(ctx: &DetailContext<'a>) -> Option<Element<'a, Message>> {
    let count = ctx.game.achievements as usize;
    if count == 0 {
        return None;
    }
    let open = ctx.achievements_open;
    let summary = match ctx.achievements {
        Some(Ok(game)) => {
            let points: i64 = game.list.iter().filter_map(|a| a.points).sum();
            match game.linked {
                // RetroAchievements' own count; earned points are not given, since a badge several
                // achievements share does not say which of them it was — see `achievements`.
                Some(true) => format!("{} of {} earned · {} points", game.earned_count(), game.list.len(), thousands(points)),
                _ => format!("{} · {} points", game.list.len(), thousands(points)),
            }
        }
        _ => count.to_string(),
    };
    let chevron = if open { lucide::chevron_up() } else { lucide::chevron_down() };
    let quiet = alpha(theme::INK, 0.68);
    let heading = button(
        row![
            lucide::trophy().size(18.0).color(theme::STAR),
            text("Achievements").size(20.0).font(theme::DISPLAY),
            text(summary).size(14.0).color(quiet).width(Length::Fill),
            text(if open { "Hide" } else { "Show" }).size(14.0).color(quiet),
            chevron.size(18.0).color(quiet),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([14, 20])
    .on_press(Message::ToggleAchievements)
    .style(crate::ui::style::glass_row(ctx.focus.zone == Zone::Achievements, 16.0));
    let heading = container(heading).id(part_id(Zone::Achievements));
    if !open {
        return Some(heading.into());
    }
    let body = match ctx.achievements {
        None => muted("Asking RomM…".into()),
        Some(Err(why)) => muted(why.clone()),
        Some(Ok(game)) => achievement_rows(ctx, game),
    };
    Some(column![heading, Space::new().height(Length::Fixed(14.0)), body].into())
}

/// The opened list: a note to link an account where none is, then a row per achievement.
fn achievement_rows<'a>(ctx: &DetailContext<'a>, game: &crate::library::achievements::GameAchievements) -> Element<'a, Message> {
    let list = &game.list;
    let mut rows = column![].spacing(8);
    for achievement in list.iter().take(ACHIEVEMENTS_SHOWN) {
        let earned = game.earned(achievement);
        let locked = game.locked(achievement);
        let badge: Element<Message> = match achievement_badge(achievement, locked, ctx.host).and_then(|url| ctx.covers.handle(&url).cloned()) {
            Some(handle) => image(handle)
                .content_fit(ContentFit::Contain)
                .width(Length::Fixed(BADGE))
                .height(Length::Fixed(BADGE))
                .opacity(if locked { 0.55_f32 } else { 1.0 })
                .into(),
            None => container(Space::new())
                .width(Length::Fixed(BADGE))
                .height(Length::Fixed(BADGE))
                .style(|_| container::Style {
                    background: Some(Background::Color(glass(0.06))),
                    border: Border { radius: 8.0.into(), ..Default::default() },
                    ..Default::default()
                })
                .into(),
        };
        let ink = if locked { alpha(theme::INK, 0.72) } else { theme::INK };
        let mut words = column![text(achievement.title.clone()).size(theme::text_size::BODY_LARGE).font(theme::MEDIUM).color(ink)].spacing(2);
        if let Some(description) = achievement.description.as_deref().filter(|d| !d.trim().is_empty()) {
            words = words.push(
                text(description.to_string())
                    .size(14.0)
                    .color(alpha(theme::INK, if locked { 0.5 } else { 0.68 })),
            );
        }
        let mut figures = column![].align_x(Alignment::End).spacing(2);
        if let Some(points) = achievement.points {
            figures = figures.push(
                text(format!("{points} pts"))
                    .size(theme::text_size::LABEL_LARGE)
                    .font(theme::SEMIBOLD)
                    .color(if locked { alpha(theme::INK, 0.5) } else { theme::ACCENT_400 }),
            );
        }
        match earned {
            // The day is enough: the time is RetroAchievements' server's, not this device's.
            Some(earned) => {
                let day = earned.date.as_deref().map(|d| d.split([' ', 'T']).next().unwrap_or(d).to_string()).unwrap_or_default();
                let mode = if earned.date_hardcore.is_some() { " · hardcore" } else { "" };
                figures = figures.push(
                    text(format!("✓ earned {day}{mode}")).size(theme::text_size::LABEL_LARGE).color(theme::IN_SYNC),
                );
            }
            None => {
                if let Some(awarded) = achievement.num_awarded {
                    figures = figures.push(muted(format!("{} players", thousands(awarded))));
                }
            }
        }
        let lit = earned.is_some();
        rows = rows.push(
            container(row![badge, words.width(Length::Fill), figures].spacing(14).align_y(Alignment::Center))
                .padding([10, 16])
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(glass(if locked { 0.03 } else { 0.06 }))),
                    border: Border { color: if lit { alpha(theme::IN_SYNC, 0.5) } else { glass(0.10) }, width: 1.0, radius: 14.0.into() },
                    ..Default::default()
                }),
        );
    }
    if list.len() > ACHIEVEMENTS_SHOWN {
        rows = rows.push(muted(format!("and {} more", list.len() - ACHIEVEMENTS_SHOWN)));
    }
    if game.linked == Some(false) {
        return column![
            muted("Link a RetroAchievements account to your user in RomM to see which ones you have.".into()),
            Space::new().height(Length::Fixed(10.0)),
            rows,
        ]
        .into();
    }
    rows.into()
}

/// Where an achievement's badge is — the greyed one for a `locked` achievement: RomM's own copy
/// when it kept one, RetroAchievements' otherwise.
pub fn achievement_badge(achievement: &crate::romm::models::Achievement, locked: bool, host: &str) -> Option<String> {
    let (path, url) = if locked {
        (achievement.badge_path_lock.as_deref(), achievement.badge_url_lock.as_deref())
    } else {
        (achievement.badge_path.as_deref(), achievement.badge_url.as_deref())
    };
    match path.filter(|p| !p.is_empty()) {
        Some(path) if path.starts_with("http") => Some(path.to_string()),
        Some(path) => Some(format!("{}{}", host.trim_end_matches('/'), path)),
        None => url.filter(|u| !u.is_empty()).map(str::to_string),
    }
}

fn muted<'a>(line: String) -> Element<'a, Message> {
    text(line).size(theme::text_size::LABEL_LARGE).color(theme::TEXT_MUTED).into()
}

/// 19293 → "19,293".
fn thousands(n: i64) -> String {
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// The screenshots the page shows: the first [`SHOTS_SHOWN`] of the game's, of those that have
/// arrived. What the cursor walks and the viewer steps through.
pub fn shown_shots<'g>(game: &'g Game, covers: &Covers) -> Vec<&'g String> {
    game.screenshots.iter().take(SHOTS_SHOWN).filter(|url| covers.handle(url).is_some()).collect()
}

/// How wide screenshot `url` is drawn in its row: its own shape, at the row's height.
fn shot_width(covers: &Covers, url: &str) -> f32 {
    SCREENSHOT_H * covers.meta(url).map_or(4.0 / 3.0, |meta| meta.ratio)
}

/// Where shown screenshot `index` sits along its row, left and right, ring and all — for scrolling
/// the row to it.
pub fn shot_span(game: &Game, covers: &Covers, index: usize) -> (f32, f32) {
    let shots = shown_shots(game, covers);
    let tile = |url: &String| shot_width(covers, url) + 2.0 * SHOT_INSET;
    let left: f32 = shots.iter().take(index).map(|url| tile(url) + SHOT_GAP).sum();
    (left, left + shots.get(index).map_or(0.0, |url| tile(url)))
}

/// The screenshots in a row that scrolls sideways, each one a button that opens it over the whole
/// window. The cursor's is ringed in the brightest ink, as a tile on Home is.
fn screenshots<'a>(ctx: &DetailContext<'a>) -> Option<Element<'a, Message>> {
    let shots = shown_shots(ctx.game, ctx.covers);
    if shots.is_empty() {
        return None;
    }
    let cursor = (ctx.focus.zone == Zone::Shots).then(|| ctx.focus.shot.min(shots.len() - 1));

    let mut strip = row![].spacing(SHOT_GAP);
    for (i, url) in shots.into_iter().enumerate() {
        let Some(handle) = ctx.covers.handle(url) else { continue };
        let lit = cursor == Some(i);
        strip = strip.push(
            button(
                image(handle.clone())
                    .content_fit(ContentFit::Cover)
                    .width(Length::Fixed(shot_width(ctx.covers, url)))
                    .height(Length::Fixed(SCREENSHOT_H))
                    .border_radius(6.0),
            )
            .padding(SHOT_INSET)
            .on_press(Message::ViewShot(i))
            .style(tile_style(lit)),
        );
    }

    Some(
        container(column![
            heading("Screenshots"),
            Space::new().height(Length::Fixed(12.0)),
            sideways(strip, shots_strip_id()),
        ])
        .id(part_id(Zone::Shots))
        .into(),
    )
}

/// Where similar game `index`'s card sits along its row, left and right, ring and all — for scrolling
/// the row to it.
pub fn similar_span(games: &[&Game], covers: &Covers, library: &crate::library::Library, index: usize) -> (f32, f32) {
    let card = |game: &Game| home::card_width(game, home::COVER_H, covers, library) + 2.0 * SHOT_INSET;
    let left: f32 = games.iter().take(index).map(|game| card(game) + CARD_GAP).sum();
    (left, left + games.get(index).map_or(0.0, |game| card(game)))
}

/// The games on the server most like this one, in a row that scrolls sideways: each a cover over its
/// name and system, and a way to its page. Named, unlike a shelf's on Home, which has a spotlight to
/// say what the cursor is on.
fn similar<'a>(ctx: &DetailContext<'a>) -> Option<Element<'a, Message>> {
    if ctx.similar.is_empty() {
        return None;
    }
    let cursor = (ctx.focus.zone == Zone::Similar).then(|| ctx.focus.similar.min(ctx.similar.len() - 1));

    let mut strip = row![].spacing(CARD_GAP);
    for (i, game) in ctx.similar.iter().copied().enumerate() {
        let lit = cursor == Some(i);
        let width = home::card_width(game, home::COVER_H, ctx.covers, ctx.library);
        let system = ctx.library.system_name(&game.system_id);
        let art: Element<Message> = match game.cover_url.as_deref().and_then(|url| ctx.covers.handle(url)) {
            Some(handle) => image(handle.clone())
                .content_fit(ContentFit::Cover)
                .width(Length::Fixed(width))
                .height(Length::Fixed(home::COVER_H))
                .border_radius(6.0)
                .into(),
            None => home::placeholder(game, system, 14.0, if lit { 1.0 } else { 0.0 }),
        };
        let cover = container(home::badged(art, &ctx.downloads.state_of(game.builds())))
            .width(Length::Fixed(width))
            .height(Length::Fixed(home::COVER_H));
        let line = |words: &str, size: f32| {
            text(home::truncate(words, home::chars_across(width, size))).size(size).wrapping(iced::widget::text::Wrapping::None)
        };
        let card = button(cover).padding(SHOT_INSET).on_press(Message::OpenDetail(game.rom_id)).style(tile_style(lit));
        strip = strip.push(
            column![
                card,
                container(column![
                    line(&game.title, 14.0).font(theme::MEDIUM).color(if lit { theme::INK } else { alpha(theme::INK, 0.82) }),
                    line(system, 12.0).color(alpha(theme::INK, 0.55)),
                ])
                .padding([0.0, SHOT_INSET]),
            ]
            .spacing(5),
        );
    }

    Some(
        container(column![
            heading("Similar games"),
            Space::new().height(Length::Fixed(12.0)),
            sideways(strip, similar_strip_id()),
        ])
        .id(part_id(Zone::Similar))
        .into(),
    )
}

/// A row that scrolls sideways, with its bar under it.
fn sideways<'a>(strip: iced::widget::Row<'a, Message>, id: widget::Id) -> Element<'a, Message> {
    scrollable(strip)
        .id(id)
        .on_scroll(|_| Message::Scrolled)
        .direction(scrollable::Direction::Horizontal(scrollable::Scrollbar::new().width(5).scroller_width(5).spacing(6)))
        .width(Length::Fill)
        .into()
}

/// The ring round a picture in one of the page's rows: the brightest ink under the cursor, as a tile
/// on Home has, and the muted accent under the pointer.
fn tile_style(lit: bool) -> impl Fn(&iced::Theme, button::Status) -> button::Style {
    move |_, status| button::Style {
        background: None,
        border: Border {
            color: if lit {
                theme::INK
            } else if matches!(status, button::Status::Hovered) {
                theme::FOCUS_RING
            } else {
                Color::TRANSPARENT
            },
            width: 2.0,
            radius: (6.0 + SHOT_INSET).into(),
        },
        ..Default::default()
    }
}

/// Screenshot `index` of the page's over the whole window, as large as fits: the full-size copy
/// once it has come — see [`crate::covers::Kind::Full`] — and the row's until then.
///
/// Arrows either side step to the one before and after; Left and Right do the same on the pad.
/// A click anywhere else closes it, as B does.
pub fn viewer<'a>(game: &'a Game, covers: &'a Covers, index: usize) -> Element<'a, Message> {
    let shots = shown_shots(game, covers);
    let index = index.min(shots.len().saturating_sub(1));
    let picture: Element<Message> = match shots.get(index) {
        Some(url) => match covers.handle(&crate::covers::key(url, crate::covers::Kind::Full)).or_else(|| covers.handle(url)) {
            Some(handle) => image(handle.clone()).content_fit(ContentFit::Contain).width(Length::Fill).height(Length::Fill).into(),
            None => Space::new().into(),
        },
        None => Space::new().into(),
    };

    let arrow = |icon: iced::widget::Text<'a>, to: Option<usize>| -> Element<'a, Message> {
        let Some(to) = to else { return Space::new().width(Length::Fixed(48.0)).into() };
        button(container(icon.size(26.0).color(theme::INK)).center(Length::Fixed(48.0)))
            .padding(0)
            .on_press(Message::ViewShot(to))
            .style(|_, status| button::Style {
                background: Some(Background::Color(theme::glass(if matches!(status, button::Status::Hovered) { 0.16 } else { 0.08 }))),
                border: Border { color: theme::glass(0.14), width: 1.0, radius: 24.0.into() },
                text_color: theme::INK,
                ..Default::default()
            })
            .into()
    };
    let before = index.checked_sub(1);
    let after = (index + 1 < shots.len()).then_some(index + 1);
    let (side, end) = VIEWER_MARGIN;

    let count = text(format!("{} of {}", index + 1, shots.len())).size(theme::text_size::BODY_MEDIUM).color(theme::TEXT_SECONDARY);
    let close = button(
        row![crate::ui::tab_bar::glyph("B", false), text("Close").size(theme::text_size::BODY_MEDIUM)]
            .spacing(8)
            .align_y(Alignment::Center),
    )
    .padding([6, 12])
    .on_press(Message::CloseShot)
    .style(crate::ui::style::quiet);
    let top = row![count, Space::new().width(Length::Fill), close]
        .align_y(Alignment::Center)
        .height(Length::Fixed(end))
        .padding([0.0, side - 48.0]);
    let middle = row![
        container(arrow(lucide::chevron_left(), before)).center_x(Length::Fixed(side)),
        picture,
        container(arrow(lucide::chevron_right(), after)).center_x(Length::Fixed(side)),
    ]
    .align_y(Alignment::Center)
    .height(Length::Fill);

    mouse_area(
        container(column![top, middle, Space::new().height(Length::Fixed(end))])
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style { background: Some(Background::Color(alpha(theme::GROUND, 0.98))), ..Default::default() }),
    )
    .on_press(Message::CloseShot)
    .into()
}
