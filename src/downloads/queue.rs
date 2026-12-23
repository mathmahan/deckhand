//! The queue and what it has brought here, as the window holds them.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::record::{INSTALLED_FILE, Installed, PENDING_FILE, lock, on_disk_bytes, read_json, same_host, write_json};
use super::{CONCURRENCY, SyncState, patched, storage};
use crate::library::{Fingerprint, Library, Stamp};

/// One game waiting for, or occupying, a worker.
///
/// The title and system come along rather than being looked up when the worker starts, because a
/// queue read back from disk on the next launch has to be able to say what it is doing before the
/// library has loaded.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct QueueItem {
    /// The server this was asked of — stamped by [`Downloads::enqueue`], so a caller cannot get it
    /// wrong. A rom id means nothing without it (see [`Installed::host`]), and the queue outlives
    /// both the run and the pairing: an item asked of one RomM must never be fetched from another,
    /// which is what would happen if a resumed queue were taken at face value.
    #[serde(default)]
    pub host: String,
    pub rom_id: i64,
    pub system_id: String,
    pub title: String,
    /// Only these of the rom's files, by RomM's id — one disc of a set. None for all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<i64>>,
    /// What was chosen, when it was not the whole game: "Disc 2", "Europe · Rev 1".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// What it weighs, when known before the server is asked — what a space budget makes room for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// A build other than the one the game's tile stands for, by what sets it apart: "Europe".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// Which rom `rom_id` was when this was asked for — see [`Stamp`]. A download whose id RomM has
    /// given to another game since is refused rather than fetched as that game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Stamp>,
    /// One of the game's extras — a manual, a hack — fetched into the game already here, its
    /// [`label`] the extra's category.
    ///
    /// [`label`]: QueueItem::label
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub extra: bool,
    /// For a version RomM keeps inside a game's folder, where that is: `rom_id` is then this device's
    /// own id for it — see [`patched`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inside: Option<patched::Inside>,
}

impl QueueItem {
    /// The rom RomM knows this by: its own, or the one a version is inside.
    pub fn rom(&self) -> i64 {
        self.inside.as_ref().map_or(self.rom_id, |i| i.rom_id)
    }
}

/// What [`Downloads::reconcile`] did that is worth saying.
#[derive(Debug, Default, PartialEq)]
pub struct Reconciled {
    /// Records moved to the id RomM keeps their game under now, as (was, is).
    pub moved: Vec<(i64, i64)>,
    /// Records set aside, by name: RomM gives their id to another game, and has theirs under none.
    pub astray: Vec<String>,
}

/// The queue, what is running, what failed, and what is on disk.
///
/// Holds no client and starts nothing itself: [`crate::app`] owns the async side, asks for the next
/// item through [`Downloads::start_next`] and hands results back through [`Downloads::finish`]. That
/// keeps every decision here synchronous and testable, and keeps the one place that can spawn work
/// in the one place that can also stop it.
///
/// There is no separate map of per-game states. A game's state *is* which of these four lists it is
/// in, so [`Downloads::state`] cannot disagree with what is actually queued or on disk — which an
/// overlay beside them could, and did in the shape this replaced.
#[derive(Debug)]
pub struct Downloads {
    /// Where `installed.json` and `downloads.json` live — the config directory, beside the pairing.
    store: PathBuf,
    /// The server every rom id here belongs to — see [`Installed::host`]. Empty before pairing,
    /// and changed by [`Downloads::set_host`] when the pairing does.
    /// Shared, so a record's key is built from it without copying the address — `state` is asked
    /// once per tile per frame.
    host: std::sync::Arc<str>,
    /// Asked for, not yet started, in the order asked.
    queue: VecDeque<QueueItem>,
    /// Has a worker, with how far it has got — and whether that is unpacking rather than fetching.
    active: Vec<(QueueItem, f32, bool)>,
    /// Stopped, with why. Kept with the item rather than as a bare reason per id, because the page
    /// still has to name a game whose worker is gone — and a queue resumed on the next launch may
    /// hold games the library has not loaded yet.
    failed: Vec<(QueueItem, String)>,
    /// Games on disk, keyed by server **and** rom id, so two servers' libraries cannot be confused
    /// for each other. Every host's records are held and written, and the reads below answer only
    /// for [`Downloads::host`]. Ordered, so the Downloads page and the counts are stable between
    /// runs rather than following a hash.
    installed: BTreeMap<(std::sync::Arc<str>, i64), Installed>,
    /// Records whose rom RomM has changed since — see [`Downloads::check_updates`].
    stale: HashSet<(std::sync::Arc<str>, i64)>,
    /// Records on a drive that is not here right now — an SD card not in. Not shown, not counted,
    /// and kept, so the games are back the moment it is.
    away: Vec<Installed>,
    /// Records whose game RomM no longer has under any id it gave — see [`Downloads::reconcile`].
    /// Not shown, not synced, not launched, and kept with their files: every library load looks for
    /// the game again, so one put back in RomM comes back here too.
    astray: Vec<Installed>,
    /// Whether the two files are written. False in fixture mode, which has no business recording a
    /// synthetic library's downloads over a real one's.
    writes: bool,
}

impl Downloads {
    /// Read what the last run left: what is on disk, and what it had not finished fetching.
    ///
    /// An entry whose files are gone is dropped, so the *installed* filter never offers a game that
    /// is not there — unless its whole folder is gone, which is a drive that is not mounted (an SD
    /// card not in) rather than files deleted: that one is set aside and kept, so the games come
    /// back with the card. A resumed queue item goes back in the queue, which is what makes a
    /// download survive a restart; it shows its badge from the first frame, exactly as a fresh press
    /// does.
    pub fn load(store: PathBuf, host: &str) -> Self {
        let records: Vec<Installed> = read_json(&store.join(INSTALLED_FILE)).unwrap_or_default();
        let queue: VecDeque<QueueItem> = read_json(&store.join(PENDING_FILE)).unwrap_or_default();
        let (mut installed, mut away, mut astray) = (BTreeMap::new(), Vec::new(), Vec::new());
        for record in records {
            if record.paths().all(|p| p.exists()) {
                if record.astray {
                    astray.push(record);
                } else {
                    installed.insert((record.host.as_str().into(), record.rom_id), record);
                }
            } else if !record.dir.exists() {
                away.push(record);
            }
        }
        Self { queue, installed, away, astray, writes: true, ..Self::detached(store, host) }
    }

    /// An empty set of downloads that neither reads nor writes the records on disk.
    ///
    /// What fixture mode and the tests get. A synthetic library's rom ids are its own, so reading
    /// the real `installed.json` would show games the fixture library does not contain — and
    /// writing it would record a synthetic session over a real one's.
    pub fn detached(store: PathBuf, host: &str) -> Self {
        Self {
            store,
            host: host.trim_end_matches('/').into(),
            queue: VecDeque::new(),
            active: Vec::new(),
            failed: Vec::new(),
            installed: BTreeMap::new(),
            stale: HashSet::new(),
            away: Vec::new(),
            astray: Vec::new(),
            writes: false,
        }
    }

    /// Point this at another server — a fresh pairing, or a sign-out, within one session.
    ///
    /// Nothing is thrown away. Every queue item and every record carries the server it belongs to,
    /// so the other server's simply stop being visible and stop being handed to a worker; a worker
    /// already running keeps the server it started against, and records against that one when it
    /// lands. Pairing back finds the queue where it was left.
    pub fn set_host(&mut self, host: &str) {
        self.host = host.trim_end_matches('/').into();
    }

    /// Whether `item` belongs to the server this is currently answering for.
    fn mine_item(&self, item: &QueueItem) -> bool {
        same_host(&item.host, &self.host)
    }

    /// This server's key for a rom id.
    fn key(&self, rom_id: i64) -> (std::sync::Arc<str>, i64) {
        (std::sync::Arc::clone(&self.host), rom_id)
    }

    /// The state to draw for one rom: which of the four lists it is in.
    pub fn state(&self, rom_id: i64) -> SyncState {
        let here = |item: &QueueItem| item.rom_id == rom_id && self.mine_item(item);
        if let Some((_, progress, unpacking)) = self.active.iter().find(|(i, _, _)| here(i)) {
            return if *unpacking { SyncState::Unpacking(*progress) } else { SyncState::Downloading(*progress) };
        }
        if self.queue.iter().any(here) {
            return SyncState::Downloading(0.0);
        }
        let key = self.key(rom_id);
        // A failed extra is the Downloads page's to retry: the game it was for is still here to play.
        if let Some((_, why)) = self.failed.iter().find(|(i, _)| here(i) && !(i.extra && self.installed.contains_key(&key))) {
            return SyncState::Failed(why.clone());
        }
        if self.installed.contains_key(&key) {
            return if self.stale.contains(&key) { SyncState::UpdateAvailable } else { SyncState::Installed };
        }
        SyncState::RemoteOnly
    }

    /// The state to draw for a game — every build under its tile, `builds` with its own first. A
    /// build being fetched shows while it runs; otherwise a game with a build here is here (an
    /// update waiting first), and a failure shows only for a game with nothing here — a failed
    /// attempt at another build is the Downloads page's to retry, not a reason to stop playing.
    ///
    /// A version inside one of the builds ([`patched`]) is a build of the game too, and `builds` need
    /// not name it.
    pub fn state_of(&self, builds: impl IntoIterator<Item = i64>) -> SyncState {
        let states: Vec<SyncState> = self.with_versions(builds).into_iter().map(|id| self.state(id)).collect();
        let pick = |want: &dyn Fn(&SyncState) -> bool| states.iter().find(|s| want(s)).cloned();
        pick(&SyncState::is_busy)
            .or_else(|| pick(&|s| matches!(s, SyncState::UpdateAvailable)))
            .or_else(|| pick(&|s| matches!(s, SyncState::Installed)))
            .or_else(|| pick(&|s| matches!(s, SyncState::Failed(_))))
            .unwrap_or_default()
    }

    /// The records of every build in `builds` that is on this device, in the order given, and of the
    /// versions inside them after.
    pub fn installed_builds(&self, builds: impl IntoIterator<Item = i64>) -> Vec<&Installed> {
        self.with_versions(builds).into_iter().filter_map(|id| self.installed(id)).collect()
    }

    /// `builds`, and every version inside one of them that this knows of: here, on its way, or failed.
    /// The library names none — RomM's list says nothing of a game's files — so this is what does.
    pub fn with_versions(&self, builds: impl IntoIterator<Item = i64>) -> Vec<i64> {
        let mut all: Vec<i64> = builds.into_iter().collect();
        let named = all.len();
        for (id, rom) in self.versions() {
            if all[..named].contains(&rom) && !all.contains(&id) {
                all.push(id);
            }
        }
        all
    }

    /// The rom RomM knows `id` by: `id` itself, but for a version the rom it is inside. A version this
    /// knows nothing of any more keeps its own id, which is no game's.
    pub fn rom_of(&self, id: i64) -> i64 {
        if !patched::is_version(id) {
            return id;
        }
        self.versions().find(|(version, _)| *version == id).map_or(id, |(_, rom)| rom)
    }

    /// Every version this server's records and queue hold, with the rom it is inside.
    fn versions(&self) -> impl Iterator<Item = (i64, i64)> + '_ {
        let here = self.mine().filter_map(|i| Some((i.rom_id, i.inside?)));
        let coming = self
            .in_progress()
            .map(|(item, _)| item)
            .chain(self.failures().map(|(item, _)| item))
            .filter_map(|item| Some((item.rom_id, item.inside.as_ref()?.rom_id)));
        here.chain(coming)
    }

    /// Hold every record of this server to what RomM keeps under its id now, in `library`.
    ///
    /// A rom id is only RomM's row number, and a RomM rebuilt from an empty database hands them out
    /// again as it scans — so a record kept from before names whichever game was scanned into its
    /// place, and syncing, launching or updating it by that id would treat one game as another.
    ///
    /// - A record whose id still holds its rom ([`Installed::is`]), or a rom of the very content it
    ///   downloaded by RomM's hash, takes that rom's [`Stamp`] — which is what lets the next load tell
    ///   even a file renamed in RomM from another game.
    /// - One whose id holds another game is looked for by its file name among its system's builds.
    ///   Found, it moves to that id, keeping the old one in [`Installed::formerly`].
    /// - Otherwise it is set aside with its files, out of every list, sync and launch, and looked for
    ///   again at the next load.
    ///
    /// A version inside a rom ([`patched`]) goes by that rom: it is what it was for as long as the rom
    /// is. When it isn't, nothing here can say which of a rebuilt RomM's files is this one, so it is set
    /// aside, and only comes back when its rom has its id again.
    ///
    /// An id the library does not hold at all is left as it is: a system that failed to load says
    /// nothing about the games on it.
    pub fn reconcile(&mut self, library: &Library) -> Reconciled {
        let host = self.host.clone();
        let mut done = Reconciled::default();
        let mut changed = false;
        let mut strays = Vec::new();
        let keys: Vec<_> = self.installed.keys().filter(|(h, _)| same_host(h, &host)).cloned().collect();
        for key in keys {
            let Some(record) = self.installed.get_mut(&key) else { continue };
            let Some(now) = library.stamp(record.rom()) else { continue };
            let same_content = record.fingerprint.as_ref().is_some_and(|then| {
                then.md5.is_some() && library.game(key.1).and_then(|g| g.fingerprint.as_ref()) == Some(then)
            });
            if record.is(&now) || same_content {
                if record.stamp.as_ref() != Some(&now) {
                    record.stamp = Some(now);
                    changed = true;
                }
            } else if let Some(record) = self.installed.remove(&key) {
                strays.push((record, false));
            }
        }
        // Set aside by an earlier load, and RomM's to find again — this server's.
        let (looking, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.astray).into_iter().partition(|r| same_host(&r.host, &host));
        self.astray = others;
        for (mut record, before) in strays.into_iter().chain(looking.into_iter().map(|r| (r, true))) {
            let found = match (record.inside, &library.builds_named(&record.system_id, &record.names())[..]) {
                (Some(rom), _) => library.stamp(rom).filter(|now| record.is(now)).map(|_| record.rom_id),
                (None, [id]) => Some(*id),
                _ => None,
            };
            let key = |id: i64| (host.clone(), id);
            match found {
                Some(id) if !self.installed.contains_key(&key(id)) => {
                    let was = record.rom_id;
                    if was != id {
                        if !record.formerly.contains(&was) {
                            record.formerly.push(was);
                        }
                        done.moved.push((was, id));
                    }
                    record.rom_id = id;
                    record.stamp = library.stamp(record.rom());
                    record.astray = false;
                    self.installed.insert(key(id), record);
                    changed = true;
                }
                // Downloaded again under its new id into the same files: this one is only the old
                // record of them.
                Some(id) if self.installed.get(&key(id)).is_some_and(|r| r.dir == record.dir && record.files.iter().all(|f| r.files.contains(f))) => {
                    changed = true;
                }
                _ => {
                    if !before {
                        done.astray.push(record.name());
                        changed = true;
                    }
                    record.astray = true;
                    self.astray.push(record);
                }
            }
        }
        if changed {
            self.persist_installed();
        }
        done
    }

    /// The record a Steam shortcut's id starts: the game under that id, or failing that the one RomM
    /// kept under it before a rebuild moved it ([`Installed::formerly`]).
    pub fn installed_as(&self, rom_id: i64) -> Option<&Installed> {
        self.installed(rom_id).or_else(|| self.mine().find(|i| i.formerly.contains(&rom_id)))
    }

    /// Note which records RomM's copy has moved on from, against `library` — RomM's fingerprint of
    /// each game's own rom now, against the one recorded at download.
    ///
    /// A record from before fingerprints were kept takes the current one when what it holds is
    /// exactly RomM's size — the same files, as far as anything here can tell — and otherwise stays
    /// unknown rather than guessed at. Builds a tile does not stand for (siblings) are not in the
    /// library's figures and are left as they are.
    pub fn check_updates(&mut self, library: &Library) {
        let current: std::collections::HashMap<i64, &Fingerprint> =
            library.all_games().iter().filter_map(|g| g.fingerprint.as_ref().map(|f| (g.rom_id, f))).collect();
        let host = self.host.clone();
        let mut adopted = false;
        self.stale.retain(|(h, _)| !same_host(h, &host));
        for ((h, rom_id), record) in self.installed.iter_mut() {
            if !same_host(h, &host) {
                continue;
            }
            let Some(now) = current.get(rom_id) else { continue };
            match &record.fingerprint {
                Some(then) if !then.same(now) => {
                    self.stale.insert((h.clone(), *rom_id));
                }
                Some(_) => {}
                None if record.subset.is_none() && record.build.is_none() && on_disk_bytes(record) == Some(now.bytes) => {
                    record.fingerprint = Some((*now).clone());
                    adopted = true;
                }
                None => {}
            }
        }
        if adopted {
            self.persist_installed();
        }
    }

    /// Mark a game kept, or not, when a space budget makes room. False when it is not here.
    pub fn set_pinned(&mut self, rom_id: i64, pinned: bool) -> bool {
        let key = self.key(rom_id);
        let Some(record) = self.installed.get_mut(&key) else { return false };
        record.pinned = pinned;
        self.persist_installed();
        true
    }

    /// Note that a game was played here, ending at `at`.
    pub fn mark_played(&mut self, rom_id: i64, at: &str) {
        let key = self.key(rom_id);
        if let Some(record) = self.installed.get_mut(&key) {
            record.played_at = Some(at.to_string());
            self.persist_installed();
        }
    }

    /// The item that failed for a rom, as it was asked for — what a retry asks for again.
    pub fn failed_item(&self, rom_id: i64) -> Option<QueueItem> {
        self.failed.iter().find(|(i, _)| i.rom_id == rom_id && self.mine_item(i)).map(|(i, _)| i.clone())
    }

    /// Every installed game of this server as making room weighs it: `kept` are never removed (a
    /// game being played, or one of these builds being fetched), and pinned ones neither.
    pub fn candidates(&self, played: &dyn Fn(i64) -> Option<String>, kept: &HashSet<i64>) -> Vec<storage::Candidate> {
        self.mine()
            .map(|i| storage::Candidate {
                rom_id: i.rom_id,
                title: i.name(),
                bytes: i.bytes,
                used: i.used(played(i.rom_id).as_deref()),
                kept: i.pinned || kept.contains(&i.rom_id) || self.is_queued(i.rom_id),
            })
            .collect()
    }

    /// What the downloads running now will weigh, as far as they said — what a budget counts as
    /// already spoken for.
    pub fn active_bytes(&self) -> u64 {
        self.active.iter().filter(|(item, _, _)| self.mine_item(item)).map(|(item, _, _)| item.bytes.unwrap_or(0)).sum()
    }

    /// This server's records, in id order.
    fn mine(&self) -> impl Iterator<Item = &Installed> {
        self.installed.values().filter(|i| same_host(&i.host, &self.host))
    }

    /// Record games found already on disk — see [`super::detect`] — for this server, skipping any a record
    /// already names. Answers how many were new.
    pub fn adopt(&mut self, found: Vec<Installed>) -> usize {
        let mut added = 0;
        for mut record in found {
            // Only a game that is nothing but on the server here: one queued, downloading or
            // unpacking since the look began has files of its own on the way — half-written, or
            // left by a failure — and its download records it when it is done.
            if self.state(record.rom_id) != SyncState::RemoteOnly {
                continue;
            }
            let key = (self.host.clone(), record.rom_id);
            record.host = self.host.to_string();
            self.installed.insert(key, record);
            added += 1;
        }
        if added > 0 {
            self.persist_installed();
        }
        added
    }

    /// Every file a record holds, by full path — what [`super::detect`] must not claim for another game.
    pub fn claimed(&self) -> HashSet<PathBuf> {
        self.installed.values().chain(&self.away).chain(&self.astray).flat_map(|i| i.files.iter().map(|f| i.dir.join(f))).collect()
    }

    /// A number that changes whenever which games are on disk here does — for keeping something
    /// worked out from [`Downloads::installed_ids`] without building the set to compare.
    pub fn installed_fingerprint(&self) -> u64 {
        self.mine().fold(self.host.len() as u64, |h, i| h.wrapping_mul(0x100_0000_01b3).wrapping_add(i.rom_id as u64))
    }

    /// The rom ids on disk — the *installed* filter, its chip count, and Home's "On this device"
    /// shelf. RomM's ids: a game with only a hack of it here is a game with something here.
    pub fn installed_ids(&self) -> HashSet<i64> {
        self.mine().map(Installed::rom).collect()
    }

    /// The id of every record on disk: each build and each version there is to start, remove or give a
    /// Steam shortcut.
    pub fn record_ids(&self) -> Vec<i64> {
        self.mine().map(|i| i.rom_id).collect()
    }

    /// What is on disk, largest first — the Downloads page's lower half, where the question being
    /// asked is which game to remove to get the space back.
    pub fn installed_by_size(&self) -> Vec<&Installed> {
        let mut all: Vec<&Installed> = self.mine().collect();
        all.sort_by_key(|i| std::cmp::Reverse(i.bytes));
        all
    }

    /// One game's record, for naming it after its library entry has gone.
    pub fn installed(&self, rom_id: i64) -> Option<&Installed> {
        self.installed.get(&self.key(rom_id))
    }

    pub fn installed_count(&self) -> usize {
        self.mine().count()
    }

    pub fn total_bytes(&self) -> u64 {
        self.mine().map(|i| i.bytes).sum()
    }

    /// Whether a worker is fetching or unpacking anything now.
    pub fn working(&self) -> bool {
        !self.active.is_empty()
    }

    /// Everything a worker is on or waiting for, running first and then in the order asked for.
    pub fn in_progress(&self) -> impl Iterator<Item = (&QueueItem, f32)> {
        self.all_pending().filter(|(item, _)| self.mine_item(item))
    }

    /// Every queue item, this server's and any other's — what gets persisted, and what the gate
    /// counts against. Only the reads above narrow to one server.
    fn all_pending(&self) -> impl Iterator<Item = (&QueueItem, f32)> {
        self.active
            .iter()
            .map(|(item, progress, _)| (item, *progress))
            .chain(self.queue.iter().map(|item| (item, 0.0)))
    }

    /// What stopped, and why, in the order it stopped.
    pub fn failures(&self) -> impl Iterator<Item = (&QueueItem, &str)> {
        self.failed
            .iter()
            .filter(|(item, _)| self.mine_item(item))
            .map(|(item, why)| (item, why.as_str()))
    }

    /// Whether this game already has a worker or a place in the queue — so a second press on a tile
    /// is "it is already coming" rather than a second download of the same rom.
    pub fn is_queued(&self, rom_id: i64) -> bool {
        self.in_progress().any(|(item, _)| item.rom_id == rom_id)
    }

    /// Queue a game, stamping it with the server this is paired to. False when it was already
    /// queued or in flight.
    ///
    /// A game that failed before is cleared on the way in: this *is* the retry, and leaving the old
    /// reason beside a running download would be two answers at once.
    pub fn enqueue(&mut self, mut item: QueueItem) -> bool {
        if self.is_queued(item.rom_id) {
            return false;
        }
        item.host = self.host.to_string();
        let (host, rom_id) = (self.host.clone(), item.rom_id);
        self.failed.retain(|(i, _)| !(i.rom_id == rom_id && same_host(&i.host, &host)));
        self.queue.push_back(item);
        self.persist_queue();
        true
    }

    /// The next item to start, or None when the gate is full or nothing is waiting. Moves it into
    /// the active set, so the caller spawning work and this agreeing on what is running is one step.
    ///
    /// Only this server's items are handed out: the caller fetches with the connection it has, so
    /// giving it an item asked of another RomM would download whatever *that* server calls rom 10.
    /// Such an item keeps its place and is picked up if the device pairs back.
    pub fn start_next(&mut self) -> Option<QueueItem> {
        if self.active.len() >= CONCURRENCY {
            return None;
        }
        let at = self.queue.iter().position(|i| self.mine_item(i))?;
        let item = self.queue.remove(at)?;
        self.active.push((item.clone(), 0.0, false));
        self.persist_queue();
        Some(item)
    }

    /// Note how far a running download has got.
    ///
    /// Ignored for a game with no worker: a stream that still had a throttled report in it when its
    /// game was removed must not put the badge back.
    pub fn progress(&mut self, rom_id: i64, fraction: f32) {
        self.advance(rom_id, fraction, false);
    }

    /// Note how far a running download's unpacking has got.
    pub fn unpacking(&mut self, rom_id: i64, fraction: f32) {
        self.advance(rom_id, fraction, true);
    }

    fn advance(&mut self, rom_id: i64, fraction: f32, unpacking: bool) {
        let host = self.host.clone();
        if let Some((_, held, phase)) = self
            .active
            .iter_mut()
            .find(|(i, _, _)| i.rom_id == rom_id && same_host(&i.host, &host))
        {
            *held = fraction.clamp(0.0, 1.0);
            *phase = unpacking;
        }
    }

    /// Record what a worker finished with, and free its slot.
    pub fn finish(&mut self, rom_id: i64, result: Result<Installed, String>) {
        let item = self
            .active
            .iter()
            .position(|(i, _, _)| i.rom_id == rom_id)
            .map(|at| self.active.remove(at).0);
        self.persist_queue();
        // The *worker's* server, not whatever this is paired to now: a download that was running
        // when the device signed out or re-paired landed on the first server's disk, and has to be
        // recorded against it. Falls back to the current one for a result nothing was running.
        let host = item.as_ref().map(|i| i.host.clone()).unwrap_or_else(|| self.host.to_string());
        match result {
            Ok(mut installed) => {
                // Stamped here rather than in `fetch`, which knows the connection it used but not
                // how this session spells it — and those have to be the same answer.
                installed.host.clone_from(&host);
                let key: (std::sync::Arc<str>, i64) = (host.as_str().into(), rom_id);
                // What the player set on the record while it downloaded stays theirs.
                if let Some(before) = self.installed.get(&key) {
                    installed.pinned |= before.pinned;
                    installed.played_at = installed.played_at.take().or_else(|| before.played_at.clone());
                }
                // An extra leaves the game as up to date as it was — see `fetch`.
                if !item.as_ref().is_some_and(|i| i.extra) {
                    self.stale.remove(&key);
                }
                self.installed.insert(key, installed);
                self.persist_installed();
            }
            Err(why) => {
                // A result for a game nothing was running still has to be sayable, so the item is
                // reconstructed rather than dropped on the floor.
                let item = item.unwrap_or_else(|| QueueItem {
                    host,
                    rom_id,
                    system_id: String::new(),
                    title: format!("#{rom_id}"),
                    ..Default::default()
                });
                self.failed.push((item, why));
            }
        }
    }

    /// Put `record` in place of the one it is a new version of — what is here of a game after part
    /// of it went ([`super::shed`]). Nothing, when that record has gone meanwhile.
    pub fn replace(&mut self, record: Installed) {
        let key: (std::sync::Arc<str>, i64) = (record.host.as_str().into(), record.rom_id);
        if let Some(slot) = self.installed.get_mut(&key) {
            *slot = record;
            self.persist_installed();
        }
    }

    /// Stop asking for a game: take it out of the queue, or out of the running set — the caller stops
    /// its worker. Answers whether there was anything to stop.
    pub fn cancel(&mut self, rom_id: i64) -> bool {
        let host = self.host.clone();
        let mine = |i: &QueueItem| i.rom_id == rom_id && same_host(&i.host, &host);
        let (queued, running) = (self.queue.len(), self.active.len());
        self.queue.retain(|i| !mine(i));
        self.active.retain(|(i, _, _)| !mine(i));
        let stopped = self.queue.len() != queued || self.active.len() != running;
        if stopped {
            self.persist_queue();
        }
        stopped
    }

    /// Forget a game: drop its record and hand back what was on disk, for the caller to delete.
    ///
    /// Splitting the two is what keeps the file removal off the UI thread while the page updates in
    /// the same frame as the press. A failed delete leaves files behind rather than a record of
    /// files that are gone, which is the harmless direction: the next download overwrites them.
    ///
    /// On a game that only failed this is "dismiss": the reason goes and nothing was on disk.
    /// Forget why a download of `rom_id` failed — and nothing else: a failed update, disc or extra of
    /// a game here leaves the game. Answers whether there was a failure to forget.
    pub fn dismiss(&mut self, rom_id: i64) -> bool {
        let before = self.failed.len();
        self.failed.retain(|(i, _)| !(i.rom_id == rom_id && same_host(&i.host, &self.host)));
        before != self.failed.len()
    }

    pub fn remove(&mut self, rom_id: i64) -> Option<Installed> {
        self.failed.retain(|(i, _)| !(i.rom_id == rom_id && same_host(&i.host, &self.host)));
        let gone = self.installed.remove(&self.key(rom_id))?;
        self.stale.remove(&self.key(rom_id));
        self.persist_installed();
        Some(gone)
    }

    fn persist_queue(&self) {
        if self.writes {
            // Active items included: a worker that dies with the app has to be asked for again.
            // Every server's, not only this one's — an item is not abandoned by pairing elsewhere.
            let pending: Vec<&QueueItem> = self.all_pending().map(|(item, _)| item).collect();
            write_json(&self.store.join(PENDING_FILE), &pending);
        }
    }

    /// Write the records — merged with what another Deckhand on this device wrote since this one
    /// read them.
    ///
    /// `deckhand play`, started by Steam, reads the records as its game starts and notes when it
    /// was played as the game ends, perhaps hours later, perhaps with this window open throughout.
    /// Which games are here is this process's to say — it is the one that downloads and removes
    /// them — but a newer "last played" on disk is kept, or the window would write it away again
    /// and the space budget would think a game just played was the one to make room with. The two
    /// take turns through `installed.lock`.
    fn persist_installed(&self) {
        if !self.writes {
            return;
        }
        let path = self.store.join(INSTALLED_FILE);
        let _turn = lock(&self.store.join("installed.lock"));
        // By the files as well as the id: a rebuilt RomM's ids move between games, and a game's time
        // is its own files' — see `reconcile`.
        let played_elsewhere: HashMap<(String, i64, PathBuf, Vec<String>), String> = read_json::<Vec<Installed>>(&path)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| Some(((r.host, r.rom_id, r.dir, r.files), r.played_at?)))
            .collect();
        // A record downloaded again while its drive was away replaces the one set aside.
        let away = self.away.iter().filter(|a| !self.installed.contains_key(&(a.host.as_str().into(), a.rom_id)));
        let mut all: Vec<Installed> = self.installed.values().chain(away).chain(&self.astray).cloned().collect();
        for record in &mut all {
            let key = (record.host.clone(), record.rom_id, record.dir.clone(), record.files.clone());
            if let Some(there) = played_elsewhere.get(&key)
                && record.played_at.as_ref().is_none_or(|here| here < there)
            {
                record.played_at = Some(there.clone());
            }
        }
        write_json(&path, &all);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::downloads::delete;
    use std::fs;
    use std::path::Path;

    /// A store in a temp directory of its own, removed when the test ends.
    struct Store(PathBuf);

    impl Store {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("deckhand-downloads-{name}"));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn downloads(&self) -> Downloads {
            self.paired_to(HOST)
        }

        fn paired_to(&self, host: &str) -> Downloads {
            Downloads::load(self.0.clone(), host)
        }
    }

    impl Drop for Store {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const HOST: &str = "https://romm.local";

    /// `host` is left blank: `enqueue` stamps it, which is what every caller relies on.
    fn item(rom_id: i64) -> QueueItem {
        QueueItem {
            host: String::new(),
            rom_id,
            system_id: "snes".into(),
            title: format!("Game {rom_id}"),
            ..Default::default()
        }
    }

    fn installed_in(dir: &Path, rom_id: i64, files: &[&str]) -> Installed {
        for file in files {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"rom").unwrap();
        }
        Installed {
            // Stamped by `finish`, which is the only thing that knows which server this is.
            host: String::new(),
            rom_id,
            title: format!("Game {rom_id}"),
            system_id: "snes".into(),
            platform_id: None,
            dir: dir.to_path_buf(),
            files: files.iter().map(|f| f.to_string()).collect(),
            bytes: 3 * files.len() as u64,
            ..Default::default()
        }
    }

    #[test]
    fn the_window_and_a_launch_from_steam_keep_each_others_news() {
        let store = Store::new("two-writers");
        let games = store.0.join("roms");
        let mut window = store.downloads();
        for rom_id in [1, 2] {
            window.enqueue(item(rom_id));
            window.start_next();
            window.finish(rom_id, Ok(installed_in(&games.join(format!("g{rom_id}")), rom_id, &["game.sfc"])));
        }
        // `deckhand play 1` starts with the records as they are, and the game runs for a while.
        let launched = store.downloads();
        // Meanwhile the window removes game 2…
        assert!(window.remove(2).is_some());
        // …and the game ends: the launch reads the records afresh, as `cli::play` does, and notes it.
        drop(launched);
        store.downloads().mark_played(1, "2026-10-06T12:00:00Z");
        // The window writes again, knowing nothing of that play.
        window.set_pinned(1, true);

        let after = store.downloads();
        assert!(after.installed(2).is_none(), "the window's removal stands");
        assert_eq!(after.installed(1).and_then(|i| i.played_at.as_deref()), Some("2026-10-06T12:00:00Z"), "and so does the play");
    }

    #[test]
    fn a_press_shows_before_anything_is_asked_of_the_server() {
        let store = Store::new("optimistic");
        let mut downloads = store.downloads();
        assert_eq!(downloads.state(1), SyncState::RemoteOnly);
        assert!(downloads.enqueue(item(1)));
        assert_eq!(downloads.state(1), SyncState::Downloading(0.0), "queued, nothing asked yet");
    }

    #[test]
    fn a_second_press_on_the_same_game_is_not_a_second_download() {
        let store = Store::new("dedupe");
        let mut downloads = store.downloads();
        assert!(downloads.enqueue(item(1)));
        assert!(!downloads.enqueue(item(1)), "already queued");
        downloads.start_next();
        assert!(!downloads.enqueue(item(1)), "already in flight");
        assert_eq!(downloads.in_progress().count(), 1);
    }

    #[test]
    fn only_two_run_at_once_and_a_finish_frees_the_next() {
        let store = Store::new("gate");
        let mut downloads = store.downloads();
        for id in 1..=4 {
            downloads.enqueue(item(id));
        }
        assert_eq!(downloads.start_next().map(|i| i.rom_id), Some(1));
        assert_eq!(downloads.start_next().map(|i| i.rom_id), Some(2));
        assert_eq!(downloads.start_next(), None, "the gate is full at {CONCURRENCY}");

        downloads.finish(1, Err("no".into()));
        assert_eq!(downloads.start_next().map(|i| i.rom_id), Some(3), "in the order asked for");
    }

    #[test]
    fn a_finished_download_is_on_disk_and_a_failed_one_says_why() {
        let store = Store::new("finish");
        let mut downloads = store.downloads();
        downloads.enqueue(item(1));
        downloads.enqueue(item(2));
        downloads.start_next();
        downloads.start_next();

        let landed = installed_in(&store.0, 1, &["game.sfc"]);
        downloads.finish(1, Ok(landed));
        downloads.finish(2, Err("the download stopped early".into()));

        assert_eq!(downloads.state(1), SyncState::Installed);
        assert_eq!(downloads.state(2), SyncState::Failed("the download stopped early".into()));
        assert_eq!(downloads.installed_ids(), HashSet::from([1]));
        assert_eq!(downloads.total_bytes(), 3);
        assert_eq!(downloads.in_progress().count(), 0, "both slots are free again");
        // The page can still name the game that failed, though its worker is gone.
        assert_eq!(
            downloads.failures().map(|(i, _)| i.title.clone()).collect::<Vec<_>>(),
            vec!["Game 2"]
        );
    }

    #[test]
    fn progress_from_a_removed_game_does_not_put_its_badge_back() {
        let store = Store::new("stale-progress");
        let mut downloads = store.downloads();
        downloads.enqueue(item(1));
        downloads.start_next();
        downloads.finish(1, Ok(installed_in(&store.0, 1, &["game.sfc"])));
        downloads.remove(1);

        // The worker's stream can still have a throttled report in it when the game goes.
        downloads.progress(1, 0.5);
        assert_eq!(downloads.state(1), SyncState::RemoteOnly, "no worker, no badge");
    }

    #[test]
    fn a_running_download_reports_how_far_it_has_got() {
        let store = Store::new("progress");
        let mut downloads = store.downloads();
        downloads.enqueue(item(1));
        downloads.start_next();
        downloads.progress(1, 0.42);
        assert_eq!(downloads.state(1), SyncState::Downloading(0.42));
        // A server that under-reports a file's size can push the fraction past the end.
        downloads.progress(1, 1.9);
        assert_eq!(downloads.state(1), SyncState::Downloading(1.0));
    }

    #[test]
    fn the_queue_and_what_is_on_disk_survive_a_restart() {
        let store = Store::new("restart");
        {
            let mut downloads = store.downloads();
            downloads.enqueue(item(1));
            downloads.enqueue(item(2));
            // One was in flight when the app went away: it has to be asked for again, because its
            // partial file went with its worker.
            downloads.start_next();
            downloads.finish(3, Ok(installed_in(&store.0, 3, &["other.sfc"])));
        }

        let next_run = store.downloads();
        assert_eq!(
            next_run.in_progress().map(|(i, _)| i.rom_id).collect::<Vec<_>>(),
            vec![1, 2],
            "both the started one and the waiting one come back"
        );
        assert_eq!(next_run.state(1), SyncState::Downloading(0.0), "and show their badge at once");
        assert_eq!(next_run.state(3), SyncState::Installed);
    }

    #[test]
    fn an_install_whose_files_went_missing_is_not_offered_as_installed() {
        let store = Store::new("pruned");
        {
            let mut downloads = store.downloads();
            downloads.finish(1, Ok(installed_in(&store.0, 1, &["here.sfc"])));
            downloads.finish(2, Ok(installed_in(&store.0, 2, &["gone.sfc"])));
        }
        fs::remove_file(store.0.join("gone.sfc")).unwrap();

        let next_run = store.downloads();
        assert_eq!(next_run.installed_ids(), HashSet::from([1]), "deleted outside the app");
    }

    #[test]
    fn removing_a_game_takes_its_files_and_the_folders_it_emptied() {
        let store = Store::new("remove");
        let psx = store.0.join("psx");
        let installed = installed_in(
            &psx,
            1,
            &["Drifter 2 (USA)/disc1.cue", "Drifter 2 (USA)/disc1.bin", "Drifter 2 (USA)/Drifter 2.m3u"],
        );
        // A folder with something of the user's in it survives.
        let snes = store.0.join("snes");
        let sibling = installed_in(&snes, 2, &["other.sfc"]);
        fs::write(snes.join("notes.txt"), b"mine").unwrap();

        assert_eq!(delete(&installed).unwrap(), 3);
        assert!(!psx.join("Drifter 2 (USA)").exists(), "the rom's own folder went with it");
        assert!(!psx.exists(), "and the platform folder it emptied");
        assert!(store.0.exists(), "but never the downloads folder itself");

        assert_eq!(delete(&sibling).unwrap(), 1);
        assert!(snes.exists(), "a folder still holding something is left alone");
        assert!(snes.join("notes.txt").exists());
    }

    #[test]
    fn removing_a_game_already_gone_from_disk_still_succeeds() {
        let store = Store::new("remove-missing");
        let installed = installed_in(&store.0, 1, &["game.sfc"]);
        fs::remove_file(store.0.join("game.sfc")).unwrap();
        assert_eq!(delete(&installed).unwrap(), 0, "already gone is the outcome asked for");
    }

    #[test]
    fn a_second_server_s_game_ten_is_not_this_server_s_game_ten() {
        let store = Store::new("two-servers");
        {
            let mut first = store.downloads();
            first.finish(10, Ok(installed_in(&store.0, 10, &["first.sfc"])));
            assert_eq!(first.installed_ids(), HashSet::from([10]));
        }

        // Same device, a different RomM. Its rom 10 is a different game entirely, and must not
        // show as already downloaded.
        let mut second = store.paired_to("https://other.example.com");
        assert_eq!(second.state(10), SyncState::RemoteOnly);
        assert_eq!(second.installed_count(), 0);
        assert_eq!(second.total_bytes(), 0);
        second.finish(10, Ok(installed_in(&store.0, 10, &["second.sfc"])));
        assert_eq!(second.installed_count(), 1);

        // And coming back to the first server finds its own record still there, not overwritten.
        let first = store.downloads();
        assert_eq!(first.state(10), SyncState::Installed);
        assert_eq!(first.installed_by_size()[0].files, vec!["first.sfc"]);
    }

    #[test]
    fn a_queue_asked_of_one_server_is_never_handed_to_another() {
        let store = Store::new("queue-host");
        {
            let mut first = store.downloads();
            first.enqueue(item(1));
        }

        // Fetching this with the other server's connection would download whatever *that* server
        // calls rom 1, so it is neither shown nor started — but it keeps its place.
        let mut other = store.paired_to("https://other.example.com");
        assert_eq!(other.in_progress().count(), 0);
        assert_eq!(other.state(1), SyncState::RemoteOnly);
        assert_eq!(other.start_next(), None, "and no worker is given it");

        // Pairing back picks it up where it was left.
        other.set_host(HOST);
        assert_eq!(other.start_next().map(|i| i.rom_id), Some(1));
    }

    #[test]
    fn signing_out_hides_the_queue_rather_than_abandoning_it() {
        let store = Store::new("sign-out");
        let mut downloads = store.downloads();
        downloads.finish(1, Ok(installed_in(&store.0, 1, &["kept.sfc"])));
        downloads.enqueue(item(2));
        downloads.finish(3, Err("the download stopped early".into()));

        downloads.set_host("");
        assert_eq!(downloads.in_progress().count(), 0, "nothing signed out can fetch it");
        assert_eq!(downloads.failures().count(), 0);
        assert_eq!(downloads.installed_count(), 0, "and no other server's library shows through");
        assert!(store.0.join("kept.sfc").is_file(), "but the files are real and stay");

        // Signing back in finds all three again.
        downloads.set_host(HOST);
        assert_eq!(downloads.state(1), SyncState::Installed);
        assert_eq!(downloads.in_progress().count(), 1);
        assert_eq!(downloads.failures().count(), 1);
    }

    #[test]
    fn a_download_that_lands_after_a_sign_out_is_recorded_against_the_server_it_came_from() {
        let store = Store::new("late-finish");
        let mut downloads = store.downloads();
        downloads.enqueue(item(1));
        downloads.start_next();
        // The worker is still talking to the first server when the device signs out.
        downloads.set_host("");
        downloads.finish(1, Ok(installed_in(&store.0, 1, &["landed.sfc"])));

        assert_eq!(downloads.state(1), SyncState::RemoteOnly, "not this server's game");
        downloads.set_host(HOST);
        assert_eq!(
            downloads.state(1),
            SyncState::Installed,
            "but recorded against the one that served it"
        );
    }

    #[test]
    fn a_retry_replaces_the_failure_it_is_retrying() {
        let store = Store::new("retry");
        let mut downloads = store.downloads();
        downloads.enqueue(item(1));
        downloads.start_next();
        downloads.finish(1, Err("the download stopped early".into()));

        assert!(downloads.enqueue(item(1)));
        assert_eq!(downloads.state(1), SyncState::Downloading(0.0));
        assert_eq!(downloads.failures().count(), 0, "one answer at a time, not two");
    }

    #[test]
    fn dismissing_a_failure_puts_the_game_back_to_fetchable() {
        let store = Store::new("dismiss");
        let mut downloads = store.downloads();
        downloads.enqueue(item(1));
        downloads.start_next();
        downloads.finish(1, Err("not connected to RomM".into()));

        assert!(downloads.remove(1).is_none(), "nothing was on disk to delete");
        assert_eq!(downloads.state(1), SyncState::RemoteOnly);
    }

    #[test]
    fn what_is_on_disk_is_listed_largest_first() {
        let store = Store::new("by-size");
        let mut downloads = store.downloads();
        downloads.finish(1, Ok(installed_in(&store.0, 1, &["small.sfc"])));
        downloads.finish(2, Ok(installed_in(&store.0, 2, &["a.cue", "a.bin", "b.cue"])));
        assert_eq!(
            downloads.installed_by_size().iter().map(|i| i.rom_id).collect::<Vec<_>>(),
            vec![2, 1]
        );
    }

    #[test]
    fn a_rom_romm_changed_since_it_was_downloaded_is_an_update_and_an_old_record_adopts_a_fingerprint() {
        let store = Store::new("updates");
        let mut downloads = store.downloads();
        let mut games = crate::library::fixtures::library(2).all_games().to_vec();
        games[0].fingerprint = Some(Fingerprint { bytes: 3, md5: Some("new".into()) });
        games[1].fingerprint = Some(Fingerprint { bytes: 3, md5: Some("same".into()) });
        let (a, b) = (games[0].rom_id, games[1].rom_id);
        let library = Library::new(crate::library::fixtures::library(2).systems, games);

        let dir = store.0.join("roms");
        let mut changed = installed_in(&dir, a, &["a.sfc"]);
        changed.fingerprint = Some(Fingerprint { bytes: 3, md5: Some("old".into()) });
        // From before fingerprints: its file is exactly RomM's size, so it is taken to be RomM's.
        let legacy = installed_in(&dir, b, &["b.sfc"]);
        for (id, record) in [(a, changed), (b, legacy)] {
            downloads.enqueue(item(id));
            downloads.start_next();
            downloads.finish(id, Ok(record));
        }

        downloads.check_updates(&library);
        assert_eq!(downloads.state(a), SyncState::UpdateAvailable);
        assert_eq!(downloads.state(b), SyncState::Installed);
        assert_eq!(downloads.installed(b).unwrap().fingerprint.as_ref().and_then(|f| f.md5.as_deref()), Some("same"));
        assert_eq!(downloads.state_of([999, a]), SyncState::UpdateAvailable, "a game's state covers every build of it");
    }

    #[test]
    fn an_extra_leaves_the_game_as_it_was_and_dismissing_a_failed_one_leaves_the_game_here() {
        let store = Store::new("failed-extra");
        let mut downloads = store.downloads();
        let mut games = crate::library::fixtures::library(1).all_games().to_vec();
        games[0].fingerprint = Some(Fingerprint { bytes: 3, md5: Some("new".into()) });
        let a = games[0].rom_id;
        let library = Library::new(crate::library::fixtures::library(1).systems, games);
        let mut record = installed_in(&store.0.join("roms"), a, &["a.sfc"]);
        record.fingerprint = Some(Fingerprint { bytes: 3, md5: Some("old".into()) });
        downloads.enqueue(item(a));
        downloads.start_next();
        downloads.finish(a, Ok(record.clone()));
        downloads.check_updates(&library);
        assert_eq!(downloads.state(a), SyncState::UpdateAvailable);

        let manual = || QueueItem { files: Some(vec![9]), label: Some("Manual".into()), extra: true, ..item(a) };
        downloads.enqueue(manual());
        downloads.start_next();
        downloads.finish(a, Ok(record));
        assert_eq!(downloads.state(a), SyncState::UpdateAvailable, "the manual is no update of the game");

        downloads.enqueue(manual());
        downloads.start_next();
        downloads.finish(a, Err("the server went away".into()));
        assert_eq!(downloads.state(a), SyncState::UpdateAvailable, "a failed extra doesn't stop the game being played");
        assert_eq!(downloads.failures().count(), 1, "the Downloads page has it to retry");
        assert!(downloads.dismiss(a));
        assert!(downloads.installed(a).is_some(), "and dismissing it leaves the game here");
        assert_eq!(downloads.failures().count(), 0);
    }

    /// A library of SNES games, each (rom id, file name, when RomM made it).
    fn rebuilt(games: &[(i64, &str, Option<&str>)]) -> Library {
        let games = games
            .iter()
            .map(|(id, stem, born)| crate::library::Game {
                rom_id: *id,
                title: stem.to_string(),
                system_id: "snes".into(),
                file_stems: vec![(*id, stem.to_string())],
                created_at: born.map(str::to_string),
                ..Default::default()
            })
            .collect();
        Library::new(crate::library::fixtures::library(1).systems, games)
    }

    fn stamp(stem: &str, born: &str) -> Option<Stamp> {
        Some(Stamp { stem: stem.into(), born: Some(born.into()) })
    }

    /// What is on disk, as `finish` records it.
    fn on_disk(downloads: &mut Downloads, record: Installed) {
        let id = record.rom_id;
        downloads.enqueue(item(id));
        downloads.start_next();
        downloads.finish(id, Ok(record));
    }

    const BEFORE: &str = "2026-08-01T22:26:48+00:00";
    const AFTER: &str = "2026-10-12T19:00:00+00:00";

    #[test]
    fn a_game_a_rebuilt_romm_keeps_under_another_id_follows_it_there_and_leaves_its_old_one_to_the_game_now_there() {
        let store = Store::new("rebuilt-moved");
        let mut downloads = store.downloads();
        let mut harbour = installed_in(&store.0.join("roms"), 1, &["Sunken Harbour (USA).sfc"]);
        harbour.stamp = stamp("Sunken Harbour (USA)", BEFORE);
        on_disk(&mut downloads, harbour);

        let done = downloads.reconcile(&rebuilt(&[(1, "Zephyr (Japan)", Some(AFTER)), (7, "Sunken Harbour (USA)", Some(AFTER))]));

        assert_eq!(done, Reconciled { moved: vec![(1, 7)], astray: vec![] });
        let record = downloads.installed(7).expect("under the id RomM keeps it under now");
        assert_eq!(record.formerly, [1]);
        assert_eq!(record.stamp, stamp("Sunken Harbour (USA)", AFTER), "and held to that rom from now on");
        assert_eq!(downloads.state(1), SyncState::RemoteOnly, "Zephyr is not on this device");
        assert_eq!(downloads.installed_as(1).map(|r| r.rom_id), Some(7), "a Steam shortcut made with the old id still starts it");
        assert!(store.downloads().installed(7).is_some(), "and it is written down");
    }

    #[test]
    fn a_game_romm_no_longer_has_is_set_aside_with_its_files_and_comes_back_when_romm_has_it_again() {
        let store = Store::new("rebuilt-astray");
        let mut downloads = store.downloads();
        let mut bramble = installed_in(&store.0.join("roms"), 1, &["Bramble Kingdom (USA).z64"]);
        bramble.stamp = stamp("Bramble Kingdom (USA)", BEFORE);
        on_disk(&mut downloads, bramble);

        let without = rebuilt(&[(1, "Zephyr (Japan)", Some(AFTER))]);
        assert_eq!(downloads.reconcile(&without), Reconciled { moved: vec![], astray: vec!["Game 1".into()] });
        assert!(downloads.installed(1).is_none() && downloads.installed_ids().is_empty(), "out of every list");
        assert!(downloads.claimed().contains(&store.0.join("roms/Bramble Kingdom (USA).z64")), "its files still its own");
        assert_eq!(downloads.reconcile(&without), Reconciled::default(), "said once");

        let mut reopened = store.downloads();
        assert!(reopened.installed(1).is_none(), "set aside across a restart too");
        let back = rebuilt(&[(1, "Zephyr (Japan)", Some(AFTER)), (12, "Bramble Kingdom (USA)", Some(AFTER))]);
        assert_eq!(reopened.reconcile(&back).moved, [(1, 12)]);
        assert!(reopened.installed(12).is_some_and(|r| !r.astray));
    }

    #[test]
    fn a_record_from_before_stamps_is_vouched_for_by_its_files_or_romm_s_hash_and_a_renamed_file_is_still_its_game() {
        let store = Store::new("rebuilt-vouched");
        let mut downloads = store.downloads();
        let dir = store.0.join("roms");
        on_disk(&mut downloads, installed_in(&dir, 1, &["Golden Tactics (USA).sfc"]));
        let mut hashed = installed_in(&dir, 2, &["unpacked.sfc"]);
        hashed.fingerprint = Some(Fingerprint { bytes: 3, md5: Some("abc".into()) });
        on_disk(&mut downloads, hashed);
        let mut renamed = installed_in(&dir, 3, &["Old Name.sfc"]);
        renamed.stamp = stamp("Old Name", BEFORE);
        on_disk(&mut downloads, renamed);
        on_disk(&mut downloads, installed_in(&dir, 4, &["Not Loaded.sfc"]));

        let mut library = rebuilt(&[(1, "Golden Tactics (USA)", Some(BEFORE)), (2, "Starfarer (USA)", None), (3, "New Name", Some(BEFORE))]);
        let mut games = library.all_games().to_vec();
        games[1].fingerprint = Some(Fingerprint { bytes: 3, md5: Some("abc".into()) });
        library = Library::new(library.systems.clone(), games);

        assert_eq!(downloads.reconcile(&library), Reconciled::default());
        assert_eq!(downloads.installed(1).unwrap().stamp, stamp("Golden Tactics (USA)", BEFORE), "taken from the library");
        assert!(downloads.installed(2).unwrap().stamp.is_some(), "the same content is the same rom");
        assert_eq!(downloads.installed(3).unwrap().stamp, stamp("New Name", BEFORE), "the same row in RomM, renamed");
        assert_eq!(downloads.installed(4).unwrap().stamp, None, "a game the library does not hold is left as it was");
    }

    #[test]
    fn two_games_a_rebuild_swapped_the_ids_of_each_follow_their_own() {
        let store = Store::new("rebuilt-swapped");
        let mut downloads = store.downloads();
        let dir = store.0.join("roms");
        for (id, stem) in [(1, "Alpha (USA)"), (2, "Beta (USA)")] {
            let mut record = installed_in(&dir, id, &[&format!("{stem}.sfc")]);
            record.stamp = stamp(stem, BEFORE);
            on_disk(&mut downloads, record);
        }

        let done = downloads.reconcile(&rebuilt(&[(1, "Beta (USA)", Some(AFTER)), (2, "Alpha (USA)", Some(AFTER))]));

        assert_eq!(done.moved.len(), 2);
        assert_eq!(downloads.installed(1).unwrap().files, ["Beta (USA).sfc"]);
        assert_eq!(downloads.installed(2).unwrap().files, ["Alpha (USA).sfc"]);
    }

    #[test]
    fn a_pinned_game_and_one_being_fetched_are_never_what_makes_room() {
        let store = Store::new("room");
        let mut downloads = store.downloads();
        let dir = store.0.join("roms");
        for (id, played) in [(1, "2026-01-01T00:00:00Z"), (2, "2026-02-01T00:00:00Z"), (3, "2026-03-01T00:00:00Z")] {
            let mut record = installed_in(&dir, id, &[&format!("{id}.sfc")]);
            record.played_at = Some(played.into());
            downloads.enqueue(item(id));
            downloads.start_next();
            downloads.finish(id, Ok(record));
        }
        downloads.set_pinned(1, true);
        let kept: HashSet<i64> = [2].into_iter().collect();
        let candidates = downloads.candidates(&|_| None, &kept);
        let gone: Vec<i64> = storage::make_room(&candidates, 7, 3).iter().map(|c| c.rom_id).collect();
        assert_eq!(gone, [3], "1 is pinned and 2 is being played: 3 goes, though it was played last");
    }

    #[test]
    fn a_game_on_a_drive_that_is_not_in_comes_back_with_it() {
        let store = Store::new("away");
        let card = store.0.join("card");
        {
            let mut downloads = store.downloads();
            downloads.enqueue(item(5));
            downloads.start_next();
            downloads.finish(5, Ok(installed_in(&card.join("snes"), 5, &["Game.sfc"])));
        }
        // The card is out: its folder is not there.
        fs::rename(&card, store.0.join("card-out")).unwrap();
        let mut downloads = store.downloads();
        assert_eq!(downloads.state(5), SyncState::RemoteOnly, "not offered while it is away");
        // Something else is recorded meanwhile, which writes the records back out.
        downloads.enqueue(item(6));
        downloads.start_next();
        downloads.finish(6, Ok(installed_in(&store.0.join("home/snes"), 6, &["Other.sfc"])));

        fs::rename(store.0.join("card-out"), &card).unwrap();
        let downloads = store.downloads();
        assert_eq!(downloads.state(5), SyncState::Installed, "back with the card");
        assert_eq!(downloads.state(6), SyncState::Installed);
    }
}
