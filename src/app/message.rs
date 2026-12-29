//! Events handled by the window, including replies from background tasks.

use super::*;

#[derive(Debug, Clone)]
pub enum Message {
    // Login
    UrlChanged(String),
    CodeChanged(String),
    InsecureToggled(bool),
    Connect,
    Paired(Result<Box<Connection>, String>),
    /// Pair by QR code instead of a typed code — see [`crate::qr_pairing`].
    StartQr,
    /// RomM's answer to a request to pair by QR code, for the request with this generation.
    QrStarted(u64, Result<crate::qr_pairing::QrPairing, String>),
    /// Where a waiting QR request stands, after one more ask.
    QrPolled(u64, crate::qr_pairing::Poll),
    /// Give up on the QR code, back to the fields.
    CancelQr,

    // Library
    /// Read the whole server, platform by platform. The first pairing, and what Refresh does.
    LoadLibrary,
    /// Reconcile the cached library with the server, re-reading only the systems whose rom count
    /// moved. What a start with a usable cache does, behind an already-drawn Home.
    SyncLibrary,
    LibraryProgress(Progress),
    /// Decoded art on its way back, tagged with the art generation it was prepared for — see
    /// [`App::art_generation`].
    CoverLoaded(u64, String, Option<Arc<(iced::widget::image::Handle, CoverMeta)>>),

    /// RomM's smart and generated collections arrived, or could not — see [`crate::pages::collections`].
    CollectionsLoaded(Result<crate::pages::collections::Sources, String>),
    /// The player's own collections and smart ones, asked for again as the Collections page opened —
    /// see [`crate::pages::collections::load_own`]. `edits` is [`App::favourite_edits`] when it was asked.
    OwnCollectionsLoaded { edits: u64, result: Result<(Vec<Collection>, Option<Vec<Collection>>), String> },
    /// A kind chip on the Collections page was clicked.
    CollectionKindPicked(usize),
    /// The Collections page was scrolled, carrying its absolute offset — what decides which cards'
    /// covers are worth fetching.
    CollectionsScrolled(f32),

    // Navigation
    TabSelected(Tab),
    /// Open a system's grid, by slug. From the Browse system list.
    OpenSystem(String),
    /// Open a collection's grid, by key. From a card on the Collections page or the Browse list.
    OpenCollection(String),
    OpenDetail(i64),
    /// Open a game picked at random from what the page shows — see [`App::random_game`].
    RandomGame,
    /// RomM's picks for this user arrived, or could not.
    ForYouLoaded(Result<Vec<Suggestion>, String>),
    /// The games like the one of this id, by theirs, best first, or why RomM could not say.
    SimilarLoaded(i64, Result<Vec<i64>, String>),
    /// Leave the current page for the one that opened it.
    Back,
    FilterSelected(crate::pages::view_model::Filter),
    SortSelected(crate::pages::view_model::Sort),
    /// Scroll the grid to a letter's first game, and put the cursor on it.
    JumpToLetter(usize),
    DetailAction(crate::ui::detail::Action),
    /// Open the page's screenshot at this place in its row over the whole window, or step the one
    /// open to it.
    ViewShot(usize),
    CloseShot,
    /// Open the achievements' list under its heading, or fold it away.
    ToggleAchievements,
    /// A step up the detail page toward the top of the row the cursor is on: where it scrolled to,
    /// or None once that top was in view, and the cursor goes on up to the row above.
    DetailClimbed(Option<f32>),
    Nav(Direction),
    /// The window's size, as iced reports it — divided by the system's scale *and* by the scale this
    /// app gave it. From a resize, or from asking. The grid geometry follows its width, and the row
    /// window its height.
    Resized(f32, f32),
    /// The system's scale for the window changed — a move to another screen — so its size in the
    /// system's pixels did too.
    Rescaled,
    /// The panel's device-pixel ratio, as the windowing system reports it.
    PanelDensity(f32),
    /// The Browse grid was scrolled, carrying its absolute vertical offset.
    ///
    /// This is what makes the grid lazy: it is the only thing that tells the app which rows the
    /// user is actually looking at, and both the art fetch and the row build are windowed on it.
    GridScrolled(f32),
    /// Some other page or strip was scrolled. The app does not need to know where to — only that
    /// the next frame is a scroll; see [`App::style`].
    Scrolled,
    /// A frame went by while the focus cross-fade is running. Carries nothing and changes nothing:
    /// the view reads the fade's position from the clock, so all this has to do is get the view
    /// rebuilt. Only subscribed to while something is actually animating.
    Redraw,
    /// Walk every tab, wrapping. The gamepad binds this to the shoulder buttons, the keyboard to Tab.
    CycleTab(isize),
    /// Previous / next system, without leaving the page you are on.
    CycleSystem(isize),
    /// The mouse pointer came onto a game card, or left one.
    Hovered(Cursor),
    /// A card on Home was clicked: put the spotlight on it — or press it, if it was there already.
    HomeCardClicked(usize, usize),
    /// The wheel turned over Home's shelves, which walks them as Up and Down do.
    HomeWheel(iced::mouse::ScrollDelta),
    /// What this user has earned of their games' achievements, by RetroAchievements id — or why
    /// RomM could not say.
    AwardedLoaded(Result<Option<HashMap<i64, usize>>, String>),
    /// The mouse moved, clicked or scrolled — heard only while the cursor is up in the chrome.
    PointerUsed,
    Unhovered(Cursor),
    /// Confirm on whatever the cursor is on — a card, a button, a row.
    Activate,
    /// RomM's answer to a favourite being set or cleared: the favourites collection as it now is —
    /// or why not, in which case `ids` go back the way they were.
    FavouriteChanged { tile: i64, adding: bool, ids: Vec<i64>, result: Result<Collection, String> },
    /// RomM's answer to a game's main version being chosen: the rom that now stands for it, None when
    /// RomM took the choice but could not be asked for the rom after it — or why it did not.
    MainVersionSet { version: downloads::choice::Version, result: Result<Option<Box<crate::romm::models::Rom>>, String> },
    Dismiss,
    SignOut,

    // Settings
    /// A settings row was clicked: put the cursor on it and press it.
    SettingsClicked(usize),
    /// A section on the strip was clicked: show it, the cursor on its first row.
    SettingsSection(crate::ui::settings::Section),
    /// Sync every save now: the sync card's button, and X on the Saves section and the save sync
    /// page.
    SyncNow,
    /// Show what the last sync did of one kind — see [`crate::ui::save_sync::Filter`].
    SyncFilter(crate::ui::save_sync::Filter),
    /// Set a stepped setting — UI scale, grid density — to one of its options, by index.
    SettingsPick(SettingRow, usize),
    /// The connection test's answer: the account the token reads as, or why it could not.
    ConnectionTested(Result<String, String>),
    /// The art caches' size on disk, measured off the UI thread.
    ImageCacheMeasured(u64),
    /// The config save sync reads (None when there is none to read), where it says RetroArch keeps
    /// saves, and whether it keeps a picture with each state — or why that could not be found.
    SaveFolderFound(Option<std::path::PathBuf>, Result<std::path::PathBuf, String>, Result<StatePictures, String>),
    /// Whether RetroArch keeps a picture with each state, read because a sync sent one up without:
    /// what turning them on is offered on.
    StatePicturesFound(Result<StatePictures, String>),
    /// Turning RetroArch's state pictures on: whether it went, and where they stand now.
    StatePicturesChanged(Result<(), String>, Result<StatePictures, String>),
    /// How much of what this device sent before playthroughs RomM still holds, counted for the
    /// note that explains it — see [`crate::sync::leftovers`].
    OldRecordsCounted(Result<crate::sync::leftovers::Leftovers, String>),
    /// Where ES-DE's hooks stand, read off the UI thread.
    HooksRead(crate::launch::hooks::Status),
    /// A side of the waiting conflict was clicked.
    ConflictChosen(crate::sync::Choice),
    /// RomM registered this install as a device, or registered it again — see [`crate::sync::device`].
    DeviceReady(String),
    /// What installing or removing the hooks did, and where they stand after.
    HooksChanged(Result<Vec<String>, String>, crate::launch::hooks::Status),
    /// A save sync finished: what it did, or why it could not start.
    SavesSynced(Result<crate::sync::Report, String>),
    /// Time to ask the repository again whether there is a newer Deckhand — see [`crate::release`].
    CheckRelease,
    /// Games found already in the downloads folder, to record — see [`downloads::detect`].
    GamesFound(Vec<downloads::Installed>),
    /// The banner's own Dismiss: hides the banner, and nothing else.
    DismissBanner,
    /// Time to see whether the banner has been up for [`BANNER_LASTS`]. Only while there is one.
    BannerTick,
    /// The detail page scrolled to this offset — which tells Up whether the page is at its top.
    DetailScrolled(f32),
    /// Time to look over the save folders for changes — see [`crate::sync::watch`].
    WatchTick,
    /// What the save folders hold now, looked over off the UI thread.
    WatchScanned(Option<(Vec<std::path::PathBuf>, watch::WatchFingerprint)>, crate::sync::watch::Snapshot),
    /// The repository's newest release, or why it could not be read.
    ReleaseChecked(Result<crate::release::Release, String>),
    /// A new version being installed said something: how far it has got, or that it is done.
    ReleaseEvent(crate::release::Event),

    // Downloads
    /// Fetch this game onto the device — the spotlight's button, the detail page's, and a retry.
    Download(i64),
    /// A running download said something: how far it has got, or that it is done. One stream per
    /// worker, so an event can only be about the game that worker has.
    DownloadEvent(downloads::Event),
    /// Take a game off the device, dismiss a failure, or drop something from the queue.
    RemoveDownload(i64),
    /// Forget a failed download of a rom, leaving whatever of it is here — see [`Downloads::dismiss`].
    DismissDownload(i64),
    /// What removing a game's files actually did, off the UI thread.
    DownloadRemoved(String, Result<usize, String>),
    /// A Downloads row was clicked: put the cursor on it and press it.
    DownloadsClicked(usize),
    /// Remove whatever the Downloads cursor is on. Delete, the one key in this app that takes
    /// something away — which is why the page spells it out rather than leaving it to be found.
    RemoveFocusedDownload,
    /// RomM's detail of each build of a game it would describe, for what Download offers — keyed by
    /// the tile's rom id.
    DownloadChoices(i64, Vec<crate::romm::models::RomDetail>),
    /// RomM's detail of a downloaded build, for the extras its game's page offers — see
    /// [`App::load_files`].
    FilesLoaded(i64, Result<Box<crate::romm::models::RomDetail>, String>),
    /// An extra of a build taken off this device: the build, what the extra was, and the build's
    /// record without it.
    ExtraRemoved(i64, String, Result<Box<downloads::Installed>, String>),
    /// Time to ask RomM for the installs its web app queued for this device — see [`installs`].
    ClaimInstalls,
    /// The installs RomM holds taken by this device, or why it would not say.
    InstallsClaimed(Result<Vec<crate::romm::models::InstallRequest>, ApiError>),
    /// RomM's detail of a rom it asked this device to install that the library does not have yet.
    InstallDetail(crate::romm::models::InstallRequest, Result<Box<crate::romm::models::RomDetail>, String>),
    /// A row of the waiting picker was clicked.
    Picked(usize),
    /// Going back to a moment of a channel's history went — see [`crate::sync::restore_snapshot`].
    /// Keyed by the game's tile, whose Saves page reads it again.
    SaveRestored(i64, Result<crate::sync::Report, String>),
    /// A playthrough was started — from the save on this device or with nothing — or could not be.
    PlaythroughStarted(i64, crate::sync::channels::Start, Result<crate::sync::Report, String>),
    /// Games went into Steam's library (`add`) or came out, each with its shortcut's app id, and
    /// what art any went in without — or why not. See [`crate::steam`].
    SteamChanged { add: bool, games: Vec<(i64, u32)>, restarted: bool, result: Result<crate::steam::Gaps, String> },
    /// A key of the waiting text entry's keyboard was clicked.
    EntryKey(crate::ui::entry::Key),
    /// What the clipboard held, for the waiting text entry.
    Pasted(Option<String>),
    /// A game removed to make room: what deleting its files did.
    Evicted(String, Result<usize, String>),
    /// Where downloads go now, or why that folder could not be used.
    LocationSet(Result<std::path::PathBuf, String>),

    /// A gamepad asked for something — see [`crate::input::gamepad`].
    Pad(crate::input::gamepad::Pad),

    // Saves
    /// Open a game's Saves page, from its detail page.
    OpenSaves(i64),
    /// A game's save channels, as RomM holds them — keyed by the tile's rom id.
    SavesLoaded(i64, Result<Arc<crate::sync::game_saves::GameChannels>, String>),
    /// One channel's history, newest first — keyed by the channel's id, since a game's channels are
    /// read one at a time and each is asked for on its own.
    HistoryLoaded(String, Result<Arc<crate::sync::game_saves::History>, String>),
    /// RetroAchievements' list for a game, from RomM's detail of it, for the detail page.
    AchievementsLoaded(i64, Result<Arc<crate::library::achievements::GameAchievements>, String>),
    /// A channel row of the Saves page was clicked: open that channel.
    SavesChannel(usize),
    /// Pin the moment under the Saves page's cursor, or unpin one already pinned: X on the page.
    /// Keyed by the game's tile.
    PinSnapshot(i64),
    /// A snapshot was pinned or unpinned, which keeps it past its channel's retention — the
    /// snapshot as RomM now has it, or why not.
    SnapshotPinned(i64, Result<Box<crate::romm::models::Snapshot>, String>),
    /// A Saves page row was clicked: put the cursor on it.
    SavesRowClicked(usize),

    // Search
    /// Open the Search page over the current one: `/`, Ctrl+F, or the header's button.
    OpenSearch,
    /// A printable key, as typed: the query on the Search page, a shortcut everywhere else.
    /// Backspace arrives as [`crate::pages::search::BACKSPACE`].
    KeyChar(String, bool),
    /// A key of the on-screen keyboard was pressed.
    SearchKey(char),
    /// A search result was clicked: put the cursor on it and open it.
    SearchResultClicked(usize),

    // Playing
    /// News from a running launch: the game has started, or it is over — see [`crate::launch`].
    LaunchEvent(crate::launch::Event),
    /// Where RetroDECK stands on this device, read for an offer to install it — see [`crate::emulators::retrodeck`].
    RetroDeckLooked(Offering, crate::emulators::retrodeck::Look),
    /// News from RetroDECK's install, or its first-run setup.
    RetroDeckEvent(crate::emulators::retrodeck::Event),
    /// Where Eden would be installed, read for an offer of it: the game to start once it is in, and
    /// the installation, or None with no Flatpak to put it in — see [`App::look_for_eden`].
    EdenLooked(Option<i64>, Option<crate::emulators::retrodeck::Scope>),
    /// News from Eden's install.
    EdenEvent(EdenEvent),
    /// The window is asked to close by a signal: Steam's *Exit game* on Deckhand's own shortcut, or
    /// the session ending — see [`App::stop_asked`].
    StopAsked,
    /// A finished download's BIOS and save pull came back, with whatever is worth saying about it.
    Readied(i64, Vec<String>),
}
