//! Collections, and what Browse shows.

use super::*;

#[derive(Default)]
pub(super) struct BrowseState {
    pub(super) focus: crate::pages::focus::BrowseFocus,
    /// The Browse page's filter and sort, kept across systems: they are a way of *reading* a
    /// library, not a property of one system, so walking to the next system keeps your view.
    pub(super) filter: crate::pages::view_model::Filter,
    pub(super) sort: crate::pages::view_model::Sort,
    /// How far the Browse grid is scrolled, in layout units.
    ///
    /// Mirrored here rather than read back from the widget because the view has to know it *while*
    /// it is being built, and because half the scrolls are ours: `scroll_to` moves the grid without
    /// ever firing `on_scroll`, so every place that issues one records the offset it asked for.
    pub(super) grid_scroll: f32,
    /// Browse's view of the scope last shown — see [`App::browse_entry`].
    pub(super) cache: std::cell::RefCell<Option<BrowseEntry>>,
}

#[derive(Default)]
pub(super) struct CollectionsPage {
    pub(super) focus: crate::pages::collections::CollectionsFocus,
    /// The smart and generated collections as RomM last answered — None until the Collections tab
    /// first asks. The player's own arrive with the library, in [`App::collections`].
    pub(super) sources: Option<Result<crate::pages::collections::Sources, String>>,
    /// All three, resolved against the library — rebuilt whenever either side changes.
    pub(super) resolved: crate::pages::collections::Collections,
    /// Where the Collections page is scrolled to, mirrored the way [`BrowseState::grid_scroll`] is.
    pub(super) scroll: f32,
}

impl App {
    /// Open a system's or a collection's grid.
    pub(super) fn open_scope(&mut self, scope: Scope) -> Task<Message> {
        // Entering puts the cursor on the first tile rather than wherever the last grid's cursor
        // happened to be — a position in one set of games means nothing in another.
        self.browse.focus = Default::default();
        // The list's cursor rests on the open place, so stepping into the list starts from where
        // you are — and the list scrolls to show it, whichever way you got here.
        let index = self.places(&scope).iter().position(|p| p.scope == scope).unwrap_or(0);
        self.browse.focus.system = index;
        self.screen = Screen::Browsing(Route::Browse { scope });
        Task::batch([self.scroll_page_to_top(), reveal_system_row(index)])
    }

    /// The list down Browse's left edge for a scope: every system beside a system's grid; beside a
    /// collection's, the other collections of its kind.
    pub(super) fn places(&self, scope: &Scope) -> Vec<crate::ui::browse::Place> {
        use crate::ui::browse::Place;
        match scope {
            Scope::System(_) => self
                .library
                .systems
                .iter()
                .map(|s| Place {
                    scope: Scope::System(s.id.clone()),
                    name: s.name.clone(),
                    count: self.library.games_for(&s.id).len(),
                    logo: Some(self.platform_logo(&s.id)),
                })
                .collect(),
            Scope::Collection(key) => match self.collections_page.resolved.get(key) {
                Some(open) => self
                    .collections_page.resolved
                    .of_kind(open.kind)
                    .map(|c| Place { scope: Scope::Collection(c.key.clone()), name: c.name.clone(), count: c.members.len(), logo: None })
                    .collect(),
                None => Vec::new(),
            },
        }
    }

    /// Whether the Library has the room for its spotlight — see [`crate::ui::browse::HERO_BELOW`].
    pub(super) fn library_hero_fits(&self) -> bool {
        self.window.content_height - crate::ui::tab_bar::TAB_BAR_HEIGHT >= crate::ui::browse::HERO_BELOW
    }

    /// The games the Library's spotlight draws from: the one under the grid's cursor first, then
    /// the ones either side of it, whose pictures are fetched ahead as Home's neighbours' are. None
    /// off the Library, in a window too short for the spotlight, and for an empty grid.
    pub(super) fn library_spotlit(&self) -> Vec<&Game> {
        let Screen::Browsing(Route::Browse { scope }) = &self.screen else { return Vec::new() };
        if !self.library_hero_fits() {
            return Vec::new();
        }
        // From the kept view, not a fresh one: this is asked several times a frame.
        let entry = self.browse_entry(scope);
        let at = self.browse.focus.index();
        [Some(at), at.checked_sub(1), Some(at + 1)]
            .into_iter()
            .flatten()
            .filter_map(|i| entry.games.get(i))
            .map(|&index| self.library.at(index))
            .collect()
    }

    /// RomM's icon for a platform — the one its own interface shows beside the name.
    pub(super) fn platform_logo(&self, slug: &str) -> String {
        self.asset_url(&format!("/assets/platforms/{slug}.ico"))
    }

    /// The Collections page's current kind's cards: its collections, or under favourites the games.
    pub(super) fn collection_cards(&self) -> Vec<crate::ui::collections::Card<'_>> {
        use crate::pages::collections::Kind;
        use crate::ui::collections::Card;
        match self.collections_page.resolved.kinds().get(self.collections_page.focus.kind) {
            Some(Kind::Favourites) => self
                .collections_page.resolved
                .favourites()
                .iter()
                .filter_map(|id| self.library.game(*id))
                .map(|game| Card {
                    name: &game.title,
                    note: self.library.system_name(&game.system_id).to_string(),
                    cover_url: game.cover_url.as_deref(),
                    open: Message::OpenDetail(game.rom_id),
                })
                .collect(),
            Some(kind) => self
                .collections_page.resolved
                .of_kind(*kind)
                .map(|c| Card {
                    name: &c.name,
                    note: crate::ui::collections::games(c.members.len()),
                    cover_url: c.cover_url.as_deref(),
                    open: Message::OpenCollection(c.key.clone()),
                })
                .collect(),
            None => Vec::new(),
        }
    }

    /// What the Collections page says under its heading about the smart and generated collections.
    pub(super) fn collections_note(&self) -> Option<String> {
        match (&self.collections_page.sources, &self.settings.connection) {
            (_, None) => None,
            (None, Some(_)) => Some("Asking RomM for its smart and generated collections…".into()),
            (Some(Err(why)), Some(_)) => Some(format!("Couldn't read RomM's smart and generated collections: {why}")),
            (Some(Ok(_)), Some(_)) => None,
        }
    }

    /// Resolve every collection against the library again — after it, a collection, or a favourite
    /// changed.
    pub(super) fn rebuild_collections(&mut self) {
        let showing = self.collections_page.resolved.kinds().get(self.collections_page.focus.kind).copied();
        let built = {
            let (smart, generated) = match &self.collections_page.sources {
                Some(Ok((smart, generated))) => (smart.as_slice(), generated.as_slice()),
                _ => (&[][..], &[][..]),
            };
            crate::pages::collections::Collections::build(&self.library, &self.favourites, &self.collections, smart, generated)
        };
        self.collections_page.resolved = built;
        // The cursor stays on its kind, which moves along when favourites come or go ahead of it. A
        // kind that is gone takes it to the one now in its place, or the last there is.
        let kinds = self.collections_page.resolved.kinds();
        match showing.and_then(|kind| kinds.iter().position(|k| *k == kind)) {
            Some(index) => {
                self.collections_page.focus.kind = index;
                let cards = self.collection_cards().len();
                self.collections_page.focus.cards.clamp(cards);
            }
            None => self.collections_page.focus.show(self.collections_page.focus.kind.min(kinds.len().saturating_sub(1))),
        }
    }

    /// Ask RomM for the player's own collections again — see [`crate::pages::collections::load_own`].
    pub(super) fn refresh_own_collections(&self) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        let (client, edits) = (self.client.clone(), self.favourite_edits);
        Task::perform(crate::pages::collections::load_own(client, connection), move |result| Message::OwnCollectionsLoaded { edits, result })
    }

    /// Ask RomM for its smart and generated collections, unless it has already answered. The
    /// player's own come with the library.
    pub(super) fn load_collections(&self) -> Task<Message> {
        if matches!(self.collections_page.sources, Some(Ok(_))) {
            return Task::none();
        }
        self.fetch_collections()
    }

    /// Ask RomM for its smart and generated collections, whatever it said last time — and keep the
    /// answer for the next launch, which opens the Collections page on it while asking again.
    pub(super) fn fetch_collections(&self) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        let client = self.client.clone();
        Task::perform(
            async move {
                let host = connection.host.clone();
                let sources = crate::pages::collections::load(client, connection).await?;
                // A megabyte of JSON on the reference server: written off the UI thread, and handed
                // back once it is.
                off_thread(move || {
                    cache::save_sources(&host, &sources.0, &sources.1);
                    sources
                })
                .await
            },
            Message::CollectionsLoaded,
        )
    }

    /// Ask RomM for a game's RetroAchievements list, and for which of them this user has earned —
    /// each time the page opens, since earning is what happens between two visits. Only for a game
    /// that has any.
    pub(super) fn load_achievements(&self, rom_id: i64) -> Task<Message> {
        let Some(game) = self.library.game(rom_id).filter(|g| g.achievements > 0) else {
            return Task::none();
        };
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        let (client, ra_id) = (self.client.clone(), game.ra_id);
        Task::perform(
            async move {
                // Both at once: the list is the page's, the user's record only marks it up — so a
                // record that cannot be read leaves the list as it is.
                let (detail, user) = futures::join!(client.fetch_rom_detail(&connection, rom_id), client.fetch_current_user(&connection));
                let detail = detail.map_err(|e| e.to_string())?;
                let list = detail.merged_ra_metadata.map(|ra| ra.achievements).unwrap_or_default();
                Ok(Arc::new(crate::library::achievements::GameAchievements::new(list, user.ok().as_ref(), ra_id)))
            },
            move |result| Message::AchievementsLoaded(rom_id, result),
        )
    }

    /// Make a game a favourite in RomM, or not: in its favourites collection when it is out, every
    /// build of it out when it is in — RomM's web app can favourite a build the tile stands for.
    ///
    /// Shown at once and sent behind it, as RomM's own heart does: a press that waits on the server
    /// reads as a press that did nothing. RomM's answer is the collection as it then is, which is
    /// taken as the truth; a refusal puts the game back the way it was and says why. An account with
    /// no favourites collection yet gets one, as RomM's web app makes it.
    pub(super) fn toggle_favourite(&mut self, tile: i64) -> Task<Message> {
        if self.favouriting.contains(&tile) {
            return Task::none();
        }
        let builds = self.builds_of(tile);
        let adding = !builds.iter().any(|id| self.favourites.contains(id));
        let ids: Vec<i64> = if adding { vec![tile] } else { builds.into_iter().filter(|id| self.favourites.contains(id)).collect() };
        for id in &ids {
            if adding {
                self.favourites.insert(*id);
            } else {
                self.favourites.remove(id);
            }
        }
        self.favourite_edits += 1;
        self.rebuild_collections();
        // Fixture mode: nobody to tell.
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        self.favouriting.insert(tile);
        let collection = self.collections.iter().find(|c| c.is_favorite).map(|c| c.id);
        let client = self.client.clone();
        let sent = ids.clone();
        // A device paired by QR before favourites came to this app was never granted the right to
        // change collections, and RomM's 403 alone reads as a revoked token.
        let why = |e: ApiError| match e.status {
            403 => "RomM has not let this device change collections. Sign out and pair it again to favourite from here.".to_string(),
            _ => e.to_string(),
        };
        Task::perform(
            async move {
                let collection = match collection {
                    Some(id) => id,
                    None => client.create_favourites(&connection).await.map_err(why)?.id,
                };
                let answer = if adding {
                    client.add_to_collection(&connection, collection, &sent).await
                } else {
                    client.remove_from_collection(&connection, collection, &sent).await
                };
                answer.map_err(why)
            },
            move |result| Message::FavouriteChanged { tile, adding, ids: ids.clone(), result },
        )
    }

    /// What this user has earned of every game's achievements, for the spotlight: one read of their
    /// record in RomM, which carries the progress of the RetroAchievements account linked to it.
    /// None for a user with no account linked — there is nothing to earn with.
    pub(super) fn load_awarded(&self) -> Task<Message> {
        let Some(connection) = self.settings.connection.clone() else { return Task::none() };
        let client = self.client.clone();
        Task::perform(
            async move {
                let user = client.fetch_current_user(&connection).await.map_err(|e| e.to_string())?;
                let linked = user.ra_username.as_deref().is_some_and(|name| !name.trim().is_empty());
                Ok(linked.then(|| {
                    user.ra_progression
                        .map(|progress| progress.results)
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|game| Some((game.rom_ra_id?, usize::try_from(game.num_awarded?).ok()?)))
                        .collect()
                }))
            },
            Message::AwardedLoaded,
        )
    }

    /// RomM's answer about the user's own collections, and their favourites among them.
    pub(super) fn own_collections_loaded(&mut self, edits: u64, result: Result<(Vec<Collection>, Option<Vec<Collection>>), String>) -> Task<Message> {
        // A failure leaves the ones on screen, which the library load read a while ago.
        let Ok((own, smart)) = result else { return Task::none() };
        // A favourite pressed since the question went out, or still on its way, is ahead of
        // this answer: the favourites held here stay, and only the rest is taken.
        let behind = edits != self.favourite_edits || !self.favouriting.is_empty();
        let own: Vec<Collection> = if behind {
            let held = self.collections.iter().filter(|c| c.is_favorite).cloned();
            own.into_iter().filter(|c| !c.is_favorite).chain(held).collect()
        } else {
            own
        };
        let mut changed = false;
        if own != self.collections {
            if !behind {
                self.favourites = favourites_of(&own);
            }
            self.collections = own;
            // Home has a shelf per collection of the player's.
            self.rebuild_shelves();
            changed = true;
        }
        if let (Some(smart), Some(Ok((held, _)))) = (smart, &mut self.collections_page.sources)
            && smart != *held
        {
            *held = smart;
            changed = true;
        }
        if !changed {
            return Task::none();
        }
        self.rebuild_collections();
        self.fetch_art()
    }

    /// RomM's answer to a favourite being set or cleared.
    pub(super) fn favourite_changed(&mut self, tile: i64, adding: bool, ids: Vec<i64>, result: Result<Collection, String>) -> Task<Message> {
        self.favouriting.remove(&tile);
        // A list of collections asked for while this was on its way may predate it.
        self.favourite_edits += 1;
        match result {
            // RomM's collection as it now is: whatever else changed in it meanwhile, from
            // another device or the web app, comes with it.
            Ok(mut collection) => {
                collection.is_favorite = true;
                match self.collections.iter_mut().find(|c| c.id == collection.id) {
                    Some(held) => *held = collection,
                    None => self.collections.push(collection),
                }
                self.favourites = favourites_of(&self.collections);
            }
            Err(why) => {
                for id in ids {
                    if adding {
                        self.favourites.remove(&id);
                    } else {
                        self.favourites.insert(id);
                    }
                }
                let title = self.title_of(tile);
                self.say(format!("\"{title}\" could not be {} favourites: {why}", if adding { "added to" } else { "taken out of" }));
            }
        }
        self.rebuild_collections();
        Task::none()
    }

}
