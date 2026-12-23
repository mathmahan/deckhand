//! Save states: where RetroArch keeps each of a game's slots on this device, and the pictures that
//! travel with a state.
//!
//! A RetroArch game's states are a *bank*, not records of their own. Each snapshot of a game's
//! playthrough holds the save and, beside it, every slot as it stood at that moment, keyed by the
//! core that wrote it and the slot's number — see [`super::channels`]. So a save and the states that
//! belonged with it are one thing, never half-sent, and going back to a moment writes that moment's
//! whole bank. What this module gives that engine is the reading of this device: [`bank_here`] for
//! the slots a game holds, [`Core`] for the tag they are filed under, and [`Slot`] both ways between
//! a slot and the file RetroArch writes it to.
//!
//! RetroArch keeps slot 0 in `<rom>.state`, slot N in `<rom>.stateN`, and what "save state on close"
//! writes in `<rom>.state.auto` — here a slot of its own, [`Slot::Auto`]. There are as many slots as
//! RetroArch writes: one that numbers each new state one past the last (`savestate_auto_index`) has
//! every one of them in the bank.
//!
//! **A bank is one core's.** A state is a core's memory, and RetroArch refuses one another core
//! wrote, even for the same console — a game played under SwanStation here and PCSX ReARMed
//! elsewhere has two banks in the same playthrough, and each device reads its own core's.
//!
//! **A standalone emulator's states are not a bank.** They are files of the emulator's own naming
//! rather than slots, so each is a save of its own that goes up beside the game's, under its own
//! name, through [`Run::state_file`] — see [`super::standalone`]. Those are the only states still
//! filed as records of their own, and the only reason this module talks to RomM at all.
//!
//! Thumbnails travel both ways: RetroArch's `<state>.png` goes up as the state's screenshot, and
//! RomM's comes down beside the slot. A standalone emulator's state sends the picture it took too
//! ([`picture`]), and PPSSPP's takes RomM's back as its `.jpg` ([`picture_beside`]).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::index::Entry;
use super::retroarch::Install;
use super::{Run, describe, file_name, md5_hex};
use crate::files::write_atomic;
use crate::romm::models::SaveAsset;

/// The core a game runs under on this device: what names the slots it fills in a snapshot's bank.
///
/// A bank is one core's. Which core a state was made by decides whether it loads anywhere else, so
/// a snapshot keys its slots under the core's own tag and a game run under another core reads its
/// own slots rather than these.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Core {
    /// Its id, `swanstation` — the library's file name, the spelling RomM's web player and its
    /// streams use too. None when the launch does not say.
    id: Option<String>,
}

impl Core {
    /// The core `id`, as `install` knows it.
    pub fn of(id: Option<&str>, _install: &Install) -> Self {
        Core { id: id.map(str::to_string) }
    }

    /// What a bank's slots are filed under: the core, or RetroArch when it is not known.
    pub fn tag(&self) -> &str {
        self.id.as_deref().unwrap_or("retroarch")
    }
}

/// One of RetroArch's save state slots for a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Slot {
    /// Slot N: `<rom>.state` for 0, `<rom>.stateN` past it.
    Number(u32),
    /// `<rom>.state.auto`: what "save state on close" writes, and "load state on start" reads.
    Auto,
}

impl Slot {
    /// The slot `name` is, of the game whose content stem is `stem` — `<stem>.state`, `<stem>.stateN`,
    /// `<stem>.state.auto` — if it is one. Not a thumbnail beside one, nor a `.state0` or `.state07`,
    /// which RetroArch never writes.
    pub fn of_file(name: &str, stem: &str) -> Option<Slot> {
        let rest = name.strip_prefix(stem)?.to_lowercase();
        match rest.strip_prefix(".state")? {
            "" => Some(Slot::Number(0)),
            ".auto" => Some(Slot::Auto),
            digits => digits.parse::<u32>().ok().filter(|n| *n > 0 && n.to_string() == digits).map(Slot::Number),
        }
    }

    /// The file RetroArch keeps it in.
    pub fn file(self, stem: &str) -> String {
        match self {
            Slot::Number(0) => format!("{stem}.state"),
            Slot::Number(n) => format!("{stem}.state{n}"),
            Slot::Auto => format!("{stem}.state.auto"),
        }
    }

    /// How a sentence names it: `slot 3`, `the auto slot`.
    pub fn in_words(self) -> String {
        match self {
            Slot::Number(n) => format!("slot {n}"),
            Slot::Auto => "the auto slot".into(),
        }
    }

    /// The slot as RetroArch's menu numbers it: its number, or `auto`.
    pub fn number(self) -> String {
        match self {
            Slot::Number(n) => n.to_string(),
            Slot::Auto => "auto".into(),
        }
    }
}

/// Where RetroArch keeps a state file's thumbnail: beside it, `.png` appended.
pub(super) fn thumbnail(state: &Path) -> PathBuf {
    let mut name = state.file_name().unwrap_or_default().to_os_string();
    name.push(".png");
    state.with_file_name(name)
}

/// Where a pulled state's picture goes for its emulator to show: RetroArch's [`thumbnail`] beside a
/// `.state`, and PPSSPP's `<stem>.jpg` beside a `.ppst`. PPSSPP tells a PNG from a JPEG by its
/// content, so RomM's picture is written as it comes, whichever it is. None for an emulator that
/// reads no picture beside its state: there it would only be a stray file.
fn picture_beside(state: &Path) -> Option<PathBuf> {
    let name = file_name(state);
    if name.contains(".state") {
        Some(thumbnail(state))
    } else if name.ends_with(".ppst") {
        Some(state.with_extension("jpg"))
    } else {
        None
    }
}

/// The biggest picture read out of a state: PCSX2's is a few hundred KB.
const MOST_PICTURE: u64 = 16 << 20;

/// The picture an emulator took with `state`, and its extension: PCSX2's `Screenshot.png` inside the
/// `.p2s`, which is a zip, PPSSPP's `.jpg` beside the `.ppst`, DuckStation's in the `.sav`'s own
/// header ([`duckstation_picture`]), and otherwise RetroArch's [`thumbnail`]. Sent with every upload:
/// without one RomM keeps the slot's old picture, and a state that synced looks as if it had not.
fn picture(state: &Path) -> Option<(Vec<u8>, &'static str)> {
    let name = file_name(state);
    if name.ends_with(".sav") {
        return duckstation_picture(&fs::read(state).ok()?).map(|png| (png, "png"));
    }
    if name.ends_with(".p2s") {
        let mut zip = zip::ZipArchive::new(fs::File::open(state).ok()?).ok()?;
        let entry = zip.by_name("Screenshot.png").ok()?;
        let mut png = Vec::new();
        entry.take(MOST_PICTURE).read_to_end(&mut png).ok()?;
        return Some((png, "png"));
    }
    if name.ends_with(".ppst") {
        return fs::read(state.with_extension("jpg")).ok().map(|jpg| (jpg, "jpg"));
    }
    fs::read(thumbnail(state)).ok().map(|png| (png, "png"))
}

/// `DUCC`, which a DuckStation state starts with.
const DUCKSTATION_MAGIC: u32 = 0x4343_5544;

/// The first version whose header says how its picture is compressed. Before it, the picture is
/// stored raw, and the field is unused.
const DUCKSTATION_COMPRESSED_PICTURE: u32 = 69;

/// DuckStation's picture in `state`, a PNG. DuckStation stores it as raw RGBA pixels after its header
/// (`SAVE_STATE_HEADER` in its `save_state_version.h`): little-endian `u32`s for its magic and
/// version, then the title (128 bytes) and serial (32), then the media path's length, offset and
/// subimage, then the picture's compression, width, height, stored size and offset. Compressed with
/// zstd by default, or with zlib. A state compressed with XZ, or anything unexpected, gives none.
fn duckstation_picture(state: &[u8]) -> Option<Vec<u8>> {
    let word = |at: usize| state.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    // The fields after the title and serial.
    let field = |n: usize| word(8 + 128 + 32 + 4 * n);
    if word(0)? != DUCKSTATION_MAGIC {
        return None;
    }
    let (width, height) = (field(4)?, field(5)?);
    if width == 0 || height == 0 || width >= 32768 || height >= 32768 {
        return None;
    }
    let raw = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    if raw as u64 > MOST_PICTURE * 4 {
        return None;
    }
    let (compression, stored) =
        if word(4)? >= DUCKSTATION_COMPRESSED_PICTURE { (field(3)?, field(6)? as usize) } else { (0, raw) };
    let offset = field(7)? as usize;
    let stored = state.get(offset..offset.checked_add(stored)?)?;
    let mut pixels = Vec::with_capacity(raw);
    let limit = raw as u64 + 1;
    match compression {
        0 => pixels.extend_from_slice(stored),
        1 => {
            flate2::read::ZlibDecoder::new(stored).take(limit).read_to_end(&mut pixels).ok()?;
        }
        2 => {
            ruzstd::decoding::StreamingDecoder::new(stored).ok()?.take(limit).read_to_end(&mut pixels).ok()?;
        }
        _ => return None,
    }
    if pixels.len() != raw {
        return None;
    }
    // Its alpha is not meant to be seen through.
    let rgb = image::DynamicImage::ImageRgba8(image::RgbaImage::from_raw(width, height, pixels)?).into_rgb8();
    let mut png = std::io::Cursor::new(Vec::new());
    rgb.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

/// Whether `name` is a save state RetroArch keeps for the content `stem`: one of its [`Slot`]s.
///
/// What tells a changed file in the state folder from another game's — see [`super::sweep`].
pub(super) fn is_slot_of(name: &str, stem: &str) -> bool {
    Slot::of_file(name, stem).is_some()
}

/// Whether RomM's `remote` is still the version `agreed` records. A state sent up again keeps its
/// id, so its time is what says it moved — to the second, since RomM answers an upload to the
/// microsecond and keeps the whole seconds of it. An entry from before the time was kept goes by the
/// id alone.
fn same_version(agreed: &Entry, remote: &SaveAsset) -> bool {
    let second = |t: Option<&str>| {
        let t = t.and_then(crate::timestamps::parse_timestamp)?;
        Some(t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs()))
    };
    agreed.save_id == remote.id
        && match (second(agreed.synced_at.as_deref()), second(remote.updated_at.as_deref())) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
}

/// The game's slots on this device that hold a state, with when RetroArch wrote each, in slot order.
pub fn on_disk(dir: &Path, stem: &str) -> Vec<(Slot, SystemTime)> {
    let mut found: Vec<(Slot, SystemTime)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let slot = Slot::of_file(&entry.file_name().to_string_lossy(), stem)?;
            let meta = fs::metadata(entry.path()).ok().filter(|m| m.is_file() && m.len() > 0)?;
            Some((slot, meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
        })
        .collect();
    found.sort();
    found
}

/// The slot a snapshot bank calls `name` — [`Slot::number`] read back.
pub fn slot_named(name: &str) -> Option<Slot> {
    if name.eq_ignore_ascii_case("auto") {
        return Some(Slot::Auto);
    }
    // As written, so `03` and `+3` are not slot 3 under another spelling.
    name.parse::<u32>().ok().filter(|n| n.to_string() == name).map(Slot::Number)
}

/// One of this device's states, as the snapshot bank names it.
#[derive(Debug, Clone)]
pub struct Held {
    pub path: PathBuf,
    /// RomM's content hash of the file: a state travels raw, so this is its MD5.
    pub hash: String,
}

/// Every slot of the game whose stem is `stem` that holds a state in `dir`, hashed, by the name the
/// bank gives it.
///
/// A state travels raw — no zip, no unit — so RomM's content hash of one is the MD5 of the file.
pub fn bank_here(dir: &Path, stem: &str) -> std::collections::BTreeMap<String, Held> {
    on_disk(dir, stem)
        .into_iter()
        .filter_map(|(slot, _)| {
            let path = dir.join(slot.file(stem));
            let bytes = fs::read(&path).ok()?;
            Some((slot.number(), Held { hash: md5_hex(&bytes), path }))
        })
        .collect()
}

/// One slot, as a sync of it sees it: the file here, and the state on RomM it is paired with.
struct Pair<'s> {
    /// The file the index is keyed by, and the one a pull writes.
    key: PathBuf,
    /// The same file when it holds a state.
    live: Option<PathBuf>,
    /// The name it goes up under.
    upload_as: String,
    remote: Option<&'s SaveAsset>,
}

impl Run<'_> {
    /// One state file that is a save of its own — a standalone emulator's slot, uploaded under its
    /// own name every time. See [`super::standalone`].
    pub(super) async fn state_file(&mut self, path: PathBuf, remote: Option<&SaveAsset>, rom_id: i64, emulator: &str) {
        let live = fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0).then(|| path.clone());
        let pair = Pair { upload_as: file_name(&path), key: path, live, remote };
        self.state(pair, rom_id, emulator, &[]).await;
    }

    /// Sync one slot. `held` is what slots of this game's agreed on with RomM states of this app's
    /// old history — content RomM has already, which a slot holding it as it is does not send again.
    async fn state(&mut self, pair: Pair<'_>, rom_id: i64, emulator: &str, held: &[Entry]) {
        let name = file_name(&pair.key);
        let agreed = self.index.agreed(&pair.key, rom_id, self.stamp.as_ref()).cloned();
        let Some(live) = pair.live.clone() else {
            match pair.remote {
                // Deleted here since the two last agreed. RomM's stays, and stays there, unless it
                // changes: then it is another state, which comes down as one would to a fresh device.
                Some(remote) if agreed.as_ref().is_some_and(|e| same_version(e, remote)) => {}
                Some(remote) => self.pull_state(&pair, rom_id, remote, &name, None).await,
                None => {}
            }
            return;
        };
        let bytes = match fs::read(&live) {
            Ok(bytes) => bytes,
            Err(e) => return self.report.fail(Some(rom_id), &name, true, e),
        };
        let hash = md5_hex(&bytes);
        let local_changed = agreed.as_ref().is_none_or(|e| e.hash != hash);
        let server_changed = pair.remote.is_some_and(|r| agreed.as_ref().is_none_or(|e| !same_version(e, r)));
        match (local_changed, server_changed, pair.remote) {
            (false, false, _) => {
                self.reaffirm(&pair.key, rom_id);
                self.report.agreed(Some(rom_id), &name, true);
            }
            (true, false, remote) => {
                // A slot new to the index that holds one of the old history's states as it came: RomM
                // has it, and this slot sends its own up the next time it changes.
                if agreed.is_none()
                    && remote.is_none()
                    && let Some(old) = held.iter().find(|e| e.hash == hash)
                {
                    if self.remember_state(&pair.key, rom_id, hash, old.save_id, old.synced_at.clone(), &name) {
                        self.report.agreed(Some(rom_id), &name, true);
                    }
                    return;
                }
                self.push_state(&pair, rom_id, emulator, bytes, hash, &name).await;
            }
            (false, true, Some(remote)) => self.pull_state(&pair, rom_id, remote, &name, Some(&hash)).await,
            (true, true, Some(remote)) => {
                let Some(theirs) = self.download_state(remote, rom_id, &name).await else { return };
                if md5_hex(&theirs) == hash {
                    if self.remember_state(&pair.key, rom_id, hash, remote.id, remote.updated_at.clone(), &name) {
                        self.report.agreed(Some(rom_id), &name, true);
                    }
                    return;
                }
                let local_time = fs::metadata(&live).and_then(|m| m.modified()).ok();
                let remote_time = remote.updated_at.as_deref().and_then(crate::timestamps::parse_timestamp);
                if super::choose(&name, local_time, remote_time, bytes.len() as u64).await == super::Choice::Remote {
                    let Some(kept) = self.back_up(&live, &bytes, &name) else { return };
                    if self.write_state(&pair, rom_id, remote, &theirs, &name) {
                        let said = format!("{name}: kept RomM's state; this device's is at {}", kept.display());
                        self.report.settled(Some(rom_id), &name, true, false, Some(kept), said);
                    }
                } else if remote.file_name.eq_ignore_ascii_case(&pair.upload_as) {
                    // The push replaces RomM's where it is, so its copy is kept here first.
                    let Some(kept) = self.back_up(&live, &theirs, &name) else { return };
                    if self.push_state(&pair, rom_id, emulator, bytes, hash, &name).await {
                        let said = format!("{name}: kept this device's state; RomM's is at {}", kept.display());
                        self.report.settled(Some(rom_id), &name, true, true, None, said);
                    }
                } else if self.push_state(&pair, rom_id, emulator, bytes, hash, &name).await {
                    self.report.settled(Some(rom_id), &name, true, true, None, format!("{name}: kept this device's state; RomM keeps the other"));
                }
            }
            (_, true, None) => unreachable!("a server change with no server state"),
        }
    }

    /// Send a slot up under its name, answering whether it went.
    #[allow(clippy::too_many_arguments)]
    async fn push_state(&mut self, pair: &Pair<'_>, rom_id: i64, emulator: &str, bytes: Vec<u8>, hash: String, name: &str) -> bool {
        // RetroArch writes the thumbnail beside whichever file it saved: `.state.png`, `.state.auto.png`.
        let shot = pair.live.as_ref().and_then(|live| picture(live));
        // RetroArch's own state with none beside it: its state pictures are off.
        let pictureless = shot.is_none() && pair.live.as_ref().is_some_and(|live| file_name(live).contains(".state"));
        let created = match self.client.upload_state(self.connection, rom_id, emulator, &pair.upload_as, bytes, shot).await {
            Ok(created) => created,
            Err(e) => {
                self.report.fail(Some(rom_id), name, true, describe(&e));
                return false;
            }
        };
        if pictureless {
            self.report.pictureless += 1;
        }
        if self.remember_state(&pair.key, rom_id, hash, created.id, created.updated_at.clone(), name) {
            self.report.up(Some(rom_id), name, true);
            return true;
        }
        false
    }

    /// Bring RomM's state for a slot down into it. `here` is the hash of what the slot holds, when it
    /// holds something: the same content come back under a newer time — sent up again elsewhere — is
    /// agreed on, and not written over itself.
    async fn pull_state(&mut self, pair: &Pair<'_>, rom_id: i64, remote: &SaveAsset, name: &str, here: Option<&str>) {
        let Some(bytes) = self.download_state(remote, rom_id, name).await else { return };
        let hash = md5_hex(&bytes);
        if here == Some(hash.as_str()) {
            if self.remember_state(&pair.key, rom_id, hash, remote.id, remote.updated_at.clone(), name) {
                self.report.agreed(Some(rom_id), name, true);
            }
            return;
        }
        if self.write_state(pair, rom_id, remote, &bytes, name) {
            self.report.down(Some(rom_id), name, true);
            self.pull_thumbnail(&pair.key, remote).await;
        }
    }

    async fn download_state(&mut self, remote: &SaveAsset, rom_id: i64, name: &str) -> Option<Vec<u8>> {
        match self.client.download_state(self.connection, remote).await {
            Ok(bytes) => Some(bytes),
            Err(e) => {
                self.report.fail(Some(rom_id), name, true, describe(&e));
                None
            }
        }
    }

    /// `remote`'s content into the slot, dated as RomM dates it.
    fn write_state(&mut self, pair: &Pair<'_>, rom_id: i64, remote: &SaveAsset, bytes: &[u8], name: &str) -> bool {
        if let Err(e) = write_atomic(&pair.key, bytes) {
            self.report.fail(Some(rom_id), name, true, e);
            return false;
        }
        if let Some(time) = remote.updated_at.as_deref().and_then(crate::timestamps::parse_timestamp)
            && let Ok(file) = fs::File::options().write(true).open(&pair.key)
        {
            let _ = file.set_modified(time);
        }
        self.report.written.push(pair.key.clone());
        self.remember_state(&pair.key, rom_id, md5_hex(bytes), remote.id, remote.updated_at.clone(), name)
    }

    /// The state's thumbnail from RomM, beside the slot file, where RetroArch's menu shows it. A
    /// thumbnail is not progress: one that fails is skipped without a word.
    async fn pull_thumbnail(&mut self, key: &Path, remote: &SaveAsset) {
        let Some(shot) = picture_beside(key) else { return };
        let Some(path) = remote.screenshot.as_ref().and_then(|s| s.download_path.as_deref()).filter(|p| !p.trim().is_empty()) else {
            // PPSSPP would go on showing the replaced state's picture over this one.
            if file_name(key).ends_with(".ppst") && fs::remove_file(&shot).is_ok() {
                self.report.written.push(shot);
            }
            return;
        };
        let host = self.connection.host.trim_end_matches('/');
        let url = if path.starts_with("http") { path.to_string() } else { format!("{host}/{}", path.trim_start_matches('/')) };
        if let Ok(bytes) = self.client.fetch_asset(self.connection, &url).await
            && write_atomic(&shot, &bytes).is_ok()
        {
            // The watcher sees the state folder, and `<state>.png` holds `.state` in its name:
            // left unsaid, a thumbnail this sync fetched would read back as a state to sync.
            self.report.written.push(shot);
        }
    }

    /// The slot and RomM agree on `hash`, RomM's state `save_id` as it was at `synced_at`.
    fn remember_state(&mut self, key: &Path, rom_id: i64, hash: String, save_id: i64, synced_at: Option<String>, name: &str) -> bool {
        let device = self.connection.device_id.clone();
        match self.index.set(key, Entry { rom_id, hash, save_id, synced_at, stamp: self.stamp.clone(), device, ..Default::default() }) {
            Ok(()) => true,
            Err(e) => {
                self.report.fail(Some(rom_id), name, true, format!("synced, but could not record it ({e})"));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::config::Connection;
    use crate::romm::RommClient;
    use crate::testing::stub_server;

    #[test]
    fn a_slot_is_named_for_the_file_retroarch_writes_it_to_and_read_back_from_it() {
        let stem = "Golden Tactics (USA)";
        for (file, slot) in [("state", Slot::Number(0)), ("state3", Slot::Number(3)), ("state120", Slot::Number(120)), ("state.auto", Slot::Auto)] {
            let name = format!("{stem}.{file}");
            assert_eq!(Slot::of_file(&name, stem), Some(slot), "{name}");
            assert_eq!(slot.file(stem), name);
            // A bank names a slot as RetroArch's menu numbers it, and reads it back the same.
            assert_eq!(slot_named(&slot.number()), Some(slot), "{name}");
        }
        for not_a_slot in ["state.png", "state3.png", "state.auto.png", "state0", "state07", "srm"] {
            assert_eq!(Slot::of_file(&format!("{stem}.{not_a_slot}"), stem), None, "{not_a_slot}");
        }
        assert!(is_slot_of("Golden Tactics (USA).state7", stem));
        assert!(!is_slot_of("Sunken Harbour (USA).state", stem), "another game's");
        for not_a_name in ["03", "+3", "", "auto "] {
            assert_eq!(slot_named(not_a_name), None, "{not_a_name:?}");
        }
    }

    #[tokio::test]
    async fn a_pulled_ppsspp_state_brings_its_picture_where_ppsspp_shows_it() {
        let dir = std::env::temp_dir().join(format!("deckhand-ppsspp-pull-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let png = b"\x89PNG a picture".to_vec();
        let host = stub_server::start_bytes(vec![
            ("GET /api/raw/assets/states/7.ppst", 200, b"romm's state".to_vec()),
            ("GET /api/screenshots/5/content", 200, png.clone()),
        ])
        .await;
        let conn = Connection { host, token: "t".into(), insecure: false, token_id: None, token_name: None, device_id: None };
        let client = RommClient::new().unwrap();
        let remote = |screenshot: serde_json::Value| -> SaveAsset {
            serde_json::from_value(serde_json::json!({
                "id": 7, "rom_id": 1, "file_name": "ULUS99999_1.00_0.ppst", "emulator": "ppsspp",
                "updated_at": "2026-07-01T10:00:00Z", "download_path": "/api/raw/assets/states/7.ppst",
                "screenshot": screenshot,
            }))
            .unwrap()
        };
        let state = dir.join("ULUS99999_1.00_0.ppst");
        let jpg = dir.join("ULUS99999_1.00_0.jpg");

        let with = remote(serde_json::json!({ "download_path": "/api/screenshots/5/content" }));
        let mut run = Run::with_index(&client, &conn, &dir.join("store"), dir.clone(), "state-index.json");
        run.state_file(state.clone(), Some(&with), 1, "ppsspp").await;
        assert_eq!(run.report.pulled.len(), 1, "{:?}", run.report);
        assert_eq!(fs::read(&state).unwrap(), b"romm's state");
        assert_eq!(fs::read(&jpg).unwrap(), png, "PPSSPP's name, RomM's picture as it came");
        assert!(!dir.join("ULUS99999_1.00_0.ppst.png").exists(), "and no stray one");

        // A state with no picture on RomM does not keep the one it replaced.
        fs::remove_file(&state).unwrap();
        let without = remote(serde_json::Value::Null);
        let mut run = Run::with_index(&client, &conn, &dir.join("store2"), dir.clone(), "state-index.json");
        run.state_file(state.clone(), Some(&without), 1, "ppsspp").await;
        assert_eq!(run.report.pulled.len(), 1, "{:?}", run.report);
        assert!(!jpg.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pulled_states_picture_goes_where_its_emulator_reads_one() {
        let dir = Path::new("/states");
        assert_eq!(picture_beside(&dir.join("Game.state")), Some(dir.join("Game.state.png")));
        assert_eq!(picture_beside(&dir.join("Game.state3")), Some(dir.join("Game.state3.png")));
        assert_eq!(picture_beside(&dir.join("ULUS99999_1.00_0.ppst")), Some(dir.join("ULUS99999_1.00_0.jpg")));
        assert_eq!(picture_beside(&dir.join("SLUS-99999 (0000ABCD).01.p2s")), None, "PCSX2's is inside the state");
        assert_eq!(picture_beside(&dir.join("SCUS-99999_1.sav")), None, "and DuckStation's");
        assert_eq!(picture_beside(&dir.join("GQQZ01.s01")), None, "Dolphin reads none");
    }

    /// A DuckStation state of `version` whose picture is `width` by `height`, stored as `stored`
    /// under `compression`, followed by a little state data.
    fn duckstation_state(version: u32, compression: u32, width: u32, height: u32, stored: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(DUCKSTATION_MAGIC.to_le_bytes());
        b.extend(version.to_le_bytes());
        b.extend([0u8; 128 + 32]);
        let header = b.len() + 12 * 4;
        let data = header + stored.len();
        for field in [0, 0, 0, compression, width, height, stored.len() as u32, header as u32, 0, 4, 4, data as u32] {
            b.extend(field.to_le_bytes());
        }
        b.extend(stored);
        b.extend(b"data");
        b
    }

    #[test]
    fn a_state_goes_up_with_the_picture_its_emulator_took() {
        let dir = std::env::temp_dir().join(format!("deckhand-state-pictures-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // PCSX2's, inside the state.
        let p2s = dir.join("SLUS-29464 (399A49CA).01.p2s");
        let mut zip = zip::ZipWriter::new(fs::File::create(&p2s).unwrap());
        let stored = zip::write::SimpleFileOptions::default();
        zip.start_file("eeMemory.bin", stored).unwrap();
        std::io::Write::write_all(&mut zip, b"memory").unwrap();
        zip.start_file("Screenshot.png", stored).unwrap();
        std::io::Write::write_all(&mut zip, b"pcsx2 png").unwrap();
        zip.finish().unwrap();
        assert_eq!(picture(&p2s), Some((b"pcsx2 png".to_vec(), "png")));

        // PPSSPP's, beside it under the same stem.
        let ppst = dir.join("ULUS01234_2.00_0.ppst");
        fs::write(&ppst, b"state").unwrap();
        fs::write(dir.join("ULUS01234_2.00_0.jpg"), b"ppsspp jpg").unwrap();
        assert_eq!(picture(&ppst), Some((b"ppsspp jpg".to_vec(), "jpg")));

        // RetroArch's, beside it with `.png` appended.
        let state = dir.join("Golden Tactics (USA).state1");
        fs::write(&state, b"state").unwrap();
        assert_eq!(picture(&state), None, "no thumbnail, no picture");
        fs::write(dir.join("Golden Tactics (USA).state1.png"), b"retroarch png").unwrap();
        assert_eq!(picture(&state), Some((b"retroarch png".to_vec(), "png")));

        // DuckStation's, raw or compressed in its own header, as a PNG.
        let pixels: Vec<u8> = (0..2 * 3).flat_map(|i| [i as u8 * 40, 200, 10, 0]).collect();
        let deflated = {
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            std::io::Write::write_all(&mut z, &pixels).unwrap();
            z.finish().unwrap()
        };
        let zstd = ruzstd::encoding::compress_to_vec(&pixels[..], ruzstd::encoding::CompressionLevel::Fastest);
        for (version, compression, stored) in [(66, 7, &pixels), (88, 0, &pixels), (88, 1, &deflated), (88, 2, &zstd)] {
            let sav = dir.join("SCUS-91284_1.sav");
            fs::write(&sav, duckstation_state(version, compression, 2, 3, stored)).unwrap();
            let (png, ext) = picture(&sav).unwrap_or_else(|| panic!("version {version}, compression {compression}"));
            assert_eq!(ext, "png");
            let shown = image::load_from_memory(&png).unwrap().into_rgba8();
            assert_eq!((shown.width(), shown.height()), (2, 3));
            assert_eq!(shown.get_pixel(1, 0).0, [40, 200, 10, 255], "opaque, whatever its alpha said");
        }
        let xz = dir.join("SCUS-91284_2.sav");
        fs::write(&xz, duckstation_state(88, 3, 2, 3, &pixels)).unwrap();
        assert_eq!(picture(&xz), None, "XZ is not read");
        let short = duckstation_state(88, 0, 2, 3, &pixels);
        assert_eq!(duckstation_picture(&short[..short.len() - b"data".len() - 1]), None, "a cut-off picture");
        assert_eq!(duckstation_picture(&duckstation_state(88, 0, 3, 3, &pixels)), None, "fewer pixels than its size");

        // A state that is no zip, or holds no picture, goes up without one.
        let bare = dir.join("SLUS-29464 (399A49CA).02.p2s");
        fs::write(&bare, b"not a zip").unwrap();
        assert_eq!(picture(&bare), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
