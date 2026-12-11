//! What a save channel holds, and what a push would make of it — worked out here rather than asked
//! of RomM.
//!
//! A channel is one playthrough of one game. Its snapshots are immutable, each the whole of a save
//! and a bank of states at one moment, and the channel's *current* is the one a device plays from.
//! RomM identifies a snapshot's content by a digest it computes, and that digest is the sync's
//! equality test: two snapshots with the same digest hold the same progress, whatever device or
//! emulator wrote them.
//!
//! The digest is a pure function of the content, so this module computes it too. That is what makes
//! the common case free: a sweep that finds the local save already matching the channel's current
//! can say so without a request, and a push that would change nothing is never sent. The two halves
//! that have to agree with RomM to the byte are both here:
//!
//! - [`Content::digest`] — `sha256` over the same canonical JSON RomM hashes
//!   (`handler/snapshots/manifest.snapshot_digest`).
//! - [`resolve`] — how a manifest's omissions are filled from its parent
//!   (`handler/snapshots/manifest.resolve`), since a push declares only what changed and the
//!   snapshot it makes is the parent with those changes applied.
//!
//! A manifest that names its save by `copy_of` has no local answer — only the server knows what it
//! will copy — so [`resolve`] returns None rather than a digest that would be wrong.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use serde::{Deserialize, Serialize};

use crate::library::Stamp;
use super::session::Thread;
use super::{Choice, Report, describe, names};
use crate::config::Connection;
use crate::romm::client::{Part, PushedSnapshot};
use crate::romm::models::{
    Channel, ChannelKey, ConflictReason, Manifest, SaveEntry, SaveFormat, SaveShape, Snapshot, SnapshotConflict,
};
use crate::romm::{ApiError, RommClient};

/// The save of a resolved snapshot, by the hash of its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// RomM's content hash — see [`crate::sync::hash::of_upload`].
    pub hash: String,
    pub shape: Option<SaveShape>,
    pub format: Option<SaveFormat>,
}

/// A snapshot's content once its parent has filled what it left out: one save, and a bank of states
/// by core and slot. This is what a digest is over, and all it is over — no device, no emulator, no
/// time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Content {
    pub save: Option<Saved>,
    /// Core → slot → content hash.
    pub bank: BTreeMap<String, BTreeMap<String, String>>,
}

impl Content {
    /// What `snapshot` holds, as RomM sent it. A save or state RomM has not hashed is left out: it
    /// cannot take part in a digest, and a content that quietly carried it would compare equal to
    /// one that did not hold it at all.
    pub fn of(snapshot: &Snapshot) -> Self {
        let save = snapshot.save.as_ref().and_then(|s| {
            Some(Saved {
                hash: s.content_hash.clone()?,
                shape: s.shape.as_deref().and_then(SaveShape::parse),
                format: s.format.as_deref().and_then(SaveFormat::parse),
            })
        });
        let bank = snapshot
            .states
            .iter()
            .filter_map(|(core, slots)| {
                let slots: BTreeMap<String, String> = slots
                    .iter()
                    .filter_map(|(slot, state)| Some((slot.clone(), state.content_hash.clone()?)))
                    .collect();
                (!slots.is_empty()).then(|| (core.clone(), slots))
            })
            .collect();
        Self { save, bank }
    }

    /// RomM's digest of this content, `sha256:` and the hex as the API gives it — so it compares
    /// against [`Snapshot::digest`] as it stands.
    pub fn digest(&self) -> String {
        let hex: String = Sha256::digest(self.canonical().as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        format!("sha256:{hex}")
    }

    /// Whether `snapshot` already holds exactly this — the one test that decides a push is not
    /// worth making.
    pub fn matches(&self, snapshot: &Snapshot) -> bool {
        !snapshot.digest.is_empty() && snapshot.digest == self.digest()
    }

    /// The canonical JSON RomM hashes: Python's `json.dumps(sort_keys=True,
    /// separators=(",", ":"))`, whose field order is alphabetical rather than declared and whose
    /// strings escape everything outside printable ASCII.
    fn canonical(&self) -> String {
        let mut out = String::from("{\"save\":");
        match &self.save {
            None => out.push_str("null"),
            Some(save) => {
                // Alphabetical, as `sort_keys` leaves them: format, hash, shape.
                out.push_str("{\"format\":");
                out.push_str(&quoted(save.format.map(SaveFormat::as_str)));
                out.push_str(",\"hash\":");
                out.push_str(&quoted(Some(save.hash.as_str())));
                out.push_str(",\"shape\":");
                out.push_str(&quoted(save.shape.map(SaveShape::as_str)));
                out.push('}');
            }
        }
        out.push_str(",\"states\":{");
        let mut cores = self.bank.iter().filter(|(_, slots)| !slots.is_empty()).peekable();
        while let Some((core, slots)) = cores.next() {
            out.push_str(&quoted(Some(core)));
            out.push_str(":{");
            let mut entries = slots.iter().peekable();
            while let Some((slot, hash)) = entries.next() {
                out.push_str(&quoted(Some(slot)));
                out.push(':');
                out.push_str(&quoted(Some(hash)));
                if entries.peek().is_some() {
                    out.push(',');
                }
            }
            out.push('}');
            if cores.peek().is_some() {
                out.push(',');
            }
        }
        out.push_str("}}");
        out
    }
}

/// The snapshot a push would make: `manifest`'s content with whatever it leaves out taken from
/// `parent`.
///
/// None when the answer is the server's to give — a save named by `copy_of`, whose hash is whatever
/// the copied save turns out to hold. Everything else is decided here, so a caller can compare the
/// result's digest with the channel's current and send nothing when they agree.
///
/// A hardcore snapshot holds no states at all, however many the parent had: RomM drops the bank
/// rather than carry it, and so does this.
pub fn resolve(manifest: &Manifest, parent: Option<&Content>) -> Option<Content> {
    let save = match &manifest.save {
        // Left out of the manifest: the parent's save carries over.
        None => parent.and_then(|p| p.save.clone()),
        // Explicitly null: the snapshot has no save.
        Some(None) => None,
        Some(Some(entry)) => match (&entry.hash, entry.copy_of) {
            (Some(hash), _) => Some(Saved { hash: hash.clone(), shape: entry.shape, format: entry.format }),
            // Only the server knows what a copy holds.
            (None, Some(_)) => return None,
            (None, None) => None,
        },
    };
    if manifest.is_hardcore {
        return Some(Content { save, bank: BTreeMap::new() });
    }
    let mut bank = parent.map(|p| p.bank.clone()).unwrap_or_default();
    for (core, slots) in &manifest.states {
        if slots.is_empty() {
            // A core listed with no slots is removed; one listed with slots replaces all of its.
            bank.remove(core);
        } else {
            bank.insert(core.clone(), slots.clone());
        }
    }
    Some(Content { save, bank })
}

/// One JSON string, escaped as Python's `json.dumps` with `ensure_ascii` does — or `null`.
///
/// Everything outside printable ASCII goes to `\uXXXX`, astral characters as a surrogate pair, which
/// is where this parts company with any ordinary JSON writer. Core and slot names are the only
/// values that could reach it, and RomM's own are ASCII, but the digest is an equality test: it has
/// to agree on the values it will never see as much as on the ones it will.
fn quoted(value: Option<&str>) -> String {
    let Some(value) = value else { return "null".to_string() };
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

/// The label RomM's own migration gives a channel made from the `autosave` or `default` slot, and
/// so the one Deckhand's saves belong in — see `handler/snapshots/legacy.channel_label`.
pub const DEFAULT_LABEL: &str = "default";

/// Which of a game's channels this device syncs, out of what RomM holds for it.
///
/// A game can have several. RomM's migration made one per slot, so a game Deckhand synced and the
/// web player also wrote has a `default` channel and a `battery` one holding the same bytes, and a
/// playthrough someone started by hand has whatever they called it. Deckhand writes one save per
/// game, so it has to pick one and leave the others alone rather than treat the newest as the
/// game's.
///
/// In order: the one this device last agreed with, else the one labelled `default`, else the newest
/// — and `None` when there is nothing to pick, which is the caller's cue to make `default`.
///
/// Two kinds are never picked. Someone else's channel is read-only here, whatever it is labelled.
/// A hardcore channel is a run recorded under RetroAchievements' rules, and an ordinary save pushed
/// into it is the downgrade RomM refuses, so a sync that chose one would fail every time it ran.
pub fn pick<'a>(channels: &'a [Channel], last: Option<&str>) -> Option<&'a Channel> {
    let ours: Vec<&Channel> = channels.iter().filter(|c| c.is_own && !c.is_hardcore).collect();
    if let Some(last) = last
        && let Some(found) = ours.iter().copied().find(|c| c.id == last)
    {
        return Some(found);
    }
    ours.iter()
        .copied()
        // RomM keys a migrated channel by its label lower-cased, so the match is too.
        .find(|c| c.label.eq_ignore_ascii_case(DEFAULT_LABEL))
        .or_else(|| ours.iter().copied().max_by_key(|c| (c.updated_at.clone(), c.created_at.clone(), c.id.clone())))
}

/// What this device last agreed with one channel — the memory that says which side moved since.
///
/// The slot engine's [`super::index::Entry`] cannot answer this: it remembers a save id, and a
/// channel's history is a line of snapshots whose content is identified by a digest. Both are kept
/// while the two engines run side by side.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agreed {
    pub rom_id: i64,
    /// The channel's UUID, as RomM spells it.
    pub channel_id: String,
    /// The snapshot both sides held. Zero in an agreement about an empty channel.
    pub snapshot_id: i64,
    /// That snapshot's digest, `sha256:` and all. Kept so a channel wound back to content this
    /// device already holds is recognised by what it holds rather than by which snapshot it is.
    pub digest: String,
    /// RomM's content hash of this device's save at the time — see [`super::hash::of_upload`].
    pub hash: String,
    /// Which of the game's rows RomM files its channels under. Kept so a sweep need not ask: only
    /// `GET /api/roms/{id}` says which files a game has, and asking that of every game on the
    /// device would be a request each. None in an agreement from before this was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<ChannelKey>,
    /// Which rom `rom_id` was, so an agreement is not read against a rebuilt library — see
    /// [`super::index::Entry::stamp`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Stamp>,
    /// RomM's id for this device when this was written: which server the agreement is with. A
    /// snapshot id is one database's, so an agreement without this is not read as another's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

/// What each side holds for one channel, as the decision is made from it.
#[derive(Debug, Clone, Copy)]
pub struct Standing<'a> {
    /// The snapshot a push from this device would make — [`resolve`] of its manifest against the
    /// channel's current. None when this device has no save for the game.
    pub mine: Option<&'a Content>,
    /// RomM's content hash of this device's save now. None with `mine`.
    pub hash: Option<&'a str>,
    /// What this device last agreed with *this* channel, and no other.
    pub agreed: Option<&'a Agreed>,
    /// The channel's current snapshot. None while the channel is empty.
    pub current: Option<&'a Snapshot>,
}

/// What one game's save needs, from what each side has done since they last agreed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// Neither side holds anything. A sweep says nothing about it.
    Nothing,
    InSync,
    Push,
    Pull,
    /// Both sides moved since they last agreed, and they do not hold the same thing.
    Conflict,
}

impl Standing<'_> {
    /// The plan, which costs no request: the digest settles it where the two sides agree, and the
    /// remembered snapshot settles it where they do not.
    ///
    /// The digest is what makes this cheaper than the slot engine's equivalent. There, two sides
    /// that had both changed to the *same* content could only be found to agree by downloading
    /// RomM's copy and comparing the bytes. Here the content is named by a hash RomM computed and
    /// this device can compute, so a save that another device already pushed is recognised as
    /// already up without a byte moving.
    pub fn plan(&self) -> Plan {
        match (self.mine, self.current) {
            (None, None) => Plan::Nothing,
            // RomM holds a playthrough this device has no save for: the first pull.
            (None, Some(_)) => Plan::Pull,
            // An empty channel, which the first push seeds.
            (Some(_), None) => Plan::Push,
            (Some(mine), Some(current)) => {
                if mine.matches(current) {
                    return Plan::InSync;
                }
                let local_changed = self.agreed.is_none_or(|a| Some(a.hash.as_str()) != self.hash);
                let server_changed = self.agreed.is_none_or(|a| a.snapshot_id != current.id);
                match (local_changed, server_changed) {
                    // The digests differ while nothing has moved on either side, which is not
                    // progress: the snapshot describes the same save another way — a shape or
                    // format this device would now declare differently. The next real change
                    // carries the correction up with it; a push now would only be noise.
                    (false, false) => Plan::InSync,
                    (true, false) => Plan::Push,
                    (false, true) => Plan::Pull,
                    (true, true) => Plan::Conflict,
                }
            }
        }
    }
}

/// The channel agreements this device has made, kept beside the save index.
///
/// Keyed by the local save the agreement is about, the way [`super::index::Index`] is and for the
/// same reason: two copies of one game's save in two folders are two agreements, not one entry they
/// take turns overwriting.
pub struct Memory {
    file: PathBuf,
    entries: BTreeMap<String, Agreed>,
}

impl Memory {
    /// Read the memory at `file`. Missing or unreadable is an empty one, which costs each save one
    /// run of looking new — and looking new loses nothing, since the digest recognises content both
    /// sides already hold. An unreadable file is moved aside rather than written over.
    pub fn load(file: PathBuf) -> Self {
        let entries = match fs::read_to_string(&file).map(|text| serde_json::from_str(&text)) {
            Ok(Ok(entries)) => entries,
            Ok(Err(_)) => {
                let _ = fs::rename(&file, file.with_extension("json.unreadable"));
                BTreeMap::new()
            }
            Err(_) => BTreeMap::new(),
        };
        Self { file, entries }
    }

    /// The agreement recorded for `save`, whichever channel and server it was with.
    pub fn get(&self, save: &Path) -> Option<&Agreed> {
        self.entries.get(&memory_key(save))
    }

    /// Record `agreed` for `save` and write the memory through — after every change, so a run cut
    /// short still remembers what it did.
    pub fn set(&mut self, save: &Path, agreed: Agreed) -> std::io::Result<()> {
        if self.entries.get(&memory_key(save)) == Some(&agreed) {
            return Ok(());
        }
        self.entries.insert(memory_key(save), agreed);
        self.write()
    }

    fn write(&self) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(&self.entries).map_err(std::io::Error::other)?;
        super::write_atomic(&self.file, &json)
    }
}

/// The path rebuilt from its components, so one file has one key however it was spelled — see
/// [`super::index`]'s own key.
fn memory_key(save: &Path) -> String {
    save.components().collect::<PathBuf>().to_string_lossy().into_owned()
}

impl Agreed {
    /// Whether this agreement can be read as being about the rom `rom_id` stamped `stamp`, made
    /// with the server this device knows as `device`, about the channel `channel_id`.
    ///
    /// All four have to line up, and a snapshot id is the reason. It is one database's: another
    /// server, or a RomM rebuilt from empty, numbers its snapshots from 1 as well, so an agreement
    /// read against the wrong one would call whichever snapshot now has that number the one both
    /// sides last held. Where either side does not know a thing — an agreement written before the
    /// device id was kept, a run with no library to stamp against — it is not held against it.
    pub fn is_about(&self, rom_id: i64, stamp: Option<&Stamp>, device: Option<&str>, channel_id: &str) -> bool {
        self.channel_id == channel_id
            && self.rom_id == rom_id
            && match (&self.stamp, stamp) {
                (Some(then), Some(now)) => then.same_row(now),
                _ => true,
            }
            && match (&self.device, device) {
                (Some(then), Some(now)) => then == now,
                _ => true,
            }
    }

    /// The channel this save was last synced with, if the agreement is one to go by — what
    /// [`pick`] is given, so a game with several channels keeps syncing the one it has been.
    pub fn channel_for(&self, rom_id: i64, stamp: Option<&Stamp>, device: Option<&str>) -> Option<&str> {
        self.is_about(rom_id, stamp, device, &self.channel_id).then_some(self.channel_id.as_str())
    }

    /// The channel key recorded for this save, if the agreement is one to go by.
    ///
    /// The rom row is checked but the server is not: a key is the library's, not one database's
    /// numbering of its saves, and the stamp is what says the library still has the game where it
    /// was. A key read against the wrong row is caught by RomM, which answers 404 for a file that
    /// is not there.
    pub fn key_for(&self, rom_id: i64, stamp: Option<&Stamp>) -> Option<ChannelKey> {
        let same_row = match (&self.stamp, stamp) {
            (Some(then), Some(now)) => then.same_row(now),
            _ => true,
        };
        (self.rom_id == rom_id && same_row).then_some(self.key).flatten()
    }
}

/// Make the push, carrying only the content RomM says it does not already have.
///
/// The manifest goes up alone first. RomM answers [`PushedSnapshot::Missing`] naming the parts it
/// needs, and only those are sent. So a save another device already pushed costs one request and
/// moves no bytes, and a new save costs two requests and moves itself once.
///
/// `send` is the push itself, given the parts to carry — [`RommClient::push_snapshot`] in use, and
/// a stand-in under test.
pub async fn offer<F, Fut>(parts: &[Part], mut send: F) -> Result<PushedSnapshot, ApiError>
where
    F: FnMut(Vec<Part>) -> Fut,
    Fut: std::future::Future<Output = Result<PushedSnapshot, ApiError>>,
{
    let wanted = match send(Vec::new()).await? {
        PushedSnapshot::Missing(wanted) => wanted,
        settled => return Ok(settled),
    };
    let carried: Vec<Part> = parts.iter().filter(|p| wanted.contains(&p.key())).cloned().collect();
    if carried.len() != wanted.len() {
        // The server asked for content this device cannot produce. Sending the push again would
        // only have it ask once more, so it stops here and says which part was wanted.
        let held: Vec<String> = parts.iter().map(Part::key).collect();
        let short: Vec<&str> = wanted.iter().filter(|k| !held.contains(k)).map(String::as_str).collect();
        return Err(ApiError::new(
            400,
            format!("RomM asked for content this device does not hold ({}).", short.join(", ")),
        ));
    }
    match send(carried).await? {
        // Asked for the same content twice, having been given it. Nothing is gained by a third.
        PushedSnapshot::Missing(again) => Err(ApiError::new(
            400,
            format!("RomM did not accept the content it asked for ({}).", again.join(", ")),
        )),
        settled => Ok(settled),
    }
}

/// Bring each of `threads` into step with its save channel, saves only.
///
/// Each thread is one game's save and where it lives here; its [`ChannelKey`] is what RomM files
/// the channel under, which [`crate::romm::models::RomDetail::channel_key`] resolves from the
/// game's files. `store` is where the agreements and the copies of overwritten saves are kept.
///
/// Save states still go through [`super::states`]: moving them into the snapshot bank is its own
/// step, and a half-moved bank would drop slots. Play sessions are not closed here either — this
/// engine opens no RomM sync session — so the caller posts them, as it already does for a sync that
/// recorded none.
pub async fn sync(
    client: &RommClient,
    conn: &Connection,
    store: &Path,
    threads: Vec<(Thread, ChannelKey)>,
) -> Result<Report, String> {
    let mut engine = Engine {
        client,
        conn,
        device: conn.device_id.clone(),
        memory: Memory::load(store.join(MEMORY_FILE)),
        backups: store.join("save-backups"),
        report: Report::default(),
    };
    super::progress::begin(threads.len());
    for (thread, key) in threads {
        super::progress::at(thread.rom_id);
        engine.one(&thread, key).await;
        super::progress::step();
    }
    super::session::prune_backups(&engine.backups);
    Ok(engine.report)
}

/// Where a push is aimed: a channel of this user's and the current it expects, or no channel yet,
/// which RomM answers by making `default` from the key and the label.
///
/// The expectation is always stated. Left out, RomM judges the push against whatever current this
/// device was last *shown* — a listing with a device id moves that — so stating it is what makes a
/// 409 mean "the channel moved since this was read", and nothing else.
#[derive(Debug, Clone, Copy)]
enum Aim<'a> {
    Channel { id: &'a str, expecting: Option<i64> },
    New,
}

impl<'a> Aim<'a> {
    /// At `channel`, expecting the current it was listed with.
    fn at(channel: &'a Channel) -> Self {
        Self::Channel { id: &channel.id, expecting: channel.current.as_ref().map(|c| c.id) }
    }

    fn id(&self) -> Option<&'a str> {
        match self {
            Self::Channel { id, .. } => Some(id),
            Self::New => None,
        }
    }
}

/// Where the channel agreements live, beside the slot engine's own indexes.
pub const MEMORY_FILE: &str = "channel-index.json";

/// One run of the channel engine.
struct Engine<'a> {
    client: &'a RommClient,
    conn: &'a Connection,
    /// RomM's id for this device. Without one a snapshot cannot be recorded as held here, so a
    /// pull says so rather than claiming the channel silently.
    device: Option<String>,
    memory: Memory,
    backups: PathBuf,
    report: Report,
}

impl Engine<'_> {
    /// One game's save.
    async fn one(&mut self, thread: &Thread, key: ChannelKey) {
        let (rom_id, name) = (thread.rom_id, thread.name.clone());
        let local = match thread.local() {
            Ok(local) => local,
            Err(e) => return self.report.fail(Some(rom_id), &name, false, e),
        };
        // Sigil collected the unit but RomM's rule would refuse its names as neutral: the two
        // specifications disagree, so the save goes up native and the disagreement is said once.
        if let Some(packed) = &local
            && let Some(why) = &packed.disagreement
        {
            self.report.notes.push(format!("{name}: sent in the emulator's own form ({why})"));
        }
        let channels = match self.client.fetch_channels(self.conn, key).await {
            Ok(channels) => channels,
            Err(e) => return self.report.fail(Some(rom_id), &name, false, describe(&e)),
        };
        let remembered = self
            .memory
            .get(&thread.key())
            .and_then(|a| a.channel_for(rom_id, thread.stamp.as_ref(), self.device.as_deref()))
            .map(str::to_string);
        let Some(mut channel) = pick(&channels, remembered.as_deref()).cloned() else {
            // No channel of this user's to sync. A push makes `default`; with nothing to push
            // there is nothing to say — a game nobody has saved is not news.
            if let Some(packed) = &local {
                self.push(thread, key, Aim::New, packed, false).await;
            }
            return;
        };

        // An empty channel whose game RomM already holds a save for starts from that save, before
        // anything of this device's is pushed over it.
        if channel.current.is_none()
            && let Some(seeded) = self.seed(&channel, rom_id, &name).await
        {
            channel.current = Some(seeded);
        }

        let agreed = self
            .memory
            .get(&thread.key())
            .filter(|a| a.is_about(rom_id, thread.stamp.as_ref(), self.device.as_deref(), &channel.id))
            .cloned();
        let current = channel.current.clone();
        let parent = current.as_ref().map(Content::of);
        let mine = local.as_ref().and_then(|packed| self.intent(thread, key, &channel, packed, parent.as_ref()));

        let standing = Standing {
            mine: mine.as_ref().map(|(_, content)| content),
            hash: local.as_ref().map(|packed| packed.hash.as_str()),
            agreed: agreed.as_ref(),
            current: current.as_ref(),
        };
        match standing.plan() {
            Plan::Nothing => {}
            Plan::InSync => {
                if let (Some(packed), Some(current)) = (&local, &current) {
                    self.remember(thread, key, &channel.id, current, &packed.hash);
                }
                self.report.agreed(Some(rom_id), &name, false);
            }
            Plan::Push => {
                let packed = local.as_ref().expect("a push has something to push");
                self.push(thread, key, Aim::at(&channel), packed, false).await;
            }
            Plan::Pull => self.pull(thread, key, &channel.id, current.as_ref(), None).await,
            Plan::Conflict => self.settle(thread, key, &channel, current.as_ref(), local.as_ref()).await,
        }
    }

    /// The manifest a push from here would send, and the snapshot it would make — None when the
    /// save has no shape to declare, which is a unit sigil has not read.
    fn intent(
        &self,
        thread: &Thread,
        key: ChannelKey,
        channel: &Channel,
        packed: &super::units::Packed,
        parent: Option<&Content>,
    ) -> Option<(Manifest, Content)> {
        // Only a save the server is to copy has no answer here, and a push from this device never
        // names one.
        let manifest = self.manifest(thread, key, Aim::at(channel), packed);
        resolve(&manifest, parent).map(|content| (manifest, content))
    }

    /// The manifest for pushing what is here, aimed as `aim` says — see [`Aim`].
    fn manifest(&self, thread: &Thread, key: ChannelKey, aim: Aim<'_>, packed: &super::units::Packed) -> Manifest {
        let shape = thread.shape(&packed.bytes);
        let mut manifest = Manifest {
            save: Some(Some(SaveEntry::by_hash(packed.hash.clone(), shape, packed.format))),
            emulator: Some(thread.emulator.clone()),
            ..Manifest::default()
        };
        match key {
            ChannelKey::RomFile(id) => manifest.rom_file_id = Some(id),
            ChannelKey::PhysicalGame(id) => manifest.rom_id = Some(id),
        }
        match aim {
            Aim::Channel { id, expecting } => {
                manifest.channel_id = Some(id.to_string());
                manifest.expected_current_id = Some(expecting);
            }
            Aim::New => {
                manifest.label = Some(DEFAULT_LABEL.to_string());
                manifest.expected_current_id = Some(None);
            }
        }
        manifest
    }

    /// Give an empty channel its first snapshot from a save RomM already holds for it, answering
    /// that snapshot.
    ///
    /// RomM's 5.5 migration filed every legacy save under a channel but put none of them in a
    /// snapshot, so on a server that has just upgraded *every* channel starts empty with its
    /// game's save sitting beside it. A push that ignored that save would make this device's copy
    /// the channel's first snapshot, and the progress RomM was holding would be invisible to every
    /// decision after — not lost, but never seen. Seeding puts it in the channel first, so the
    /// ordinary rules weigh this device's copy against it.
    ///
    /// The save is adopted by `copy_of`, so no bytes travel and RomM keeps one row rather than a
    /// copy of it. None when RomM holds no such save, which is every channel after the first time.
    async fn seed(&mut self, channel: &Channel, rom_id: i64, name: &str) -> Option<Snapshot> {
        let saves = match self.client.fetch_saves(self.conn, Some(rom_id)).await {
            Ok(saves) => saves,
            // Not a failure of the sync: without the seed the push below still goes, and the
            // untouched save stays on RomM.
            Err(e) => {
                self.report.notes.push(format!("{name}: could not look for a save to start its channel from ({})", describe(&e)));
                return None;
            }
        };
        let newest = saves
            .iter()
            .filter(|s| s.channel_id.as_deref() == Some(channel.id.as_str()))
            .max_by_key(|s| (s.updated_at.as_deref().and_then(names::parse_timestamp), s.id))?;
        let manifest = Manifest {
            channel_id: Some(channel.id.clone()),
            expected_current_id: Some(None),
            save: Some(Some(SaveEntry::copied_from(newest.id))),
            emulator: newest.emulator.clone(),
            ..Manifest::default()
        };
        match self.client.push_snapshot(self.conn, &manifest, Vec::new()).await {
            Ok(PushedSnapshot::Created(snapshot) | PushedSnapshot::Unchanged(snapshot)) => {
                self.report.notes.push(format!("{name}: its channel starts from the save RomM already had"));
                Some(*snapshot)
            }
            // Something else filled the channel first, which is the state this was reaching for.
            Ok(PushedSnapshot::Branched(conflict)) => conflict.current,
            Ok(_) => None,
            Err(e) => {
                self.report.notes.push(format!("{name}: could not start its channel from the save RomM had ({})", describe(&e)));
                None
            }
        }
    }

    /// Send what is here.
    /// `settling` says this push is one side of a conflict being kept, which is reported as the
    /// settlement it is rather than as an ordinary push.
    async fn push(&mut self, thread: &Thread, key: ChannelKey, aim: Aim<'_>, packed: &super::units::Packed, settling: bool) {
        let (rom_id, name) = (thread.rom_id, thread.name.clone());
        let shape = thread.shape(&packed.bytes);
        let manifest = self.manifest(thread, key, aim, packed);
        // RomM checks the shape against the bytes and refuses a push where they disagree. Checking
        // here costs nothing and saves sending the save to be told so.
        let zipped = super::hash::zip_entries(&packed.bytes).is_some();
        if zipped != (shape != SaveShape::Single) {
            let said = if zipped { "a zip" } else { "one file" };
            return self.report.fail(
                Some(rom_id),
                &name,
                false,
                format!("it is packed as {said}, which is not what a {} save is", shape.as_str()),
            );
        }

        let (client, conn) = (self.client, self.conn);
        let parts = [Part::save(name.clone(), packed.bytes.clone())];
        match offer(&parts, |carried| client.push_snapshot(conn, &manifest, carried)).await {
            Ok(PushedSnapshot::Created(snapshot)) => {
                self.keep(thread, key, &snapshot, &packed.hash);
                if settling {
                    let said = format!("{name}: kept this device's copy; RomM keeps the other");
                    self.report.settled(Some(rom_id), &name, false, true, None, said);
                } else {
                    self.report.up(Some(rom_id), &name, false);
                }
            }
            Ok(PushedSnapshot::Unchanged(snapshot)) => {
                self.keep(thread, key, &snapshot, &packed.hash);
                self.report.agreed(Some(rom_id), &name, false);
            }
            // The channel moved on between the listing this push was built from and the push.
            Ok(PushedSnapshot::Branched(conflict)) => self.branched(thread, key, aim, &conflict, packed, settling).await,
            Ok(PushedSnapshot::HardcoreDowngrade) => self.report.fail(
                Some(rom_id),
                &name,
                false,
                "the channel holds a hardcore run, and replacing one of those is not a sync's call",
            ),
            // `offer` turns a second request for content into an error, so this cannot be reached
            // by a well-behaved server; it is reported rather than retried.
            Ok(PushedSnapshot::Missing(wanted)) => {
                self.report.fail(Some(rom_id), &name, false, format!("RomM kept asking for {}", wanted.join(", ")))
            }
            Err(e) => self.report.fail(Some(rom_id), &name, false, describe(&e)),
        }
    }

    /// RomM kept the push as a branch: the channel moved on between the listing this push was
    /// built from and the push itself.
    ///
    /// Nothing is lost, and that is what makes this answerable at all. The bytes are already on
    /// RomM — the branch *is* this device's copy, stored as a snapshot of the channel's — and the
    /// current that beat it is a snapshot too. So the only question is which of the two the channel
    /// should point at, and neither answer destroys the other. That is why a branch is the same
    /// question as any other conflict, and goes to the same prompt.
    ///
    /// Keeping this device's copy therefore moves a pointer rather than sending anything, and
    /// keeping RomM's takes its current down after this device's goes to `save-backups/` — the same
    /// path a conflict found *before* a push takes.
    async fn branched(
        &mut self,
        thread: &Thread,
        key: ChannelKey,
        aim: Aim<'_>,
        conflict: &SnapshotConflict,
        packed: &super::units::Packed,
        settling: bool,
    ) {
        let (rom_id, name) = (thread.rom_id, thread.name.clone());
        let moved = match conflict.reason() {
            // Deckhand states `expected_current_id` on every push, and RomM then builds the push on
            // that same snapshot, so its own pushes cannot provoke this reason — the parent and the
            // expectation are never different snapshots. It is read all the same, so a server that
            // does report it is not described as the other thing.
            ConflictReason::MovedFromOlder => "this device was working from a snapshot behind the channel's current",
            _ => "the channel moved on while this was being sent",
        };
        // RomM answers a stale push with the current it missed. Without one there is nothing to put
        // to the player and nothing to take, so it stops — the copy is safe in the channel either
        // way, and the next sync reads the channel afresh.
        let Some(current) = conflict.current.as_ref() else {
            return self.report.fail(
                Some(rom_id),
                &name,
                false,
                format!("{moved}, and RomM did not say what to, so this device's copy is kept beside the channel"),
            );
        };
        let Some(channel_id) = aim
            .id()
            .map(str::to_string)
            .or_else(|| current.channel_id.clone())
            .or_else(|| conflict.branch.as_ref().and_then(|branch| branch.channel_id.clone()))
        else {
            return self.report.fail(Some(rom_id), &name, false, format!("{moved}, and RomM did not say which channel it is"));
        };

        // A settling push is one the player has already answered, choosing this device's copy over
        // RomM's. The channel has since moved to a third copy, which they were not shown — but no
        // copy is destroyed by either answer, so the standing choice is honoured rather than put to
        // them twice for the same save.
        let keep_mine = if settling {
            true
        } else {
            let theirs = current.created_at.as_deref().and_then(names::parse_timestamp);
            super::choose(&name, packed.modified, theirs, packed.bytes.len() as u64).await == Choice::Local
        };

        if keep_mine {
            self.repost(thread, key, &channel_id, current, packed, moved).await;
        } else {
            let Some(kept) = self.back_up(thread, &name) else { return };
            self.pull(thread, key, &channel_id, Some(current), Some(kept)).await;
        }
    }

    /// Point the channel at this device's copy, which RomM is already holding as a branch.
    ///
    /// The manifest goes again, naming the current RomM answered the 409 with, so the push is no
    /// longer stale and becomes the channel's current. No bytes travel: the branch stored the
    /// content, and a manifest names it by a hash the server now has. [`offer`] is still what
    /// sends it, so a server that does ask for a part gets it rather than an error.
    async fn repost(
        &mut self,
        thread: &Thread,
        key: ChannelKey,
        channel_id: &str,
        current: &Snapshot,
        packed: &super::units::Packed,
        moved: &str,
    ) {
        let (rom_id, name) = (thread.rom_id, thread.name.clone());
        let aim = Aim::Channel { id: channel_id, expecting: Some(current.id) };
        let manifest = self.manifest(thread, key, aim, packed);
        let (client, conn) = (self.client, self.conn);
        let parts = [Part::save(name.clone(), packed.bytes.clone())];
        match offer(&parts, |carried| client.push_snapshot(conn, &manifest, carried)).await {
            Ok(PushedSnapshot::Created(snapshot)) => {
                self.keep(thread, key, &snapshot, &packed.hash);
                let said = format!("{name}: kept this device's copy; RomM keeps the other in the channel's history");
                self.report.settled(Some(rom_id), &name, false, true, None, said);
            }
            // The copy that beat it holds the same progress after all, so there was no conflict to
            // settle — only two devices that had got to the same place.
            Ok(PushedSnapshot::Unchanged(snapshot)) => {
                self.keep(thread, key, &snapshot, &packed.hash);
                self.report.agreed(Some(rom_id), &name, false);
            }
            // Moved again between the 409 and this. Another lap would race the same way, so it
            // stops with the copy safe as a branch and the next sync reading the channel afresh.
            Ok(PushedSnapshot::Branched(_)) => self.report.fail(
                Some(rom_id),
                &name,
                false,
                format!("{moved}, and again while this device's copy was being kept, so it stays beside the channel"),
            ),
            Ok(PushedSnapshot::HardcoreDowngrade) => self.report.fail(
                Some(rom_id),
                &name,
                false,
                "the channel has moved to a hardcore run, and replacing one of those is not a sync's call",
            ),
            Ok(PushedSnapshot::Missing(wanted)) => {
                self.report.fail(Some(rom_id), &name, false, format!("RomM kept asking for {}", wanted.join(", ")))
            }
            Err(e) => self.report.fail(Some(rom_id), &name, false, describe(&e)),
        }
    }

    /// Take the channel's current snapshot. `aside` is where this device's copy went, when it held
    /// progress of its own.
    ///
    /// Nothing is set aside for a plain pull, and nothing needs to be: [`Plan::Pull`] is only
    /// reached with a local save when this device's copy is the very content both sides last
    /// agreed on, which the channel holds a snapshot of. A copy that had moved on would have been
    /// a [`Plan::Conflict`] instead, and that goes through [`Engine::settle`], which keeps it
    /// first. On a device with no save at all there is nothing to keep.
    async fn pull(&mut self, thread: &Thread, key: ChannelKey, channel_id: &str, current: Option<&Snapshot>, aside: Option<PathBuf>) {
        let (rom_id, name) = (thread.rom_id, thread.name.clone());
        let Some(current) = current else { return };
        let Some(save) = current.save.as_ref() else {
            return self.report.left(Some(rom_id), &name, false, "the channel's newest snapshot holds no save".into());
        };
        let bytes = match self.client.download_snapshot_save(self.conn, save).await {
            Ok(bytes) => bytes,
            Err(e) => return self.report.fail(Some(rom_id), &name, false, describe(&e)),
        };
        // What arrived is checked against what RomM said it is before it goes over anything.
        if let Some(expected) = save.content_hash.as_deref()
            && super::hash::of_upload(&bytes) != expected
        {
            return self.report.fail(Some(rom_id), &name, false, "what arrived from RomM is not what it described");
        }
        let made = current.created_at.as_deref().and_then(names::parse_timestamp);
        let server_name = save.file_name.as_deref().unwrap_or(&name);
        match thread.put(&bytes, made, server_name) {
            Ok((here, written)) => {
                self.report.written.extend(written);
                self.remember(thread, key, channel_id, current, &here);
                self.hold(current.id, &name).await;
                match aside {
                    Some(kept) => {
                        let said = format!("{name}: kept RomM's copy; this device's is at {}", kept.display());
                        self.report.settled(Some(rom_id), &name, false, false, Some(kept), said);
                    }
                    None => self.report.down(Some(rom_id), &name, false),
                }
            }
            Err(e) => self.report.fail(Some(rom_id), &name, false, e),
        }
    }

    /// Both sides moved since they last agreed. Whoever is asked decides; nothing is lost either
    /// way — RomM keeps its copy in the channel's history, and this device's goes to `save-backups/`
    /// before RomM's is written over it.
    async fn settle(
        &mut self,
        thread: &Thread,
        key: ChannelKey,
        channel: &Channel,
        current: Option<&Snapshot>,
        local: Option<&super::units::Packed>,
    ) {
        let name = thread.name.clone();
        let Some(packed) = local else { return };
        let remote_time = current.and_then(|c| c.created_at.as_deref()).and_then(names::parse_timestamp);
        if super::choose(&name, packed.modified, remote_time, packed.bytes.len() as u64).await == Choice::Remote {
            // The local copy holds progress the channel has never seen, so it is set aside first.
            let Some(kept) = self.back_up(thread, &name) else { return };
            self.pull(thread, key, &channel.id, current, Some(kept)).await;
        } else {
            self.push(thread, key, Aim::at(channel), packed, true).await;
        }
    }

    /// Tell RomM this device plays from `snapshot`, which is what applying a download means.
    async fn hold(&mut self, snapshot_id: i64, name: &str) {
        let Some(device) = self.device.clone() else {
            self.report.notes.push(format!("{name}: this install is not registered with RomM, so RomM does not record it as holding this save"));
            return;
        };
        if let Err(e) = self.client.fetch_snapshot(self.conn, snapshot_id, Some(&device)).await {
            // The sync stands; only RomM's record of who holds what is behind, which the next one
            // brings up to date.
            self.report.notes.push(format!("{name}: synced, but RomM was not told this device holds it ({})", describe(&e)));
        }
    }

    /// Copy what is here into the backups folder before anything is written over it.
    fn back_up(&mut self, thread: &Thread, name: &str) -> Option<PathBuf> {
        let bytes = match thread.snapshot() {
            Ok(bytes) => bytes,
            Err(e) => {
                self.report.fail(Some(thread.rom_id), name, false, format!("could not read this device's copy to keep it ({e})"));
                return None;
            }
        };
        match super::session::back_up(&self.backups, name, &bytes) {
            Ok(kept) => Some(kept),
            // Without the copy the overwrite would lose the only one, so it does not happen.
            Err(e) => {
                self.report.fail(Some(thread.rom_id), name, false, format!("could not keep a copy of this device's save ({e})"));
                None
            }
        }
    }

    /// Record the agreement a push reached, taking the channel from the snapshot RomM answered with
    /// — which is the one it made where this device asked for none.
    fn keep(&mut self, thread: &Thread, key: ChannelKey, snapshot: &Snapshot, hash: &str) {
        let agreed = Agreed {
            rom_id: thread.rom_id,
            channel_id: snapshot.channel_id.clone().unwrap_or_default(),
            snapshot_id: snapshot.id,
            digest: snapshot.digest.clone(),
            hash: hash.to_string(),
            key: Some(key),
            stamp: thread.stamp.clone(),
            device: self.device.clone(),
        };
        self.write(thread, agreed);
    }

    /// Record the agreement a pull or an unchanged sweep reached.
    fn remember(&mut self, thread: &Thread, key: ChannelKey, channel_id: &str, snapshot: &Snapshot, hash: &str) {
        let agreed = Agreed {
            rom_id: thread.rom_id,
            channel_id: channel_id.to_string(),
            snapshot_id: snapshot.id,
            digest: snapshot.digest.clone(),
            hash: hash.to_string(),
            key: Some(key),
            stamp: thread.stamp.clone(),
            device: self.device.clone(),
        };
        self.write(thread, agreed);
    }

    fn write(&mut self, thread: &Thread, agreed: Agreed) {
        if let Err(e) = self.memory.set(&thread.key(), agreed) {
            self.report.notes.push(format!("{}: synced, but could not record it ({e})", thread.name));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::romm::models::{SaveEntry, SnapshotSave, SnapshotState};

    fn saved(hash: &str, shape: SaveShape, format: SaveFormat) -> Saved {
        Saved { hash: hash.to_string(), shape: Some(shape), format: Some(format) }
    }

    fn bank(entries: &[(&str, &[(&str, &str)])]) -> BTreeMap<String, BTreeMap<String, String>> {
        entries
            .iter()
            .map(|(core, slots)| {
                (core.to_string(), slots.iter().map(|(s, h)| (s.to_string(), h.to_string())).collect())
            })
            .collect()
    }

    const HASH: &str = "0123456789abcdef0123456789abcdef";

    /// The digests RomM's own `snapshot_digest` gives for these contents. Each line below the
    /// digest is the canonical JSON it hashes, so a mismatch says which rule drifted.
    #[test]
    fn a_contents_digest_is_the_one_romm_computes_for_it() {
        let empty = Content::default();
        assert_eq!(empty.canonical(), r#"{"save":null,"states":{}}"#);
        assert_eq!(empty.digest(), "sha256:688a6d1b0e001e6d5c283143760b3239bd8409cda87fd5851ca2a3917fad3445");

        let save_only = Content { save: Some(saved(HASH, SaveShape::Single, SaveFormat::Native)), ..Default::default() };
        assert_eq!(
            save_only.canonical(),
            r#"{"save":{"format":"native","hash":"0123456789abcdef0123456789abcdef","shape":"SINGLE"},"states":{}}"#
        );
        assert_eq!(save_only.digest(), "sha256:e498ea335a33431d966a4d757c23de1b514f76de670c69f376bdc9690d3f4994");

        let both = Content {
            save: Some(saved(HASH, SaveShape::Multi, SaveFormat::Neutral)),
            bank: bank(&[
                ("snes9x", &[("auto", &"a".repeat(32)), ("state2", &"b".repeat(32))]),
                ("bsnes", &[("auto", &"c".repeat(32))]),
            ]),
        };
        assert_eq!(both.digest(), "sha256:4c919a57d9ec9ea4d378596e48ae4028d9e9af821d518497e11a98dd3b8ee20f");

        // A core with no slots is not in the digest at all, so it reads as the core being gone
        // rather than as a core that is there and empty.
        let states_only = Content { save: None, bank: bank(&[("snes9x", &[("auto", &"d".repeat(32))]), ("gone", &[])]) };
        assert_eq!(states_only.canonical(), r#"{"save":null,"states":{"snes9x":{"auto":"dddddddddddddddddddddddddddddddd"}}}"#);
        assert_eq!(states_only.digest(), "sha256:4a809db08f75af3ba9341314947a9a152ab7432c6a4d1b55c47524d691170241");

        let bare = Content { save: Some(Saved { hash: HASH.to_string(), shape: None, format: None }), ..Default::default() };
        assert_eq!(bare.digest(), "sha256:4c5c31e54106bcb485a488be13a492e7aee9ac3f1a8ea7b4cff36870e744bb33");
    }

    #[test]
    fn a_name_outside_printable_ascii_is_escaped_the_way_python_escapes_it() {
        // `json.dumps(..., ensure_ascii=True)`: printable ASCII as itself, the short escapes where
        // Python has them, everything else `\uXXXX` — and an astral character as a surrogate pair.
        assert_eq!(quoted(Some("plain")), r#""plain""#);
        assert_eq!(quoted(Some("a\"b\\c")), r#""a\"b\\c""#);
        assert_eq!(quoted(Some("\u{8}\u{c}\n\r\t")), r#""\b\f\n\r\t""#);
        assert_eq!(quoted(Some("\u{0}\u{1f}\u{7f}")), r#""\u0000\u001f\u007f""#);
        assert_eq!(quoted(Some("\u{e5}")), "\"\\u00e5\"");
        assert_eq!(quoted(Some("\u{1f600}")), "\"\\ud83d\\ude00\"");
        assert_eq!(quoted(None), "null");
    }

    fn snapshot(json: &str) -> Snapshot {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn a_snapshots_content_is_read_from_what_romm_hashed_and_unhashed_entries_are_left_out() {
        let full = Snapshot {
            save: Some(SnapshotSave {
                content_hash: Some(HASH.to_string()),
                shape: Some("MULTI".to_string()),
                format: Some("neutral".to_string()),
                ..Default::default()
            }),
            states: [(
                "snes9x".to_string(),
                [
                    ("auto".to_string(), SnapshotState { content_hash: Some("a".repeat(32)), ..Default::default() }),
                    // Never hashed by RomM, so it takes no part in the digest.
                    ("state2".to_string(), SnapshotState::default()),
                ]
                .into_iter()
                .collect(),
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let content = Content::of(&full);
        assert_eq!(content.save, Some(saved(HASH, SaveShape::Multi, SaveFormat::Neutral)));
        assert_eq!(content.bank, bank(&[("snes9x", &[("auto", &"a".repeat(32))])]));

        let unhashed = Snapshot { save: Some(SnapshotSave::default()), ..Default::default() };
        assert_eq!(Content::of(&unhashed), Content::default(), "a save RomM never hashed is no save for a digest");
    }

    #[test]
    fn a_content_matches_a_snapshot_only_when_romms_own_digest_agrees() {
        let content = Content { save: Some(saved(HASH, SaveShape::Single, SaveFormat::Native)), ..Default::default() };
        let digest = content.digest();
        assert!(content.matches(&snapshot(&format!(r#"{{"id": 1, "digest": "{digest}"}}"#))));
        assert!(!content.matches(&snapshot(r#"{"id": 1, "digest": "sha256:something-else"}"#)));
        assert!(
            !content.matches(&snapshot(r#"{"id": 1}"#)),
            "a snapshot that states no digest is not a match, since nothing was compared"
        );
    }

    #[test]
    fn a_manifest_that_says_nothing_about_the_save_keeps_the_parents() {
        let parent = Content {
            save: Some(saved(HASH, SaveShape::Single, SaveFormat::Native)),
            bank: bank(&[("snes9x", &[("auto", &"a".repeat(32))])]),
        };
        let carried = resolve(&Manifest::default(), Some(&parent)).unwrap();
        assert_eq!(carried, parent, "an empty manifest is the parent again");

        let cleared = resolve(&Manifest { save: Some(None), ..Default::default() }, Some(&parent)).unwrap();
        assert_eq!(cleared.save, None, "an explicit null clears the save");
        assert_eq!(cleared.bank, parent.bank, "and leaves the bank alone");

        let replaced = Manifest {
            save: Some(Some(SaveEntry::by_hash("f".repeat(32), SaveShape::Multi, SaveFormat::Neutral))),
            ..Default::default()
        };
        assert_eq!(resolve(&replaced, Some(&parent)).unwrap().save, Some(saved(&"f".repeat(32), SaveShape::Multi, SaveFormat::Neutral)));
    }

    #[test]
    fn a_listed_core_replaces_all_of_its_slots_and_an_empty_one_removes_the_core() {
        let parent = Content {
            save: None,
            bank: bank(&[
                ("snes9x", &[("auto", &"a".repeat(32)), ("state2", &"b".repeat(32))]),
                ("bsnes", &[("auto", &"c".repeat(32))]),
                ("mesen", &[("auto", &"d".repeat(32))]),
            ]),
        };
        let manifest = Manifest {
            states: bank(&[("snes9x", &[("auto", &"e".repeat(32))]), ("mesen", &[])]),
            ..Default::default()
        };
        let resolved = resolve(&manifest, Some(&parent)).unwrap();
        assert_eq!(
            resolved.bank,
            bank(&[("snes9x", &[("auto", &"e".repeat(32))]), ("bsnes", &[("auto", &"c".repeat(32))])]),
            "the listed core loses the slot it did not name, the empty core goes, the unmentioned core stays"
        );
    }

    #[test]
    fn a_hardcore_push_holds_no_states_whatever_its_parent_had() {
        let parent = Content { save: None, bank: bank(&[("snes9x", &[("auto", &"a".repeat(32))])]) };
        let manifest = Manifest {
            is_hardcore: true,
            states: bank(&[("bsnes", &[("auto", &"b".repeat(32))])]),
            ..Default::default()
        };
        assert!(resolve(&manifest, Some(&parent)).unwrap().bank.is_empty());
    }

    #[test]
    fn a_save_the_server_is_to_copy_has_no_digest_here() {
        let manifest = Manifest { save: Some(Some(SaveEntry::copied_from(7))), ..Default::default() };
        assert!(resolve(&manifest, None).is_none(), "only the server knows what it will copy");
        // Everything else about that push is still decidable, so the None is about the save alone.
        assert!(resolve(&Manifest::default(), None).is_some());
    }

    fn channel(id: &str, label: &str, updated: &str) -> Channel {
        Channel {
            id: id.to_string(),
            label: label.to_string(),
            is_own: true,
            updated_at: Some(updated.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn the_channel_agreed_with_last_is_the_one_picked_again() {
        let channels = [channel("c-1", "default", "2026-01-01"), channel("c-2", "battery", "2026-06-01")];
        assert_eq!(pick(&channels, Some("c-2")).map(|c| c.id.as_str()), Some("c-2"));
        assert_eq!(
            pick(&channels, Some("c-gone")).map(|c| c.id.as_str()),
            Some("c-1"),
            "a remembered channel that is no longer there falls through rather than stopping the pick"
        );
    }

    #[test]
    fn default_is_preferred_over_a_newer_channel_of_another_label() {
        // The migration made one channel per slot, so a game the web player also wrote has a
        // second channel holding the same bytes. Deckhand's save belongs in `default`, whichever
        // of them RomM touched most recently.
        let channels = [channel("c-battery", "battery", "2026-09-01"), channel("c-default", "DEFAULT", "2026-01-01")];
        assert_eq!(pick(&channels, None).map(|c| c.id.as_str()), Some("c-default"), "the label matches whatever its case");
    }

    #[test]
    fn with_no_default_the_newest_channel_is_picked_and_with_nothing_to_pick_there_is_none() {
        let channels = [channel("c-old", "run one", "2026-01-01"), channel("c-new", "run two", "2026-09-01")];
        assert_eq!(pick(&channels, None).map(|c| c.id.as_str()), Some("c-new"));
        assert_eq!(pick(&[], None).map(|c| c.id.as_str()), None, "nothing to pick is the cue to make `default`");
    }

    #[test]
    fn a_channel_that_is_not_ours_or_is_hardcore_is_never_picked() {
        let someone_elses = Channel { is_own: false, ..channel("c-theirs", "default", "2026-09-01") };
        let hardcore = Channel { is_hardcore: true, ..channel("c-hardcore", "default", "2026-09-01") };
        assert!(pick(std::slice::from_ref(&someone_elses), None).is_none(), "someone else's channel is read-only here");
        assert!(pick(std::slice::from_ref(&hardcore), None).is_none(), "pushing an ordinary save into a hardcore run is refused");
        assert!(
            pick(&[someone_elses, hardcore], Some("c-hardcore")).is_none(),
            "nor is one picked by having been agreed with before"
        );
    }

    fn agreed(hash: &str, snapshot_id: i64) -> Agreed {
        Agreed { rom_id: 1, channel_id: "c-1".into(), snapshot_id, hash: hash.into(), ..Default::default() }
    }

    fn content(hash: &str) -> Content {
        Content { save: Some(saved(hash, SaveShape::Single, SaveFormat::Native)), ..Default::default() }
    }

    /// A snapshot holding exactly `content`, which is what RomM would have stored for it.
    fn holding(id: i64, content: &Content) -> Snapshot {
        Snapshot { id, digest: content.digest(), ..Default::default() }
    }

    #[test]
    fn an_empty_channel_takes_a_push_and_an_empty_device_takes_a_pull() {
        let mine = content(&"1".repeat(32));
        let theirs = holding(5, &content(&"2".repeat(32)));
        assert_eq!(
            Standing { mine: Some(&mine), hash: Some(&"1".repeat(32)), agreed: None, current: None }.plan(),
            Plan::Push
        );
        assert_eq!(Standing { mine: None, hash: None, agreed: None, current: Some(&theirs) }.plan(), Plan::Pull);
        assert_eq!(Standing { mine: None, hash: None, agreed: None, current: None }.plan(), Plan::Nothing);
    }

    #[test]
    fn a_save_another_device_already_pushed_is_in_sync_without_a_byte_moving() {
        // Never synced here, so the slot engine would call this a conflict and download RomM's
        // copy to find the two equal. The digest says so outright.
        let mine = content(&"1".repeat(32));
        let current = holding(5, &mine);
        assert_eq!(
            Standing { mine: Some(&mine), hash: Some(&"1".repeat(32)), agreed: None, current: Some(&current) }.plan(),
            Plan::InSync
        );
    }

    #[test]
    fn which_side_moved_since_the_agreement_decides_the_rest() {
        let (old, new) = ("1".repeat(32), "2".repeat(32));
        let mine_new = content(&new);
        let mine_old = content(&old);
        let theirs = holding(9, &content(&"3".repeat(32)));

        let only_here = Standing { mine: Some(&mine_new), hash: Some(&new), agreed: Some(&agreed(&old, 9)), current: Some(&theirs) };
        assert_eq!(only_here.plan(), Plan::Push, "this device changed, RomM is where it was");

        let only_there = Standing { mine: Some(&mine_old), hash: Some(&old), agreed: Some(&agreed(&old, 5)), current: Some(&theirs) };
        assert_eq!(only_there.plan(), Plan::Pull, "RomM moved to a snapshot this device has not seen");

        let both = Standing { mine: Some(&mine_new), hash: Some(&new), agreed: Some(&agreed(&old, 5)), current: Some(&theirs) };
        assert_eq!(both.plan(), Plan::Conflict);
    }

    #[test]
    fn a_disagreement_that_is_not_progress_is_left_alone() {
        // The hash on both sides is the one last agreed and the channel is on the snapshot last
        // agreed, yet the digests differ — the snapshot describes the same bytes with another
        // shape or format. Nothing moved, so nothing is sent.
        let hash = "1".repeat(32);
        let mine = Content { save: Some(saved(&hash, SaveShape::Multi, SaveFormat::Neutral)), ..Default::default() };
        let current = holding(5, &content(&hash));
        assert_ne!(mine.digest(), current.digest);
        let standing = Standing { mine: Some(&mine), hash: Some(&hash), agreed: Some(&agreed(&hash, 5)), current: Some(&current) };
        assert_eq!(standing.plan(), Plan::InSync);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("deckhand-channels-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn an_agreement_survives_a_reload_and_two_folders_keep_their_own() {
        let dir = scratch("memory");
        let file = dir.join("channel-index.json");
        let (here, there) = (dir.join("a").join("game.srm"), dir.join("b").join("game.srm"));

        let mut memory = Memory::load(file.clone());
        memory.set(&here, agreed(&"1".repeat(32), 5)).expect("written");
        memory.set(&there, agreed(&"2".repeat(32), 6)).expect("written");

        let reloaded = Memory::load(file);
        assert_eq!(reloaded.get(&here).map(|a| a.snapshot_id), Some(5));
        assert_eq!(reloaded.get(&there).map(|a| a.snapshot_id), Some(6), "one save's agreement is not the other's");
        assert!(reloaded.get(&dir.join("c").join("game.srm")).is_none(), "and a save with no agreement has none");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_memory_is_kept_aside_rather_than_written_over() {
        let dir = scratch("unreadable");
        fs::create_dir_all(&dir).expect("made");
        let file = dir.join("channel-index.json");
        fs::write(&file, b"{ not json").expect("written");

        let mut memory = Memory::load(file.clone());
        assert!(memory.get(Path::new("x")).is_none(), "unreadable reads as empty");
        memory.set(&dir.join("game.srm"), agreed(&"1".repeat(32), 5)).expect("written");
        assert_eq!(
            fs::read(file.with_extension("json.unreadable")).expect("kept").as_slice(),
            b"{ not json",
            "what it held was every save's last agreement, so it stays on disk"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_agreement_counts_only_for_the_channel_rom_row_and_server_it_was_made_with() {
        let mut made = agreed(&"1".repeat(32), 5);
        made.device = Some("this-deck".into());
        assert!(made.is_about(1, None, Some("this-deck"), "c-1"));
        assert!(!made.is_about(1, None, Some("this-deck"), "c-2"), "another channel of the same game is not this one");
        assert!(!made.is_about(2, None, Some("this-deck"), "c-1"), "another rom is not this one");
        assert!(
            !made.is_about(1, None, Some("another-deck"), "c-1"),
            "a snapshot id is one server's, so an agreement with another server says nothing here"
        );
        assert!(made.is_about(1, None, None, "c-1"), "a run that cannot say which server it is does not lose the agreement");
        assert_eq!(made.channel_for(1, None, Some("this-deck")), Some("c-1"));
        assert_eq!(made.channel_for(2, None, Some("this-deck")), None);
    }

    /// A stand-in for `POST /api/snapshots`: it holds the content it has been given, answers
    /// `Missing` for whatever a push names that it does not hold, and records every call.
    struct Server {
        holds: std::cell::RefCell<Vec<String>>,
        wants: Vec<String>,
        calls: std::cell::RefCell<Vec<Vec<String>>>,
    }

    impl Server {
        fn wanting(wants: &[&str]) -> Self {
            Self {
                holds: std::cell::RefCell::new(Vec::new()),
                wants: wants.iter().map(|w| w.to_string()).collect(),
                calls: std::cell::RefCell::new(Vec::new()),
            }
        }

        async fn push(&self, carried: Vec<Part>) -> Result<PushedSnapshot, ApiError> {
            let keys: Vec<String> = carried.iter().map(Part::key).collect();
            self.calls.borrow_mut().push(keys.clone());
            self.holds.borrow_mut().extend(keys);
            let short: Vec<String> =
                self.wants.iter().filter(|w| !self.holds.borrow().contains(w)).cloned().collect();
            if short.is_empty() {
                Ok(PushedSnapshot::Created(Box::new(Snapshot { id: 1, ..Default::default() })))
            } else {
                Ok(PushedSnapshot::Missing(short))
            }
        }
    }

    #[tokio::test]
    async fn content_the_server_already_holds_costs_one_request_and_moves_nothing() {
        let server = Server::wanting(&[]);
        let parts = [Part::save("game.srm", vec![1, 2, 3])];
        let pushed = offer(&parts, |carried| server.push(carried)).await.expect("pushed");
        assert!(matches!(pushed, PushedSnapshot::Created(_)));
        assert_eq!(*server.calls.borrow(), [Vec::<String>::new()], "the manifest went up alone and settled it");
    }

    #[tokio::test]
    async fn only_the_parts_the_server_asks_for_are_sent() {
        let server = Server::wanting(&["state:snes9x:auto"]);
        let parts = [
            Part::save("game.srm", vec![1]),
            Part::state("snes9x", "auto", "game.state", vec![2]),
            Part::state("snes9x", "state2", "game.state2", vec![3]),
        ];
        offer(&parts, |carried| server.push(carried)).await.expect("pushed");
        assert_eq!(
            *server.calls.borrow(),
            [vec![], vec!["state:snes9x:auto".to_string()]],
            "the save and the other slot were already there, so neither travelled"
        );
    }

    #[tokio::test]
    async fn a_request_for_content_this_device_does_not_hold_stops_rather_than_loops() {
        let server = Server::wanting(&["state:snes9x:auto"]);
        let parts = [Part::save("game.srm", vec![1])];
        let error = offer(&parts, |carried| server.push(carried)).await.expect_err("refused");
        assert!(error.message.contains("state:snes9x:auto"), "{}", error.message);
        assert_eq!(server.calls.borrow().len(), 1, "it is not pushed again to be asked the same thing");
    }

    #[tokio::test]
    async fn a_server_that_asks_twice_for_what_it_was_given_is_not_pushed_a_third_time() {
        // `holds` never records anything, so every push comes back Missing.
        let calls = std::cell::RefCell::new(0);
        let parts = [Part::save("game.srm", vec![1])];
        let error = offer(&parts, |_| {
            *calls.borrow_mut() += 1;
            async { Ok(PushedSnapshot::Missing(vec!["save".to_string()])) }
        })
        .await
        .expect_err("refused");
        assert_eq!(*calls.borrow(), 2);
        assert!(error.message.contains("did not accept"), "{}", error.message);
    }

    /// Values a real 5.5.2 server produced for content pushed to it, so these are the protocol as
    /// deployed rather than as read. A save of `b"deckhand probe save bytes"` declared SINGLE and
    /// native came back with this digest; a two-member unit holding `save.sram` and `clock.rtc`
    /// came back with this content hash.
    #[test]
    fn the_digest_and_the_unit_hash_are_the_ones_a_real_server_returned() {
        let probe = Content {
            save: Some(saved("7dc971cc4b83f5c2e27ed38e5caee2ab", SaveShape::Single, SaveFormat::Native)),
            ..Default::default()
        };
        assert_eq!(probe.digest(), "sha256:24f8affc82e08b8d66bf9a385a34f7b828c6178f95b412881513af566e05824b");

        let unit = [("clock.rtc".to_string(), b"probe rtc".to_vec()), ("save.sram".to_string(), b"probe sram".to_vec())];
        assert_eq!(
            super::super::hash::set(&unit),
            "370c2619393cc168cdacc44518b295ce",
            "what the server stored as the unit's content_hash"
        );
    }
}
