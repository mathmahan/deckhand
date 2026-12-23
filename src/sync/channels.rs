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

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use serde::{Deserialize, Serialize};

use crate::library::Stamp;
use super::threads::Thread;
use super::states;
use super::{Choice, Report, describe};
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
    let ours: Vec<&Channel> = channels.iter().filter(|c| takeable(c)).collect();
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

/// Whether a sync could take this channel at all: ours, and not a hardcore run.
///
/// The two [`pick`] skips, named so that a page offering a playthrough to switch to refuses exactly
/// what a sync would pass over. A page that offered one of these would point the device at a
/// channel the next sync walks away from again.
pub fn takeable(channel: &Channel) -> bool {
    channel.is_own && !channel.is_hardcore
}

/// Why this channel is not one to take, in words for the person — None when it is.
pub fn untakeable_because(channel: &Channel) -> Option<String> {
    if !channel.is_own {
        let whose = match channel.owner_username.trim() {
            "" => "someone else's".to_string(),
            who => format!("{who}'s"),
        };
        return Some(format!("That playthrough is {whose}, so this device can read it but not play on in it."));
    }
    if channel.is_hardcore {
        return Some(
            "That playthrough is a hardcore run, recorded under RetroAchievements' rules. An ordinary save sent \
             into one is the downgrade RomM refuses, so this device cannot play on in it."
                .to_string(),
        );
    }
    None
}

/// What this device last agreed with one channel — the memory that says which side moved since.
///
/// [`super::index::Entry`], which the engine before this one kept, cannot answer it: that remembers
/// a save id, where a channel's history is a line of snapshots whose content is named by a digest.
/// Those entries are still read, to count what this device sent before playthroughs — see
/// [`super::leftovers`].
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
    /// The slots this device agreed with, core → slot → content hash. Read for what became of a
    /// slot since: one gone from here was deleted here, and one gone from the channel was taken out
    /// there. Empty in an agreement made before the bank was synced, which reads as "no slot was
    /// agreed" and so sends this device's up.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bank: BTreeMap<String, BTreeMap<String, String>>,
    /// The answer to the one question the slots cannot settle: on a first sync, whether slots here
    /// that the channel's bank lacks are added to it. Asked once a game.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shares_new_slots: Option<bool>,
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
    /// This device's slots now, core → slot → content hash: the other half of what "changed here"
    /// means, a snapshot being a save *and* a bank at one moment.
    pub bank: &'a BTreeMap<String, BTreeMap<String, String>>,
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
            // This device took that snapshot, and what it holds is no save here — a card fresh from
            // the console's formatter, a cartridge no game wrote. Taking it again would say no more.
            (None, Some(current)) if self.agreed.is_some_and(|a| a.snapshot_id == current.id && a.hash.is_empty()) => Plan::InSync,
            // RomM holds a playthrough this device has no save for: the first pull.
            (None, Some(_)) => Plan::Pull,
            // An empty channel, which the first push seeds.
            (Some(_), None) => Plan::Push,
            (Some(mine), Some(current)) => {
                if mine.matches(current) {
                    return Plan::InSync;
                }
                let local_changed = self
                    .agreed
                    .is_none_or(|a| Some(a.hash.as_str()) != self.hash || &a.bank != self.bank);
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

    /// The agreement recorded for `thread`'s save, under its key or, where there is none yet, under
    /// the one it had before.
    pub fn of(&self, thread: &Thread) -> Option<&Agreed> {
        self.get(&thread.key())
            .or_else(|| self.get(&thread.former_key()?).filter(|agreed| agreed.rom_id == thread.rom_id))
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

    /// The channel a game's saves were last agreed with here, where they agree on one.
    ///
    /// What [`pick`] is given for a game someone is only looking at. A sync reaches an agreement
    /// through a save's own path and has the path in hand; a page has the game and nothing else, so
    /// the agreements are read by the rom they name.
    ///
    /// A game with several saves has an agreement each, and they name one channel, since a
    /// playthrough holds one save. Two that disagree are a game caught mid-move between
    /// playthroughs: that names nothing rather than one of them, and [`pick`] falls back to the
    /// order it would use for a game this device has never synced.
    pub fn channel_of(&self, rom_id: i64, device: Option<&str>) -> Option<&str> {
        let mut found: Option<&str> = None;
        for agreed in self.entries.values() {
            let Some(channel) = agreed.channel_for(rom_id, None, device) else { continue };
            match found {
                Some(seen) if seen != channel => return None,
                _ => found = Some(channel),
            }
        }
        found
    }

    /// Move `rom_id`'s agreements under `keys` out of the way of another build's that will be under the
    /// same ones — see [`super::places`]. They stay in the memory, so what a page says of the game's
    /// playthrough still holds, and [`Memory::bring_back`] undoes it.
    pub(super) fn set_aside(&mut self, keys: &[PathBuf], rom_id: i64) {
        for key in keys {
            let key = memory_key(key);
            if self.entries.get(&key).is_some_and(|a| a.rom_id == rom_id)
                && let Some(agreed) = self.entries.remove(&key)
            {
                self.entries.insert(aside_key(&key, rom_id), agreed);
            }
        }
        // As with any agreement that cannot be written: the next sync works it out from RomM.
        let _ = self.write();
    }

    /// Put `rom_id`'s agreements back under `keys`, where [`Memory::set_aside`] took them from.
    pub(super) fn bring_back(&mut self, keys: &[PathBuf], rom_id: i64) {
        for key in keys {
            let key = memory_key(key);
            if let Some(agreed) = self.entries.remove(&aside_key(&key, rom_id)) {
                self.entries.insert(key, agreed);
            }
        }
        let _ = self.write();
    }

    fn write(&self) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(&self.entries).map_err(std::io::Error::other)?;
        crate::files::write_atomic(&self.file, &json)
    }
}

/// The path rebuilt from its components, so one file has one key however it was spelled — see
/// [`super::index`]'s own key.
fn memory_key(save: &Path) -> String {
    save.components().collect::<PathBuf>().to_string_lossy().into_owned()
}

/// Where an agreement is while another build has its key — no path of a save's, which this is under.
fn aside_key(key: &str, rom_id: i64) -> String {
    format!("{key}#{rom_id}")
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
        return Err(ApiError::local(format!(
            "RomM asked for content this device does not hold ({}).",
            short.join(", ")
        )));
    }
    match send(carried).await? {
        // Asked for the same content twice, having been given it. Nothing is gained by a third.
        PushedSnapshot::Missing(again) => Err(ApiError::local(format!(
            "RomM did not accept the content it asked for ({}).",
            again.join(", ")
        ))),
        settled => Ok(settled),
    }
}

/// Where a game's save states are on this device, and the core they belong to in the bank.
///
/// A snapshot holds one bank for every core that has played the game; this device plays it under
/// one, and touches only that core's slots. Another core's carry over untouched, which is what
/// leaving them out of the manifest does.
#[derive(Debug, Clone)]
pub struct Here {
    /// The folder RetroArch keeps this game's states in.
    pub dir: PathBuf,
    /// The content stem its state files are named after.
    pub stem: String,
    /// The core tag the bank files them under.
    pub core: String,
}

impl Here {
    /// Whether any of `changed` is one of this game's states — what makes a narrowed sweep take
    /// the game up although its save is untouched.
    pub fn holds_any(&self, changed: &[PathBuf]) -> bool {
        changed.iter().any(|path| {
            path.parent() == Some(self.dir.as_path())
                && path.file_name().and_then(|n| n.to_str()).is_some_and(|name| states::is_slot_of(name, &self.stem))
        })
    }
}

/// One game to bring into step: its save, the channel that save belongs to, and where its states
/// are. `states` is None for a game whose states are not synced — no core named, no state folder.
pub struct Job {
    pub thread: Thread,
    pub key: ChannelKey,
    pub states: Option<Here>,
}

/// What becomes of one slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// It is in the bank and on this device, and this device's is what the bank holds.
    Share,
    /// It is in the bank, this device does not have it, and this device has never had it: it is
    /// listed with the hash it already has — so a push replacing the core's slots does not drop it
    /// — and it comes down.
    Take,
    /// It is in the bank and this device had it, and it is gone from here. Left out, which removes
    /// it — the player deleted it here, and the bank follows.
    Drop,
    /// This device has it and the bank had it and no longer does: another device removed it, so it
    /// is not put back.
    Removed,
}

/// What a push would make of one core's bank, and what it asks of the player.
#[derive(Debug, Clone, Default)]
pub struct Plans {
    /// The core's slots as the push lists them: slot → content hash.
    pub slots: BTreeMap<String, String>,
    /// The slots to download, with the hash each should arrive as.
    pub take: Vec<String>,
    /// Why each slot ended as it did, for the report and for tests.
    pub fates: BTreeMap<String, Fate>,
}

/// What a push should make of the bank for one core, given this device's slots, the channel's and
/// what the two last agreed.
///
/// A core listed in a manifest replaces **all** of its slots, so a push that named only this
/// device's would drop every other slot the bank held for it. Everything that stays has to be
/// listed, with the hash it already has — which is why `theirs` is read as well as `mine`.
///
/// What each slot becomes follows from the three of them, and needs no asking in any ordinary case:
///
/// - on both sides: this device's, which is either the same state or a newer one;
/// - theirs alone, never agreed here: it comes down, as a save would;
/// - theirs alone, agreed here before: this device had it and deleted it, so the bank follows;
/// - ours alone, never agreed: new here, so it goes up;
/// - ours alone, agreed before: another device removed it from the bank, so it is not put back —
///   the same rule the slot engine keeps, that a state gone from RomM does not come back by itself.
///
/// `sharing` answers the one case the three cannot: a first sync, where there is no agreement to
/// read and the channel already holds a bank. Slots here that it does not hold are either progress
/// it has never seen or states another device took out before this one ever synced, and nothing in
/// the data says which.
pub fn bank_plan(
    mine: &BTreeMap<String, states::Held>,
    theirs: &BTreeMap<String, String>,
    agreed: Option<&BTreeMap<String, String>>,
    sharing: bool,
) -> Plans {
    let mut plan = Plans::default();
    let had = |slot: &str| agreed.is_some_and(|bank| bank.contains_key(slot));
    for (slot, held) in mine {
        let fate = if theirs.contains_key(slot) {
            Fate::Share
        } else if had(slot) {
            Fate::Removed
        } else if agreed.is_none() && !theirs.is_empty() && !sharing {
            // A first sync against a bank that already has slots, and the player said to leave
            // this device's out of it.
            Fate::Removed
        } else {
            Fate::Share
        };
        plan.fates.insert(slot.clone(), fate);
        if fate == Fate::Share {
            plan.slots.insert(slot.clone(), held.hash.clone());
        }
    }
    for (slot, hash) in theirs {
        if mine.contains_key(slot) {
            continue;
        }
        let fate = if had(slot) { Fate::Drop } else { Fate::Take };
        plan.fates.insert(slot.clone(), fate);
        if fate == Fate::Take {
            plan.slots.insert(slot.clone(), hash.clone());
            plan.take.push(slot.clone());
        }
    }
    plan
}

/// Whether a first sync adds this device's extra slots to a bank that already has some.
///
/// Asked once a game, like a save's conflict, and remembered with the agreement. Nobody to ask —
/// a sweep — shares them: adding a slot destroys nothing, and the alternative is progress sitting
/// on one device for ever.
pub async fn share_new_slots(slots: &[String]) -> bool {
    match SHARER.try_with(|s| s.clone()) {
        Ok(ask) => ask(NewSlots { slots: slots.to_vec() }).await,
        Err(_) => true,
    }
}

/// The slots a first sync found here that the channel's bank does not hold.
///
/// Answered by the window around a launch ([`crate::launch::Event::NewSlots`]). A sweep has nobody
/// to ask — see the note on [`share_new_slots`] for what no answer means.
#[derive(Debug, Clone)]
pub struct NewSlots {
    /// Their names as the bank would spell them: `0`, `3`, `auto`. Which game they are of is the
    /// answerer's to say: it is asked with the rom id, which names the game better than a save's
    /// file name would.
    pub slots: Vec<String>,
}

/// Something that answers [`NewSlots`] — the window's prompt, around a launch.
pub type Sharer =
    std::sync::Arc<dyn Fn(NewSlots) -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> + Send + Sync>;

tokio::task_local! {
    /// The answerer for a sync running inside [`with_sharer`].
    static SHARER: Sharer;
}

/// Run `work` with the question put to `ask`.
pub async fn with_sharer<F: std::future::Future>(ask: Sharer, work: F) -> F::Output {
    SHARER.scope(ask, work).await
}

/// Bring each of `jobs` into step with its save channel.
///
/// Each job is one game's save, where it lives here, and the states to bank with it; its
/// [`ChannelKey`] is what RomM files the channel under, which
/// [`crate::romm::models::RomDetail::channel_key`] resolves from the game's files. `store` is where
/// the agreements and the copies of overwritten saves are kept.
///
/// Play sessions are not closed here — this engine opens no RomM sync session — so the caller posts
/// them, as it already does for a sync that recorded none.
pub async fn sync(client: &RommClient, conn: &Connection, store: &Path, jobs: Vec<Job>) -> Result<Report, String> {
    let (jobs, contending) = one_save_each(jobs);
    let mut engine = Engine {
        client,
        conn,
        device: conn.device_id.clone(),
        memory: Memory::load(store.join(MEMORY_FILE)),
        backups: store.join("save-backups"),
        report: Report::default(),
        sharing: None,
        bank: None,
    };
    for (rom_id, name, said) in contending {
        engine.report.left(Some(rom_id), &name, false, said);
    }
    super::progress::begin(jobs.len());
    for job in jobs {
        super::progress::at(job.thread.rom_id);
        engine.one(&job.thread, job.key, job.states.as_ref()).await;
        super::progress::step();
    }
    super::threads::prune_backups(&engine.backups);
    Ok(engine.report)
}

/// `jobs` with the ones that would contend for a channel taken out, and a line for each.
///
/// A snapshot holds one save, so a channel is one save's history. A game sigil cannot take and that
/// keeps several save folders — a PS2 or PSP game with a folder per slot — gives one thread per
/// folder, and they all key to the same channel: each push would move the channel out from under
/// the next, so one sync would write as many branches as the game has folders and the playthrough
/// would read as a conflict with itself.
///
/// Rather than do that, such a game is left alone both ways and said so, the same way a game whose
/// saves no engine can be trusted with is. The player keeps its saves by hand until sigil can read
/// them as one unit, which is where the fix belongs: one game, one save.
fn one_save_each(jobs: Vec<Job>) -> (Vec<Job>, Vec<(i64, String, String)>) {
    let mut count: HashMap<(i64, ChannelKey), usize> = HashMap::new();
    for job in &jobs {
        *count.entry((job.thread.rom_id, job.key)).or_default() += 1;
    }
    let (mut kept, mut left) = (Vec::new(), Vec::new());
    for job in jobs {
        if count.get(&(job.thread.rom_id, job.key)).is_some_and(|&n| n > 1) {
            left.push((job.thread.rom_id, job.thread.name.clone(), SEVERAL_SAVES.to_string()));
            continue;
        }
        kept.push(job);
    }
    (kept, left)
}

/// What a game whose saves would contend for one channel is left with.
pub const SEVERAL_SAVES: &str = "This game keeps several separate saves here and a playthrough holds one, so none of them \
                                 were sent or changed — they stay as they are on this device";

/// Put one snapshot of a channel's history back on this device — the Saves page's "restore".
///
/// The whole snapshot: its save and every state in its bank, because a snapshot is one moment and a
/// save restored without the states that belonged with it is a moment that never existed.
///
/// What is on this device is copied into `save-backups/` before anything is written over, and the
/// restored snapshot becomes the one this device holds and agrees with. So nothing is pushed here:
/// the next sync carries on *from* that snapshot, and if the channel has moved on meanwhile that
/// push is a branch — which is RomM's own answer to going back, and keeps both lines.
/// Start a playthrough of this game and move this device to it: a branch of the save here, or a
/// clean run — see [`Start`].
///
/// Either way, what was on RomM is left exactly as it is. The playthrough this device was on keeps
/// every moment it had, which is what makes starting another safe to offer: nothing of the old run
/// is at stake, on RomM or on this device, where the save is kept in `save-backups/` either way.
///
/// The channel is made outright rather than left to the first push, which would have RomM name it
/// `default` — and a second `default` is what makes [`pick`] arbitrary for every device that has
/// not chosen.
pub async fn begin(
    client: &RommClient,
    conn: &Connection,
    store: &Path,
    job: &Job,
    label: &str,
    from: Start,
) -> Result<Report, String> {
    let _one_at_a_time = super::threads::exclusive(store).await?;
    let mut engine = Engine {
        client,
        conn,
        device: conn.device_id.clone(),
        memory: Memory::load(store.join(MEMORY_FILE)),
        backups: store.join("save-backups"),
        report: Report::default(),
        sharing: None,
        bank: None,
    };
    engine.begin(&job.thread, job.key, job.states.as_ref(), label, from).await;
    Ok(engine.report)
}

/// What a new playthrough starts from — see [`begin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// The save on this device, which becomes the playthrough's first moment. The playthrough it
    /// was part of keeps everything it holds on RomM; this is a branch of it, not a move away.
    Here,
    /// Nothing. This device's save and states are kept in `save-backups/` and taken off the disk,
    /// so the game starts where one never played starts and the next save made here is the
    /// playthrough's first moment.
    Clean,
}

pub async fn restore(
    client: &RommClient,
    conn: &Connection,
    store: &Path,
    job: &Job,
    channel_id: &str,
    snapshot: &Snapshot,
) -> Result<Report, String> {
    let _one_at_a_time = super::threads::exclusive(store).await?;
    let mut engine = Engine {
        client,
        conn,
        device: conn.device_id.clone(),
        memory: Memory::load(store.join(MEMORY_FILE)),
        backups: store.join("save-backups"),
        report: Report::default(),
        sharing: None,
        bank: None,
    };
    engine.restore(&job.thread, job.key, channel_id, snapshot, job.states.as_ref()).await;
    super::threads::prune_backups(&engine.backups);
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
    /// The answer to the once-a-game question for the game in hand, to be recorded with its
    /// agreement so it is not asked twice.
    sharing: Option<bool>,
    /// The bank of the game in hand, worked out once by [`Engine::one`] for the methods it calls.
    /// Held here rather than passed through each of them: a run is strictly one game at a time, and
    /// the manifest, the push and the pull all need the same answer.
    bank: Option<Banked>,
}

/// What a push would make of the bank for the game in hand.
#[derive(Debug, Clone)]
struct Banked {
    here: Here,
    /// This device's own slots now, slot → content hash: what an agreement records and what says
    /// whether the bank moved here since.
    held: BTreeMap<String, String>,
    /// The core's slots as the manifest lists them, slot → content hash. Not the same as `held`:
    /// it also carries the slots the channel holds that this device is about to take, and leaves
    /// out the ones that are to go.
    slots: BTreeMap<String, String>,
    /// The file to send for each slot this device holds.
    files: BTreeMap<String, PathBuf>,
    /// The slots to bring down, and the hash each should arrive as.
    take: BTreeMap<String, String>,
    /// Whether the push names the core at all. Naming it replaces every slot it had, so a push
    /// with nothing to say about a core leaves it out — and one that means to empty it names it
    /// with no slots.
    lists_core: bool,
}

impl Banked {
    /// This device's own slots, keyed by the core, as an agreement records them.
    fn as_held(&self) -> BTreeMap<String, BTreeMap<String, String>> {
        if self.held.is_empty() {
            return BTreeMap::new();
        }
        BTreeMap::from([(self.here.core.clone(), self.held.clone())])
    }
}

impl Engine<'_> {
    /// One game's save.
    async fn one(&mut self, thread: &Thread, key: ChannelKey, states: Option<&Here>) {
        let (rom_id, name) = (thread.rom_id, thread.name.clone());
        self.bank = None;
        self.sharing = None;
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
            .of(thread)
            .and_then(|a| a.channel_for(rom_id, thread.stamp.as_ref(), self.device.as_deref()))
            .map(str::to_string);
        let Some(mut channel) = pick(&channels, remembered.as_deref()).cloned() else {
            // No channel of this user's to sync. A push makes `default`; with nothing to push
            // there is nothing to say — a game nobody has saved is not news.
            //
            // The bank is planned here too, and against nothing: there is no snapshot to read a
            // bank from and no agreement to read slots from, so every state here is new and goes
            // up with the save. Planning it only after a channel was picked would send the save
            // of a game's very first push without its states.
            if let Some(packed) = &local {
                if let Some(here) = states {
                    self.bank = self.plan_bank(here, &name, None, None).await;
                }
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
            .of(thread)
            .filter(|a| a.is_about(rom_id, thread.stamp.as_ref(), self.device.as_deref(), &channel.id))
            .cloned()
            .or_else(|| self.carried_over(thread, rom_id, &channel.id));
        let current = channel.current.clone();
        let parent = current.as_ref().map(Content::of);
        self.bank = match states {
            Some(here) => self.plan_bank(here, &name, parent.as_ref(), agreed.as_ref()).await,
            None => None,
        };
        let held = self.bank.as_ref().map(Banked::as_held).unwrap_or_default();
        let mine = local.as_ref().and_then(|packed| self.intent(thread, key, &channel, packed, parent.as_ref()));

        let standing = Standing {
            mine: mine.as_ref().map(|(_, content)| content),
            // The agreement's own hash where that is still this save, in a form it no longer goes up
            // in: a new version of sigil that packs it another way is not progress made here.
            hash: local.as_ref().map(|packed| match &agreed {
                Some(a) if packed.is(&a.hash) => a.hash.as_str(),
                _ => packed.hash.as_str(),
            }),
            bank: &held,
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

        // A slot the channel holds that this device has never had comes down whatever the save
        // did: the two are one snapshot, but they are not one decision — a save that agrees, one
        // that went up and one that came down all leave the same slot to fetch.
        self.take_states(current.as_ref(), &name).await;
    }

    /// What a push would make of this game's bank: the plan, the parts to send and the slots to
    /// take. None where this device holds no state and the channel's bank says nothing about the
    /// core, which is the common case and costs no question.
    async fn plan_bank(&mut self, here: &Here, name: &str, parent: Option<&Content>, agreed: Option<&Agreed>) -> Option<Banked> {
        let mine = states::bank_here(&here.dir, &here.stem);
        let theirs = parent.and_then(|p| p.bank.get(&here.core)).cloned().unwrap_or_default();
        if mine.is_empty() && theirs.is_empty() {
            return None;
        }
        let agreed_slots = agreed.map(|a| a.bank.get(&here.core).cloned().unwrap_or_default());
        // The one case the slots cannot settle: a first sync against a bank that already has some.
        let unknown: Vec<String> = if agreed_slots.is_none() && !theirs.is_empty() {
            mine.keys().filter(|slot| !theirs.contains_key(*slot)).cloned().collect()
        } else {
            Vec::new()
        };
        let sharing = if unknown.is_empty() {
            true
        } else if let Some(answer) = agreed.and_then(|a| a.shares_new_slots) {
            answer
        } else {
            let answer = share_new_slots(&unknown).await;
            self.sharing = Some(answer);
            answer
        };

        let plan = bank_plan(&mine, &theirs, agreed_slots.as_ref(), sharing);
        for (slot, fate) in &plan.fates {
            let said = match fate {
                Fate::Removed => Some("was taken out of the channel elsewhere, so it is not put back"),
                Fate::Drop => Some("is gone from here, so it goes out of the channel too"),
                _ => None,
            };
            if let Some(said) = said {
                let words = states::slot_named(slot).map_or_else(|| format!("slot {slot}"), states::Slot::in_words);
                self.report.notes.push(format!("{name}: {words} {said}"));
            }
        }
        let held = mine.iter().map(|(slot, h)| (slot.clone(), h.hash.clone())).collect();
        let files = mine.into_iter().map(|(slot, h)| (slot, h.path)).collect();
        let take = plan.take.iter().filter_map(|slot| plan.slots.get(slot).map(|h| (slot.clone(), h.clone()))).collect();
        let lists_core = plan.slots != theirs;
        Some(Banked { here: here.clone(), held, slots: plan.slots, files, take, lists_core })
    }

    /// Bring down the slots the channel holds that this device has never had, writing each where
    /// RetroArch reads it.
    ///
    /// A state travels raw, so what arrives is checked against the hash the bank named before it
    /// goes anywhere — the same check a save's download gets.
    async fn take_states(&mut self, current: Option<&Snapshot>, name: &str) {
        let Some(banked) = self.bank.clone() else { return };
        if banked.take.is_empty() {
            return;
        }
        let Some(current) = current else { return };
        for (slot, hash) in &banked.take {
            let Some(state) = current.states.get(&banked.here.core).and_then(|slots| slots.get(slot)) else { continue };
            let words = states::slot_named(slot).map_or_else(|| format!("slot {slot}"), states::Slot::in_words);
            let bytes = match self.client.download_snapshot_state(self.conn, state).await {
                Ok(bytes) => bytes,
                Err(e) => {
                    self.report.notes.push(format!("{name}: {words} did not come down ({})", describe(&e)));
                    continue;
                }
            };
            if super::hash::file(&bytes) != *hash {
                self.report.notes.push(format!("{name}: what arrived for {words} is not what the channel described"));
                continue;
            }
            let Some(into) = states::slot_named(slot).map(|s| banked.here.dir.join(s.file(&banked.here.stem))) else {
                continue;
            };
            match crate::files::write_atomic(&into, &bytes) {
                Ok(()) => {
                    self.report.written.push(into);
                    self.report.notes.push(format!("{name}: {words} came down from the channel"));
                }
                Err(e) => self.report.notes.push(format!("{name}: {words} could not be written ({e})")),
            }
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
        let mut manifest = Manifest {
            save: Some(Some(SaveEntry::by_hash(packed.hash.clone(), packed.shape, packed.format))),
            emulator: Some(thread.emulator.clone()),
            ..Manifest::default()
        };
        match key {
            ChannelKey::RomFile(id) => manifest.rom_file_id = Some(id),
            ChannelKey::PhysicalGame(id) => manifest.rom_id = Some(id),
        }
        if let Some(banked) = &self.bank
            && banked.lists_core
        {
            manifest.states.insert(banked.here.core.clone(), banked.slots.clone());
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
        // A version's channel is as old as versions here are: there is nothing from before it.
        if crate::downloads::patched::is_version(rom_id) {
            return None;
        }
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
            .max_by_key(|s| (s.updated_at.as_deref().and_then(crate::timestamps::parse_timestamp), s.id))?;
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
        let shape = packed.shape;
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
        let mut parts = vec![Part::save(packed.name.clone().unwrap_or_else(|| name.clone()), packed.bytes.clone())];
        parts.extend(self.state_parts());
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
            let theirs = current.created_at.as_deref().and_then(crate::timestamps::parse_timestamp);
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
        let mut parts = vec![Part::save(packed.name.clone().unwrap_or_else(|| name.clone()), packed.bytes.clone())];
        parts.extend(self.state_parts());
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
        let made = current.created_at.as_deref().and_then(crate::timestamps::parse_timestamp);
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

    /// Put `snapshot` back on this device — see [`restore`].
    /// See [`begin`].
    async fn begin(&mut self, thread: &Thread, key: ChannelKey, states: Option<&Here>, label: &str, from: Start) {
        self.bank = None;
        self.sharing = None;
        match from {
            Start::Here => self.branch_here(thread, key, states, label).await,
            Start::Clean => self.start_clean(thread, key, states, label).await,
        }
    }

    /// A playthrough that carries on from the save here: its first moment is what this device holds.
    async fn branch_here(&mut self, thread: &Thread, key: ChannelKey, states: Option<&Here>, label: &str) {
        let (rom_id, name) = (thread.rom_id, thread.name.clone());
        let local = match thread.local() {
            Ok(local) => local,
            Err(e) => return self.report.fail(Some(rom_id), &name, false, e),
        };
        let Some(packed) = &local else {
            return self.report.left(
                Some(rom_id),
                &name,
                false,
                "there is no save on this device to start a playthrough from".into(),
            );
        };
        let channel = match self.client.create_channel(self.conn, key, label, None).await {
            Ok(channel) => channel,
            Err(e) => return self.report.fail(Some(rom_id), &name, false, describe(&e)),
        };
        // Against nothing, as a game's first push is: there is no snapshot to read a bank from and
        // no agreement to read slots from, so every state here is new and goes up with the save.
        if let Some(here) = states {
            self.bank = self.plan_bank(here, &name, None, None).await;
        }
        // Expecting no current, which is what a channel made a moment ago has. A 409 here would
        // mean something else pushed into it in between, and is worth the refusal.
        self.push(thread, key, Aim::Channel { id: &channel.id, expecting: None }, packed, false).await;
    }

    /// A playthrough that begins with nothing: this device's save and its states are kept in
    /// `save-backups/` and taken off the disk, so the game starts where one never played starts
    /// and the next save made here is the playthrough's first moment.
    ///
    /// The order is what makes it safe to stop anywhere. Nothing is taken off this device before a
    /// copy of it is beside it. The channel is made only once the disk is clear, so a clearing
    /// that fails leaves no playthrough nobody is on. And the agreement is written last, because
    /// it is the only thing here that moves the device: until it is written this device is still
    /// on the playthrough it was, and a sync from then would bring that save back down.
    async fn start_clean(&mut self, thread: &Thread, key: ChannelKey, states: Option<&Here>, label: &str) {
        let (rom_id, name) = (thread.rom_id, thread.name.clone());
        let mut taking = match thread.own_files() {
            Ok(files) => files,
            Err(why) => return self.report.fail(Some(rom_id), &name, false, why),
        };
        let held = match thread.held() {
            Ok(held) => held,
            Err(e) => return self.report.fail(Some(rom_id), &name, false, format!("could not read this device's copy to keep it ({e})")),
        };
        // `back_up` has already said why where it could not make the copy, and without one nothing
        // is taken off.
        let kept = match held {
            Some(_) => match self.back_up(thread, &name) {
                Some(kept) => Some(kept),
                None => return,
            },
            None => None,
        };
        let slots = states.map(|here| states::bank_here(&here.dir, &here.stem)).unwrap_or_default();
        for (slot, held) in &slots {
            let words = states::slot_named(slot).map_or_else(|| format!("slot {slot}"), states::Slot::in_words);
            let bytes = match fs::read(&held.path) {
                Ok(bytes) => bytes,
                Err(e) => return self.report.fail(Some(rom_id), &name, true, format!("could not read {words} to keep it ({e})")),
            };
            if let Err(e) = super::threads::back_up(&self.backups, &format!("{name} {words}"), &bytes) {
                return self.report.fail(Some(rom_id), &name, true, format!("could not keep a copy of {words} ({e})"));
            }
            taking.push(held.path.clone());
        }
        let (gone, stuck) = super::threads::take_off(&taking);
        // The pictures go with the states they are of: a thumbnail of a moment no longer here
        // would be shown against an empty slot. None is kept — a picture of a state is not
        // progress, and the state itself is in the backups.
        for held in slots.values() {
            let _ = fs::remove_file(states::thumbnail(&held.path));
        }
        self.report.written.extend(gone);
        if let Some(why) = stuck.first() {
            let aside = kept.map_or_else(String::new, |k| format!(", and a copy of it is in {}", k.display()));
            return self.report.fail(
                Some(rom_id),
                &name,
                false,
                format!("this device's save could not be taken off, so the playthrough was not started ({why}){aside}"),
            );
        }
        let channel = match self.client.create_channel(self.conn, key, label, None).await {
            Ok(channel) => channel,
            Err(e) => return self.report.fail(Some(rom_id), &name, false, describe(&e)),
        };
        // Asked once a game, not once a playthrough: what this device does with slots the channel
        // has not is the player's standing answer, and starting over is no reason to ask again.
        let asked_before = self.memory.of(thread).and_then(|a| a.shares_new_slots);
        let agreed = Agreed {
            rom_id,
            channel_id: channel.id.clone(),
            // Zero, and no digest: this device agrees with a playthrough that holds no moment yet.
            // The next save made here is weighed against nothing and goes up as the first.
            snapshot_id: 0,
            digest: String::new(),
            hash: String::new(),
            bank: BTreeMap::new(),
            shares_new_slots: asked_before,
            key: Some(key),
            stamp: thread.stamp.clone(),
            device: self.device.clone(),
        };
        self.write(thread, agreed);
        if let Some(kept) = kept {
            self.report.removed.push(format!("{name}: set aside in {}", kept.display()));
        }
        self.report.notes.push(format!(
            "{name}: \"{label}\" starts with nothing on this device, and the next save made here is its first"
        ));
    }

    async fn restore(&mut self, thread: &Thread, key: ChannelKey, channel_id: &str, snapshot: &Snapshot, states: Option<&Here>) {
        let (rom_id, name) = (thread.rom_id, thread.name.clone());
        // Every slot the snapshot holds is taken: a restore is the whole moment, not the difference
        // between two of them. `files` stays empty because nothing is sent — this only comes down.
        self.bank = states.map(|here| {
            let slots: BTreeMap<String, String> = snapshot
                .states
                .get(&here.core)
                .map(|slots| slots.iter().filter_map(|(slot, state)| Some((slot.clone(), state.content_hash.clone()?))).collect())
                .unwrap_or_default();
            Banked {
                here: here.clone(),
                held: slots.clone(),
                slots: slots.clone(),
                files: BTreeMap::new(),
                take: slots,
                lists_core: false,
            }
        });
        let aside = match thread.held() {
            // Nothing is written over until this device's own copy is beside it.
            Ok(Some(_)) => match self.back_up(thread, &name) {
                Some(kept) => Some(kept),
                // back_up has already said why, and a restore that cannot keep what it replaces
                // does not go ahead.
                None => return,
            },
            Ok(None) => None,
            Err(e) => return self.report.fail(Some(rom_id), &name, false, format!("could not read this device's copy to keep it ({e})")),
        };
        self.pull(thread, key, channel_id, Some(snapshot), aside).await;
        self.take_states(Some(snapshot), &name).await;
        // `pull` recorded the agreement from the plan, before the states were written. What is on
        // disk now is what it should say: a slot that did not arrive must not be remembered as
        // agreed, or the next sync would take this device's silence for the channel's.
        if let Some(here) = states {
            let on_disk = states::bank_here(&here.dir, &here.stem).into_iter().map(|(slot, held)| (slot, held.hash)).collect();
            if let Some(banked) = &mut self.bank
                && banked.held != on_disk
            {
                banked.held = on_disk;
                if let Ok(Some(packed)) = thread.local() {
                    self.remember(thread, key, channel_id, snapshot, &packed.hash);
                }
            }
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

        // Behind rather than diverged: what is here is a moment this playthrough already holds, so
        // nothing of this device's is at stake and there is nothing to ask. Only a conflict pays
        // for the history that answers it — a device that has simply not caught up is the common
        // way to reach here, and a question it cannot answer is worse than a request.
        if self.is_behind(&channel.id, packed).await {
            self.report.notes.push(format!("{name}: this device was behind the playthrough, not away from it"));
            return self.pull(thread, key, &channel.id, current, None).await;
        }

        let remote_time = current.and_then(|c| c.created_at.as_deref()).and_then(crate::timestamps::parse_timestamp);
        if super::choose(&name, packed.modified, remote_time, packed.bytes.len() as u64).await == Choice::Remote {
            // The local copy holds progress the channel has never seen, so it is set aside first.
            let Some(kept) = self.back_up(thread, &name) else { return };
            self.pull(thread, key, &channel.id, current, Some(kept)).await;
        } else {
            self.push(thread, key, Aim::at(channel), packed, true).await;
        }
    }

    /// Whether `packed` is the save of a moment this channel already holds — this device is behind
    /// the playthrough rather than off on a line of its own.
    ///
    /// One page of history, the newest [`crate::sync::game_saves::HISTORY_PAGE`] moments. A copy older
    /// than that is treated as a conflict, which errs towards asking rather than overwriting.
    /// Failing to read the history is read the same way, for the same reason.
    async fn is_behind(&mut self, channel_id: &str, packed: &super::units::Packed) -> bool {
        let page = crate::sync::game_saves::HISTORY_PAGE;
        match self.client.fetch_snapshots(self.conn, channel_id, page, None, None).await {
            Ok(history) => history.iter().filter_map(|snap| snap.save.as_ref()?.content_hash.as_deref()).any(|hash| packed.is(hash)),
            Err(e) => {
                self.report.notes.push(format!("the playthrough's history could not be read ({})", describe(&e)));
                false
            }
        }
    }

    /// A part for each slot the push lists that this device holds, so RomM can be given the ones
    /// it does not already have.
    ///
    /// [`offer`] sends only the parts the server asks for, and RomM finds a state it already holds
    /// by hash — an older client's slot upload among them, which is how the bank takes those up
    /// without a byte moving. So these are read from disk and almost never sent.
    fn state_parts(&mut self) -> Vec<Part> {
        let Some(banked) = &self.bank else { return Vec::new() };
        let core = banked.here.core.clone();
        let mut parts = Vec::new();
        let mut unreadable = Vec::new();
        for (slot, path) in &banked.files {
            if !banked.slots.contains_key(slot) {
                continue;
            }
            match fs::read(path) {
                Ok(bytes) => parts.push(Part::state(core.clone(), slot.clone(), super::file_name(path), bytes)),
                Err(e) => unreadable.push(format!("{slot} ({e})")),
            }
        }
        for said in unreadable {
            self.report.notes.push(format!("a save state could not be read to send it: {said}"));
        }
        parts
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
        match super::threads::back_up(&self.backups, name, &bytes) {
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
            bank: self.bank.as_ref().map(Banked::as_held).unwrap_or_default(),
            shares_new_slots: self.sharing,
            key: Some(key),
            stamp: thread.stamp.clone(),
            device: self.device.clone(),
        };
        self.write(thread, agreed);
    }

    /// Record the agreement a pull or an unchanged sweep reached.
    /// The agreement a game's saves had before sigil read them as one unit, read as the unit's.
    ///
    /// A game whose saves sigil can take goes up as one zip of its own shape. The same files went up
    /// in another shape before — a folder zipped by itself, a core's `.srm` — under a name and a key
    /// of their own, and that is where the agreement for them is. Without it the unit looks new on a
    /// device that has synced this game for years, so a first sync after the move would put a
    /// conflict to the player over saves nobody has touched.
    ///
    /// Carried only while every one of those old copies is still, here, what this device last
    /// agreed with the playthrough on: then the unit is the same saves in a new shape, and the move
    /// is a push. Where any of them has changed since, there is real progress to weigh and the
    /// engine weighs it as it would any save's.
    fn carried_over(&mut self, thread: &Thread, rom_id: i64, channel_id: &str) -> Option<Agreed> {
        let super::threads::Place::Sigil(unit) = &thread.place else { return None };
        let mut found = None;
        for old in &unit.legacy {
            let agreed = self
                .memory
                .get(&old.key())
                .filter(|a| a.is_about(rom_id, thread.stamp.as_ref(), self.device.as_deref(), channel_id))
                .cloned();
            match (old.held(), &agreed) {
                // Not here at all: nothing of this one to have changed.
                (Ok(None), _) => continue,
                (Ok(Some(held)), Some(a)) if held.is_agreed(&a.hash) => found = found.or(agreed),
                // Here and not what was agreed — or unreadable, which is not something to assume
                // about: the unit is weighed on its own.
                _ => return None,
            }
        }
        if found.is_some() {
            self.report.notes.push(format!("{}: its saves from before sigil carried over, so nothing was asked", thread.name));
        }
        found
    }

    fn remember(&mut self, thread: &Thread, key: ChannelKey, channel_id: &str, snapshot: &Snapshot, hash: &str) {
        let agreed = Agreed {
            rom_id: thread.rom_id,
            channel_id: channel_id.to_string(),
            snapshot_id: snapshot.id,
            digest: snapshot.digest.clone(),
            hash: hash.to_string(),
            bank: self.bank.as_ref().map(Banked::as_held).unwrap_or_default(),
            shares_new_slots: self.sharing,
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

    #[test]
    fn a_playthrough_a_sync_would_pass_over_says_why_rather_than_being_offered() {
        let ours = channel("c-1", "default", "2026-01-01");
        assert!(takeable(&ours) && untakeable_because(&ours).is_none());

        let theirs = Channel { is_own: false, owner_username: "ada".into(), ..ours.clone() };
        assert!(!takeable(&theirs));
        assert!(untakeable_because(&theirs).unwrap().contains("ada's"), "whose it is, where RomM says");
        let unnamed = Channel { owner_username: String::new(), ..theirs.clone() };
        assert!(untakeable_because(&unnamed).unwrap().contains("someone else's"));

        let hardcore = Channel { is_hardcore: true, ..ours.clone() };
        assert!(!takeable(&hardcore));
        assert!(untakeable_because(&hardcore).unwrap().contains("hardcore"));
    }

    /// A memory with no file behind it: these read the entries, and writing one is not the point.
    fn remembering(entries: &[(&str, Agreed)]) -> Memory {
        Memory {
            file: PathBuf::new(),
            entries: entries.iter().map(|(save, agreed)| ((*save).to_string(), agreed.clone())).collect(),
        }
    }

    fn agreed_with(rom_id: i64, channel_id: &str) -> Agreed {
        Agreed { rom_id, channel_id: channel_id.into(), device: Some("deck".into()), ..Default::default() }
    }

    #[test]
    fn a_games_saves_name_the_playthrough_they_agreed_with_and_disagreeing_ones_name_none() {
        let two_saves = remembering(&[
            ("card1.mcd", agreed_with(7, "c-run")),
            ("card2.mcd", agreed_with(7, "c-run")),
            ("other.srm", agreed_with(9, "c-other")),
        ]);
        assert_eq!(two_saves.channel_of(7, Some("deck")), Some("c-run"), "both of the game's saves agreed with it");
        assert_eq!(two_saves.channel_of(9, Some("deck")), Some("c-other"), "another game's agreement is its own");
        assert_eq!(two_saves.channel_of(11, Some("deck")), None, "a game with no agreement here names none");

        // Mid-move between playthroughs: naming either would be a guess, and `pick` has an order of
        // its own for a game that has not settled on one.
        let halfway = remembering(&[("card1.mcd", agreed_with(7, "c-run")), ("card2.mcd", agreed_with(7, "c-second"))]);
        assert_eq!(halfway.channel_of(7, Some("deck")), None);

        // Another device's agreement is not this one's. An agreement from before device ids were
        // kept is not held against it, as `is_about` has it.
        assert_eq!(two_saves.channel_of(7, Some("other-deck")), None);
        let old = remembering(&[("card1.mcd", Agreed { device: None, ..agreed_with(7, "c-run") })]);
        assert_eq!(old.channel_of(7, Some("deck")), Some("c-run"));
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
            Standing { mine: Some(&mine), hash: Some(&"1".repeat(32)), bank: &BTreeMap::new(), agreed: None, current: None }.plan(),
            Plan::Push
        );
        assert_eq!(Standing { mine: None, hash: None, bank: &BTreeMap::new(), agreed: None, current: Some(&theirs) }.plan(), Plan::Pull);
        assert_eq!(Standing { mine: None, hash: None, bank: &BTreeMap::new(), agreed: None, current: None }.plan(), Plan::Nothing);
    }

    #[test]
    fn a_save_another_device_already_pushed_is_in_sync_without_a_byte_moving() {
        // Never synced here, so the slot engine would call this a conflict and download RomM's
        // copy to find the two equal. The digest says so outright.
        let mine = content(&"1".repeat(32));
        let current = holding(5, &mine);
        assert_eq!(
            Standing { mine: Some(&mine), hash: Some(&"1".repeat(32)), bank: &BTreeMap::new(), agreed: None, current: Some(&current) }.plan(),
            Plan::InSync
        );
    }

    #[test]
    fn which_side_moved_since_the_agreement_decides_the_rest() {
        let (old, new) = ("1".repeat(32), "2".repeat(32));
        let mine_new = content(&new);
        let mine_old = content(&old);
        let theirs = holding(9, &content(&"3".repeat(32)));

        let only_here = Standing { mine: Some(&mine_new), hash: Some(&new), bank: &BTreeMap::new(), agreed: Some(&agreed(&old, 9)), current: Some(&theirs) };
        assert_eq!(only_here.plan(), Plan::Push, "this device changed, RomM is where it was");

        let only_there = Standing { mine: Some(&mine_old), hash: Some(&old), bank: &BTreeMap::new(), agreed: Some(&agreed(&old, 5)), current: Some(&theirs) };
        assert_eq!(only_there.plan(), Plan::Pull, "RomM moved to a snapshot this device has not seen");

        let both = Standing { mine: Some(&mine_new), hash: Some(&new), bank: &BTreeMap::new(), agreed: Some(&agreed(&old, 5)), current: Some(&theirs) };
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
        let standing = Standing { mine: Some(&mine), hash: Some(&hash), bank: &BTreeMap::new(), agreed: Some(&agreed(&hash, 5)), current: Some(&current) };
        assert_eq!(standing.plan(), Plan::InSync);
    }

    // ---- The snapshot bank -----------------------------------------------------------------

    fn held(of: &[(&str, &str)]) -> BTreeMap<String, states::Held> {
        of.iter()
            .map(|(slot, hash)| (slot.to_string(), states::Held { path: PathBuf::from(slot), hash: hash.to_string() }))
            .collect()
    }

    fn slots(of: &[(&str, &str)]) -> BTreeMap<String, String> {
        of.iter().map(|(slot, hash)| (slot.to_string(), hash.to_string())).collect()
    }

    #[test]
    fn a_slot_on_both_sides_is_this_devices_and_one_only_the_channel_has_comes_down() {
        let plan = bank_plan(&held(&[("0", "aaa")]), &slots(&[("0", "old"), ("3", "ccc")]), Some(&slots(&[("0", "old")])), true);
        assert_eq!(plan.fates["0"], Fate::Share, "ours is newer, and ours is what the bank takes");
        assert_eq!(plan.fates["3"], Fate::Take, "and a slot this device has never had comes down");
        assert_eq!(plan.slots, slots(&[("0", "aaa"), ("3", "ccc")]), "both are listed, so neither is dropped");
        assert_eq!(plan.take, ["3"]);
    }

    #[test]
    fn a_slot_deleted_here_goes_out_of_the_bank_and_one_deleted_elsewhere_stays_out() {
        // Slot 3 was agreed and is gone from here: the player deleted it, and the bank follows.
        let gone_here = bank_plan(&held(&[("0", "aaa")]), &slots(&[("0", "aaa"), ("3", "ccc")]), Some(&slots(&[("0", "aaa"), ("3", "ccc")])), true);
        assert_eq!(gone_here.fates["3"], Fate::Drop);
        assert_eq!(gone_here.slots, slots(&[("0", "aaa")]), "listing the core without it is what removes it");
        assert!(gone_here.take.is_empty(), "and it is not fetched back first");

        // Slot 3 was agreed and is gone from the channel: another device took it out.
        let gone_there = bank_plan(&held(&[("0", "aaa"), ("3", "ccc")]), &slots(&[("0", "aaa")]), Some(&slots(&[("0", "aaa"), ("3", "ccc")])), true);
        assert_eq!(gone_there.fates["3"], Fate::Removed);
        assert_eq!(gone_there.slots, slots(&[("0", "aaa")]), "so this device does not put it back");
    }

    #[test]
    fn a_slot_new_here_goes_up_without_asking_when_there_is_an_agreement_to_read() {
        let plan = bank_plan(&held(&[("0", "aaa"), ("5", "eee")]), &slots(&[("0", "aaa")]), Some(&slots(&[("0", "aaa")])), false);
        assert_eq!(plan.fates["5"], Fate::Share, "never agreed, so it is progress the bank has not seen");
        assert_eq!(plan.slots, slots(&[("0", "aaa"), ("5", "eee")]), "and `sharing` is not consulted");
    }

    #[test]
    fn a_first_sync_against_a_bank_that_has_slots_is_the_one_case_the_player_decides() {
        let mine = held(&[("0", "aaa"), ("5", "eee")]);
        let theirs = slots(&[("0", "aaa")]);
        let sharing = bank_plan(&mine, &theirs, None, true);
        assert_eq!(sharing.slots, slots(&[("0", "aaa"), ("5", "eee")]));
        let leaving = bank_plan(&mine, &theirs, None, false);
        assert_eq!(leaving.fates["5"], Fate::Removed, "left out of the bank, and still here");
        assert_eq!(leaving.slots, theirs, "which leaves the bank as it was");
    }

    #[test]
    fn a_first_sync_against_an_empty_bank_needs_no_answer_because_nothing_can_be_resurrected() {
        let plan = bank_plan(&held(&[("0", "aaa"), ("5", "eee")]), &BTreeMap::new(), None, false);
        assert_eq!(plan.slots, slots(&[("0", "aaa"), ("5", "eee")]), "even with `sharing` false");
    }

    #[test]
    fn a_core_the_push_says_nothing_about_keeps_every_slot_it_had() {
        // What `Engine::manifest` reads: the core is named only when the push would change it.
        let same = bank_plan(&held(&[("0", "aaa")]), &slots(&[("0", "aaa")]), Some(&slots(&[("0", "aaa")])), true);
        assert_eq!(same.slots, slots(&[("0", "aaa")]), "and `slots == theirs`, so the manifest leaves the core out");
        // Which `resolve` then carries, bank and all.
        let parent = Content { save: None, bank: BTreeMap::from([("snes9x".into(), slots(&[("0", "aaa")]))]) };
        let carried = resolve(&Manifest::default(), Some(&parent)).expect("a resolution");
        assert_eq!(carried.bank, parent.bank);
    }

    #[test]
    fn emptying_a_core_is_the_one_time_it_is_named_with_nothing() {
        let parent = Content { save: None, bank: BTreeMap::from([("snes9x".into(), slots(&[("0", "aaa")]))]) };
        let manifest = Manifest { states: BTreeMap::from([("snes9x".into(), BTreeMap::new())]), ..Manifest::default() };
        assert!(resolve(&manifest, Some(&parent)).expect("a resolution").bank.is_empty());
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
    /// deployed rather than as read. A save declared SINGLE and native came back with this digest;
    /// a two-member unit holding `save.sram` and `clock.rtc` came back with this content hash; and
    /// two snapshots whose bank held one state came back with the last two digests, which is the
    /// bank taking part in the digest exactly as computed here.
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

        // Two snapshots on the same server that shared one state and differed only in their save.
        let banked = |hash: &str| Content {
            save: Some(saved(hash, SaveShape::Single, SaveFormat::Native)),
            bank: BTreeMap::from([(
                "snes9x".to_string(),
                BTreeMap::from([("0".to_string(), "33b29b51796c80d0a043c4340403dd3f".to_string())]),
            )]),
        };
        assert_eq!(
            banked("28b76410c7038841837346e742a29858").digest(),
            "sha256:760ba4b19e733585ab66b4768ce6e2d0a696233ad038c14d669446b41e70ed6c"
        );
        assert_eq!(
            banked("c06ee96f3402acc264004057eab5107a").digest(),
            "sha256:5036559b8bbf5490ccac64412466b1eb2c99f69aa2bb7dc4194ac2562860303b"
        );
    }
}
