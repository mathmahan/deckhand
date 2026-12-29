//! The Saves page — one game's playthroughs as RomM holds them, reached from the game's detail
//! page.
//!
//! Two levels, because that is the shape RomM keeps and the shape a playthrough has. A **channel**
//! is one playthrough of one of the game's files; a **snapshot** is one moment in it, holding the
//! save and the states that belonged with it together. So the page lists the game's channels, and
//! going into one lists its history, newest first.
//!
//! The save and the states are not separate lists any more. They never moved separately: a state
//! made at the same moment as a save is part of the same moment, and a snapshot is the only record
//! that says so. Going back puts the whole moment back.
//!
//! On screen a snapshot is a **save**, which is what a player calls the thing they go back to. The
//! code keeps `snapshot`, and its comments *moment*, since here a save is the file inside one.
//!
//! Nothing here is invented: no playtime, no in-game location, since RomM's records carry neither.
//! What a row does say is whose device made the moment, whether this device is playing from it, and
//! whether anyone has pinned it — a pin being what keeps a snapshot past its channel's retention.
//!
//! Drawn on the game page's backdrop, the game's picture and light behind it: the two levels on the
//! Library's glass strip, walked by the triggers as well as Left and Right, the records as glass
//! rows lifted on the ink ring under the cursor, and the one under it on a glass card.

use iced::widget::text::Wrapping;
use iced::widget::{self as widget, button, column, container, image, row, scrollable, text, Space};
use iced::{Alignment, Background, Border, ContentFit, Element, Length, Padding};

use crate::app::Message;
use crate::covers::Covers;
use crate::downloads::human_bytes;
use crate::pages::saves::{Level, SavesFocus};
use crate::sync::game_saves::{GameChannels, History};
use crate::library::Game;
use crate::romm::models::{Channel, ScreenshotRef, Snapshot, SnapshotKind};
use crate::theme::{self, alpha, glass};
use crate::ui::home::truncate;

/// A row's height and the gap under it — fixed, so the cursor's scroll offset is computed.
const ROW_H: f32 = 72.0;
const ROW_GAP: f32 = 8.0;
const THUMB_W: f32 = 78.0;
const THUMB_H: f32 = 52.0;
/// How tall the preview's screenshot is drawn — and so the size the art is fetched at.
pub const PREVIEW_H: f32 = 270.0;
const LIST_W: f32 = 480.0;

pub fn list_id() -> widget::Id {
    widget::Id::new("saves-list")
}

/// Where the list scrolls for the cursor on `row`: that row a quarter of the list down.
pub fn scroll_offset(row: usize, list_h: f32) -> f32 {
    (row as f32 * (ROW_H + ROW_GAP) - list_h / 4.0).max(0.0)
}

/// A screenshot as a URL the art cache knows, when there is one.
pub fn screenshot_url(shot: Option<&ScreenshotRef>, host: &str) -> Option<String> {
    let path = shot?.download_path.as_deref().filter(|p| !p.trim().is_empty())?;
    Some(if path.starts_with("http://") || path.starts_with("https://") {
        path.to_string()
    } else {
        format!("{}/{}", host.trim_end_matches('/'), path.trim_start_matches('/'))
    })
}

/// A timestamp as the page says it: UTC, to the minute. RomM's records carry no zone of the
/// player's, so none is invented.
pub fn when(iso: Option<&str>) -> String {
    iso.and_then(crate::timestamps::parse_timestamp)
        .map(|t| {
            let stamp = crate::timestamps::format_timestamp(t);
            format!("{} {}", &stamp[..10], &stamp[11..16])
        })
        .unwrap_or_else(|| "—".to_string())
}

/// How many states a snapshot holds, over every core with one in its bank.
fn states_in(snapshot: &Snapshot) -> usize {
    snapshot.states.values().map(|slots| slots.len()).sum()
}

/// How much is in a playthrough: its saves, and the states it has now.
///
/// The states are its newest snapshot's, not a total over its history. A push carries forward
/// whatever states it doesn't replace, so adding them up would count one state again for every
/// save made after it. A playthrough with none says nothing of them, as [`holds`] doesn't.
fn how_much(channel: &Channel) -> String {
    let saves = match channel.snapshot_count {
        0 => return "nothing in it yet".to_string(),
        1 => "1 save".to_string(),
        n => format!("{n} saves"),
    };
    match channel.current.as_ref().map_or(0, states_in) {
        0 => saves,
        1 => format!("{saves}  ·  1 state"),
        n => format!("{saves}  ·  {n} states"),
    }
}

/// What a snapshot holds, in words: the save and how many states stood beside it.
pub fn holds(snapshot: &Snapshot) -> String {
    match (snapshot.save.is_some(), states_in(snapshot)) {
        (true, 0) => "The save".to_string(),
        (true, 1) => "The save and one state".to_string(),
        (true, n) => format!("The save and {n} states"),
        (false, 0) => "Nothing".to_string(),
        (false, 1) => "One state, no save".to_string(),
        (false, n) => format!("{n} states, no save"),
    }
}

/// Every byte RomM records for a snapshot — its save and its bank — when it records any.
fn size_of(snapshot: &Snapshot) -> Option<i64> {
    let save = snapshot.save.as_ref().and_then(|s| s.file_size_bytes);
    let states: i64 = snapshot.states.values().flat_map(|slots| slots.values()).filter_map(|s| s.file_size_bytes).sum();
    match (save, states) {
        (None, 0) => None,
        (save, states) => Some(save.unwrap_or(0) + states),
    }
}

pub struct SavesContext<'a> {
    pub game: &'a Game,
    /// None while RomM is being asked; the error when it could not be.
    pub channels: Option<&'a Result<std::sync::Arc<GameChannels>, String>>,
    /// The open channel's history, once asked for — see [`SavesContext::channels`].
    pub history: Option<&'a Result<std::sync::Arc<History>, String>>,
    pub focus: &'a SavesFocus,
    pub covers: &'a Covers,
    pub host: &'a str,
}

impl<'a> SavesContext<'a> {
    fn loaded(&self) -> Option<&'a GameChannels> {
        self.channels.and_then(|r| r.as_ref().ok()).map(std::sync::Arc::as_ref)
    }

    /// The channel the page has open.
    fn channel(&self) -> Option<&'a Channel> {
        let channels = self.loaded()?;
        channels.get(self.focus.channel(channels.channels.len()))
    }

    fn snapshots(&self) -> &'a [Snapshot] {
        self.history.and_then(|r| r.as_ref().ok()).map_or(&[], |h| h.snapshots.as_slice())
    }

    /// Whether this device is recorded as playing from `snapshot`.
    fn here(&self, snapshot: &Snapshot) -> bool {
        self.loaded().and_then(|c| c.device_id.as_deref()).is_some_and(|d| snapshot.held_by_device(d))
    }
}

pub fn saves_view<'a>(ctx: &SavesContext<'a>) -> Element<'a, Message> {
    let margin = crate::theme::MARGIN;
    let channels = ctx.loaded();
    let heading = match (ctx.focus.level, ctx.channel()) {
        (Level::History, Some(channel)) => label_of(channel),
        _ => "Playthroughs".to_string(),
    };

    let back = button(text(format!("←  {}", truncate(&ctx.game.title, 60))).size(theme::text_size::BODY_MEDIUM).color(alpha(theme::INK, 0.72)))
        .padding([4, 2])
        .on_press(Message::Back)
        .style(crate::ui::style::link);
    let top = column![
        back,
        Space::new().height(Length::Fixed(10.0)),
        row![crate::ui::home::tag("SAVES".into(), true), text("AS ROMM HOLDS THEM").size(13.0).font(theme::SEMIBOLD).color(alpha(theme::INK, 0.82))]
            .spacing(12)
            .align_y(Alignment::Center),
        Space::new().height(Length::Fixed(10.0)),
        text(truncate(&heading, 44)).size(40.0).font(theme::DISPLAY).color(theme::INK),
        Space::new().height(Length::Fixed(18.0)),
        levels(ctx, channels),
    ]
    .padding(Padding { top: 0.0, right: margin, bottom: 18.0, left: margin });

    let body: Element<Message> = match ctx.channels {
        None => note("Asking RomM…"),
        Some(Err(why)) => note(&format!("Couldn't read this game's playthroughs from RomM: {why}")),
        // A game RomM has no file for cannot have a channel at all, which is a different thing
        // from having none yet — and the only one of the two nothing here can fix.
        Some(Ok(channels)) if channels.channels.is_empty() && !channels.without.is_empty() => note(
            "RomM has no file of this game for a playthrough to hang off, so its saves can't sync. \
             A game whose files RomM has not scanned reads this way.",
        ),
        Some(Ok(channels)) if channels.channels.is_empty() => note(
            "No playthroughs on RomM for this game yet. One is made the first time a save of it syncs, \
             and keeps every save from then on.",
        ),
        Some(Ok(_)) => match ctx.focus.level {
            Level::Channels => two_panes(channel_rows(ctx), ctx.channel().map(|c| channel_card(c, ctx))),
            Level::History => history_pane(ctx),
        },
    };

    column![top, container(body).padding([0.0, margin]).height(Length::Fill), crate::ui::tab_bar::hint_line(hints(ctx))].into()
}

/// What the buttons do where the cursor is.
fn hints(ctx: &SavesContext<'_>) -> Vec<(&'static str, String)> {
    let mut hints = Vec::new();
    match ctx.focus.level {
        Level::Channels => {
            if let Some(saves) = ctx.loaded().filter(|c| !c.channels.is_empty()) {
                hints.push(("A", "Open it".to_string()));
                // Only on a playthrough this device could move to, and is not on already.
                let cursor = ctx.focus.channel(saves.channels.len());
                if let Some(channel) = saves.get(cursor)
                    && crate::sync::channels::takeable(channel)
                    && !saves.is_on(channel)
                {
                    hints.push(("X", "Play on in it".to_string()));
                }
            }
        }
        Level::History => {
            let rows = ctx.snapshots();
            let cursor = ctx.focus.row(rows.len());
            if let Some(snapshot) = rows.get(cursor) {
                hints.push(("A", "Go back to it".to_string()));
                hints.push(("X", if snapshot.is_pinned { "Unpin it".into() } else { "Pin it".to_string() }));
            }
        }
    }
    hints.push(("B", "Back".to_string()));
    hints
}

fn note<'a>(message: &str) -> Element<'a, Message> {
    container(text(message.to_string()).size(17.0).color(alpha(theme::INK, 0.82)))
        .padding(Padding { top: 12.0, ..Padding::ZERO })
        .width(Length::Fixed(LIST_W + 240.0))
        .into()
}

/// The list beside the card for the row under the cursor.
fn two_panes<'a>(rows: Option<Vec<Element<'a, Message>>>, card: Option<Element<'a, Message>>) -> Element<'a, Message> {
    let Some(rows) = rows else { return note("Nothing here.") };
    let mut list = column![].spacing(ROW_GAP);
    for each in rows {
        list = list.push(each);
    }
    let scroller = scrollable(column![list, Space::new().height(Length::Fixed(160.0))].padding(Padding { right: 14.0, ..Padding::ZERO }))
        .id(list_id())
        .on_scroll(|_| Message::Scrolled)
        .direction(scrollable::Direction::Vertical(scrollable::Scrollbar::new().width(4).scroller_width(4).margin(4)))
        .width(Length::Fixed(LIST_W))
        .height(Length::Fill);
    match card {
        Some(card) => row![scroller, card].spacing(24).into(),
        None => scroller.into(),
    }
}

/// The open channel's history, or why it is not there yet.
fn history_pane<'a>(ctx: &SavesContext<'a>) -> Element<'a, Message> {
    match ctx.history {
        None => note("Asking RomM for this playthrough's history…"),
        Some(Err(why)) => note(&format!("Couldn't read this playthrough's history: {why}")),
        Some(Ok(history)) if history.snapshots.is_empty() => {
            note("This playthrough has no saves in it yet. The next sync of this game makes the first.")
        }
        Some(Ok(_)) => {
            let rows = ctx.snapshots();
            let cursor = ctx.focus.row(rows.len());
            let built = rows.iter().enumerate().map(|(i, s)| snapshot_row(i, s, ctx, i == cursor)).collect();
            two_panes(Some(built), rows.get(cursor).map(|s| snapshot_card(s, ctx)))
        }
    }
}

/// The channel rows, the one under the cursor lit.
fn channel_rows<'a>(ctx: &SavesContext<'a>) -> Option<Vec<Element<'a, Message>>> {
    let channels = ctx.loaded()?;
    let cursor = ctx.focus.channel(channels.channels.len());
    Some(channels.channels.iter().enumerate().map(|(i, c)| channel_row(i, c, ctx, i == cursor)).collect())
}

/// The two levels, on the glass strip the Library's filters stand in, with the triggers that walk
/// them — as Left and Right do from the list.
fn levels<'a>(ctx: &SavesContext<'a>, channels: Option<&GameChannels>) -> Element<'a, Message> {
    use crate::ui::browse::{chip, key, strip};
    let count = channels.map(|c| c.channels.len());
    let all = match count {
        Some(n) => format!("Playthroughs  {n}"),
        None => "Playthroughs".to_string(),
    };
    let open = match ctx.channel() {
        Some(channel) => truncate(&label_of(channel), 24),
        None => "History".to_string(),
    };
    let here = ctx.focus.level;
    let pills = row![
        container(key("L2")).padding([0, 4]),
        chip(all, here == Level::Channels, false, Message::Nav(crate::input::Direction::Left)),
        chip(open, here == Level::History, false, Message::Nav(crate::input::Direction::Right)),
        container(key("R2")).padding([0, 4]),
    ]
    .spacing(4)
    .align_y(Alignment::Center);
    strip(pills)
}

/// What a channel is called on the page. RomM's own default is `default`, which says nothing to a
/// person, so the first playthrough reads as what it is.
fn label_of(channel: &Channel) -> String {
    match channel.label.trim() {
        "" | "default" => "First playthrough".to_string(),
        label => label.to_string(),
    }
}

/// A channel as a glass row: what it is called, how much is in it, and when it last moved.
fn channel_row<'a>(index: usize, channel: &Channel, ctx: &SavesContext<'a>, lit: bool) -> Element<'a, Message> {
    let mine = channel.current.as_ref().is_some_and(|c| ctx.here(c));
    let version = ctx.loaded().and_then(|c| c.version_of(channel)).map(|v| truncate(&v.label, 30));
    let detail = [
        version,
        Some(how_much(channel)),
        (!channel.is_own).then(|| format!("{}'s", channel.owner_username)),
        channel.is_hardcore.then(|| "hardcore".to_string()),
        channel.is_public.then(|| "shared".to_string()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("  ·  ");

    let mut right = column![text(when(channel.updated_at.as_deref().or(channel.created_at.as_deref())))
        .size(13.0)
        .color(alpha(theme::INK, 0.8))
        .wrapping(Wrapping::None)]
    .spacing(6)
    .align_x(Alignment::End);
    if mine {
        right = right.push(text("PLAYING FROM THIS").size(10.0).font(theme::BOLD).color(theme::ACCENT_400));
    }

    let line = row![
        column![
            text(truncate(&label_of(channel), 34)).size(16.0).font(theme::SEMIBOLD).color(theme::INK).wrapping(Wrapping::None),
            text(detail).size(13.0).color(theme::TEXT_SECONDARY).wrapping(Wrapping::None),
        ]
        .spacing(3)
        .width(Length::Fill),
        right,
    ]
    .spacing(14)
    .align_y(Alignment::Center);

    button(container(line).height(Length::Fill).center_y(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fixed(ROW_H))
        .padding([0, 14])
        .on_press(Message::SavesChannel(index))
        .style(crate::ui::style::glass_row(lit, 14.0))
        .into()
}

/// A snapshot as a glass row: its picture small, when it was made and what it holds, and whether
/// this device plays from it.
fn snapshot_row<'a>(index: usize, snapshot: &Snapshot, ctx: &SavesContext<'a>, lit: bool) -> Element<'a, Message> {
    let detail = [
        Some(holds(snapshot)),
        snapshot.device.as_ref().and_then(|d| d.name.clone()).filter(|n| !n.is_empty()),
        size_of(snapshot).map(|b| human_bytes(b.max(0) as u64)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("  ·  ");

    let mut title = when(snapshot.created_at.as_deref());
    if snapshot.kind() == SnapshotKind::Branch {
        // A branch is a line someone else's device went down, kept rather than overwritten.
        title.push_str("  ·  branch");
    }

    let mut line = row![thumbnail(
        screenshot_url(snapshot.thumbnail.as_ref(), ctx.host).and_then(|u| ctx.covers.handle(&u).cloned())
    )]
    .spacing(14)
    .align_y(Alignment::Center);
    line = line.push(
        column![
            text(title).size(16.0).font(theme::SEMIBOLD).color(theme::INK).wrapping(Wrapping::None),
            text(detail).size(13.0).color(theme::TEXT_SECONDARY).wrapping(Wrapping::None),
        ]
        .spacing(3)
        .width(Length::Fill),
    );
    let mut right = column![].spacing(6).align_x(Alignment::End);
    if ctx.here(snapshot) {
        right = right.push(text("ON THIS DEVICE").size(10.0).font(theme::BOLD).color(theme::ACCENT_400));
    }
    if snapshot.is_pinned {
        right = right.push(text("PINNED").size(10.0).font(theme::BOLD).color(alpha(theme::INK, 0.7)));
    }
    line = line.push(right);

    // Centred in the row's height, which a thumbnail would otherwise be the only thing to set.
    button(container(line).height(Length::Fill).center_y(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fixed(ROW_H))
        .padding([0, 14])
        .on_press(Message::SavesRowClicked(index))
        .style(crate::ui::style::glass_row(lit, 14.0))
        .into()
}

fn thumbnail<'a>(handle: Option<image::Handle>) -> Element<'a, Message> {
    let inner: Element<Message> = match handle {
        // Whole, not cropped: screenshots come in every shape a console drew (8:7, 3:2, 4:3), and
        // a crop leans on the renderer clipping the image, which tiny-skia does not.
        Some(handle) => image(handle).content_fit(ContentFit::Contain).width(Length::Fixed(THUMB_W)).height(Length::Fixed(THUMB_H)).into(),
        None => Space::new().width(Length::Fixed(THUMB_W)).height(Length::Fixed(THUMB_H)).into(),
    };
    container(inner)
        .width(Length::Fixed(THUMB_W))
        .height(Length::Fixed(THUMB_H))
        .style(|_| container::Style {
            background: Some(Background::Color(alpha(theme::GROUND, 0.6))),
            border: Border { color: glass(0.10), width: 1.0, radius: 6.0.into() },
            ..Default::default()
        })
        .clip(true)
        .into()
}

/// The card both levels' previews are drawn on — smoked glass, since it stands on the game's
/// picture, which would show through clear glass and fight its own.
fn card<'a>(panel: widget::Column<'a, Message>) -> Element<'a, Message> {
    let card = container(panel).padding(18).width(Length::Fill).style(|_| container::Style {
        background: Some(Background::Color(alpha(theme::GROUND, 0.82))),
        border: Border { color: glass(0.10), width: 1.0, radius: 18.0.into() },
        ..Default::default()
    });
    // A scroll as insurance only: at the default scale it all fits, at the largest it may not.
    scrollable(column![card, Space::new().height(Length::Fixed(16.0))]).on_scroll(|_| Message::Scrolled).width(Length::Fill).height(Length::Fill).into()
}

/// One labelled fact, as the detail page states its own.
fn fact<'a>(label: &'static str, value: String) -> widget::Column<'a, Message> {
    column![text(label).size(11.0).font(theme::BOLD).color(alpha(theme::INK, 0.55)), text(value).size(16.0).color(theme::INK)].spacing(4)
}

/// The facts as a strip, wrapped — how many there are depends on the record, and the width on the
/// scale.
fn strip_of<'a>(cells: Vec<(&'static str, String)>) -> Element<'a, Message> {
    let mut strip = row![].spacing(32);
    for (label, value) in cells {
        strip = strip.push(fact(label, value));
    }
    strip.wrap().vertical_spacing(14.0).into()
}

/// A picture box of the preview's height, kept whether or not there is a picture, so walking the
/// list does not make the facts jump.
fn picture<'a>(handle: Option<image::Handle>, had_one: bool) -> Element<'a, Message> {
    let inner: Element<Message> = match handle {
        Some(handle) => image(handle).content_fit(ContentFit::Contain).height(Length::Fixed(PREVIEW_H)).into(),
        None => text(if had_one { "Loading the screenshot…" } else { "No screenshot was kept with this save." })
            .size(theme::text_size::BODY_MEDIUM)
            .color(theme::TEXT_SECONDARY)
            .into(),
    };
    container(inner)
        .width(Length::Fill)
        .height(Length::Fixed(PREVIEW_H))
        .center_x(Length::Fill)
        .center_y(Length::Fixed(PREVIEW_H))
        .style(|_| container::Style {
            background: Some(Background::Color(alpha(theme::GROUND, 0.6))),
            border: Border { radius: 12.0.into(), ..Default::default() },
            ..Default::default()
        })
        .clip(true)
        .into()
}

/// The channel under the cursor: its newest moment's picture, and what RomM records about the
/// playthrough.
fn channel_card<'a>(channel: &Channel, ctx: &SavesContext<'a>) -> Element<'a, Message> {
    let shot = channel.current.as_ref().and_then(|c| c.thumbnail.as_ref());
    let handle = screenshot_url(shot, ctx.host).and_then(|u| ctx.covers.handle(&u).cloned());
    let mut panel = column![picture(handle, shot.is_some())].spacing(18).width(Length::Fill);

    let mut cells: Vec<(&'static str, String)> = vec![
        ("SAVES", channel.snapshot_count.to_string()),
        ("LAST MOVED", format!("{} UTC", when(channel.updated_at.as_deref().or(channel.created_at.as_deref())))),
        ("STARTED", format!("{} UTC", when(channel.created_at.as_deref()))),
    ];
    match channel.current.as_ref() {
        Some(current) => {
            cells.push(("NEWEST HOLDS", holds(current)));
            cells.push(("THIS DEVICE", if ctx.here(current) { "plays from it".into() } else { "is behind it".into() }));
            let others: Vec<String> = current
                .held_by
                .iter()
                .filter(|h| {
                    h.device.as_ref().and_then(|d| d.id.as_deref()) != ctx.loaded().and_then(|c| c.device_id.as_deref())
                })
                .filter_map(|h| h.device.as_ref().and_then(|d| d.name.clone()).filter(|n| !n.is_empty()))
                .collect();
            if !others.is_empty() {
                cells.push(("ALSO ON", others.join(", ")));
            }
        }
        None => cells.push(("NEWEST HOLDS", "nothing yet".into())),
    }
    if let Some(version) = ctx.loaded().and_then(|c| c.version_of(channel)) {
        cells.push(("OF", version.label.clone()));
    }
    if !channel.is_own {
        cells.push(("OWNER", channel.owner_username.clone()));
    }
    if channel.is_hardcore {
        cells.push(("HARDCORE", "no states are kept".into()));
    }
    if channel.is_public {
        cells.push(("SHARED", "anyone on this RomM can read it".into()));
    }
    panel = panel.push(strip_of(cells));
    card(panel)
}

/// The snapshot under the cursor: its picture, and what RomM records about the moment.
fn snapshot_card<'a>(snapshot: &Snapshot, ctx: &SavesContext<'a>) -> Element<'a, Message> {
    let shot = snapshot.thumbnail.as_ref();
    let handle = screenshot_url(shot, ctx.host).and_then(|u| ctx.covers.handle(&u).cloned());
    let mut panel = column![picture(handle, shot.is_some())].spacing(18).width(Length::Fill);

    let mut cells: Vec<(&'static str, String)> = vec![
        ("SAVED", format!("{} UTC", when(snapshot.created_at.as_deref()))),
        ("HOLDS", holds(snapshot)),
        (
            "MADE ON",
            snapshot
                .device
                .as_ref()
                .and_then(|d| d.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "a device RomM does not name".into()),
        ),
    ];
    if let Some(emulator) = snapshot.emulator.clone().filter(|e| !e.is_empty()) {
        cells.push(("EMULATOR", emulator));
    }
    if let Some(bytes) = size_of(snapshot) {
        cells.push(("SIZE", human_bytes(bytes.max(0) as u64)));
    }
    // Which slots the moment holds, since going back puts every one of them where it reads from.
    let slots: Vec<String> = snapshot
        .states
        .iter()
        .flat_map(|(core, slots)| {
            slots.keys().map(move |slot| {
                let words = crate::sync::states::slot_named(slot).map_or_else(|| format!("slot {slot}"), crate::sync::states::Slot::in_words);
                format!("{words} ({core})")
            })
        })
        .collect();
    if !slots.is_empty() {
        cells.push(("STATES", slots.join(", ")));
    }
    if snapshot.kind() == SnapshotKind::Branch {
        cells.push(("BRANCH", "a line kept when two devices moved at once".into()));
    }
    if snapshot.is_hardcore {
        cells.push(("HARDCORE", "made with achievements' hardcore on".into()));
    }
    cells.push(("PINNED", pinning(snapshot)));
    cells.push(("THIS DEVICE", if ctx.here(snapshot) { "plays from it".into() } else { "doesn't".into() }));
    let others: Vec<String> = snapshot
        .held_by
        .iter()
        .filter(|h| h.device.as_ref().and_then(|d| d.id.as_deref()) != ctx.loaded().and_then(|c| c.device_id.as_deref()))
        .filter_map(|h| h.device.as_ref().and_then(|d| d.name.clone()).filter(|n| !n.is_empty()))
        .collect();
    if !others.is_empty() {
        cells.push(("ALSO ON", others.join(", ")));
    }
    panel = panel.push(strip_of(cells));
    card(panel)
}

/// Who has pinned a snapshot. A pin is one reader's, and `pin_count` is everyone's, so both are
/// said — a moment someone else pinned is kept whether or not this reader pinned it too.
fn pinning(snapshot: &Snapshot) -> String {
    match (snapshot.is_pinned, snapshot.pin_count) {
        (true, n) if n > 1 => format!("by you, and {} other{}", n - 1, if n == 2 { "" } else { "s" }),
        (true, _) => "by you — kept past the channel's retention".to_string(),
        (false, 0) => "no".to_string(),
        (false, 1) => "by someone else".to_string(),
        (false, n) => format!("by {n} others"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(json: serde_json::Value) -> Snapshot {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn what_a_snapshot_holds_is_said_in_words() {
        let save = serde_json::json!({ "content_hash": "a".repeat(32) });
        let state = serde_json::json!({ "content_hash": "b".repeat(32) });
        assert_eq!(holds(&snapshot(serde_json::json!({ "id": 1 }))), "Nothing");
        assert_eq!(holds(&snapshot(serde_json::json!({ "id": 1, "save": save }))), "The save");
        assert_eq!(
            holds(&snapshot(serde_json::json!({ "id": 1, "save": save, "states": { "snes9x": { "0": state } } }))),
            "The save and one state"
        );
        assert_eq!(
            holds(&snapshot(serde_json::json!({ "id": 1, "save": save, "states": { "snes9x": { "0": state, "1": state } } }))),
            "The save and 2 states"
        );
        // A bank with no save is what a channel wound back to a state-only moment holds.
        assert_eq!(holds(&snapshot(serde_json::json!({ "id": 1, "states": { "snes9x": { "0": state } } }))), "One state, no save");
        assert_eq!(
            holds(&snapshot(serde_json::json!({ "id": 1, "states": { "snes9x": { "0": state, "2": state } } }))),
            "2 states, no save"
        );
    }

    #[test]
    fn a_playthroughs_row_counts_its_saves_and_the_states_its_newest_one_holds() {
        let state = serde_json::json!({ "content_hash": "b".repeat(32) });
        let channel = |count: i64, states: serde_json::Value| -> Channel {
            serde_json::from_value(serde_json::json!({
                "id": "c", "snapshot_count": count, "current": { "id": 1, "states": states }
            }))
            .unwrap()
        };
        // Every core's slots count, and however long the history is, only the newest's do.
        let two_cores = serde_json::json!({ "snes9x": { "0": state, "auto": state }, "bsnes": { "0": state } });
        assert_eq!(how_much(&channel(12, two_cores)), "12 saves  ·  3 states");
        assert_eq!(how_much(&channel(1, serde_json::json!({ "snes9x": { "0": state } }))), "1 save  ·  1 state");
        assert_eq!(how_much(&channel(4, serde_json::json!({}))), "4 saves", "no states goes unsaid");
        assert_eq!(how_much(&Channel::default()), "nothing in it yet");
    }

    #[test]
    fn a_snapshots_size_is_its_save_and_its_bank_together() {
        let sized = |bytes: i64| serde_json::json!({ "file_size_bytes": bytes });
        assert_eq!(size_of(&snapshot(serde_json::json!({ "id": 1 }))), None, "nothing recorded is not nothing");
        assert_eq!(size_of(&snapshot(serde_json::json!({ "id": 1, "save": sized(100) }))), Some(100));
        assert_eq!(
            size_of(&snapshot(serde_json::json!({
                "id": 1, "save": sized(100), "states": { "snes9x": { "0": sized(20), "1": sized(3) } }
            }))),
            Some(123)
        );
        // A bank whose sizes RomM recorded but whose save's it did not still totals what is known.
        assert_eq!(size_of(&snapshot(serde_json::json!({ "id": 1, "states": { "snes9x": { "0": sized(20) } } }))), Some(20));
    }

    #[test]
    fn pinning_says_whose_pin_keeps_a_moment() {
        let pinned = |mine: bool, count: i64| {
            pinning(&snapshot(serde_json::json!({ "id": 1, "is_pinned": mine, "pin_count": count })))
        };
        assert_eq!(pinned(false, 0), "no");
        assert_eq!(pinned(false, 1), "by someone else");
        assert_eq!(pinned(false, 3), "by 3 others");
        assert_eq!(pinned(true, 1), "by you — kept past the channel's retention");
        assert_eq!(pinned(true, 2), "by you, and 1 other");
        assert_eq!(pinned(true, 4), "by you, and 3 others");
    }

    #[test]
    fn romms_default_label_reads_as_what_it_is() {
        let channel = |label: &str| -> Channel { serde_json::from_value(serde_json::json!({ "id": "c", "label": label })).unwrap() };
        assert_eq!(label_of(&channel("default")), "First playthrough");
        assert_eq!(label_of(&channel("  ")), "First playthrough");
        assert_eq!(label_of(&channel("Second run")), "Second run");
    }

    #[test]
    fn a_timestamp_is_said_to_the_minute_in_utc() {
        assert_eq!(when(Some("2026-10-01T12:34:56Z")), "2026-10-01 12:34");
        assert_eq!(when(None), "—");
        assert_eq!(when(Some("not a time")), "—");
    }
}
