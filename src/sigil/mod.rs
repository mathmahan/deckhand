//! argosy-sigil, RomM's own library for emulator saves, as this app calls it.
//!
//! Sigil knows, for each emulator, which files in a save folder are one game's: the `.srm` beside a
//! cartridge, the folders a PSP or PS3 game keeps under its disc id, one game's saves on a PS2 memory
//! card or a Dolphin GCI folder every game shares. It reads the game's own id out of its file, a CHD
//! included, so nothing is matched by title. It packs a game's saves into the one *unit* that travels
//! to RomM, hashed the way RomM hashes it, and puts a unit back without touching any other game's
//! saves — the same units RomM's Android app (Argosy) syncs, in the same `autosave` slot.
//!
//! This module is the safe face of the C API in [`ffi`]: an owned [`Identity`], and a [`Request`]
//! that resolves, collects and restores one game's saves. The C never touches the filesystem on its
//! own here — the root is listed, and files opened, written and removed, by this side, through
//! callbacks that refuse any path leaving the save root.
//!
//! Sigil *syncs* some systems — PlayStation, the Nintendo consoles with ids, Saturn, Dreamcast, the
//! Game Boys, N64, DS and Sega's cartridges — building and unpacking their units itself. The rest it
//! only *locates*: it names a game's files, and the client packs them by the unit's shape, one file
//! as it is or a zip of them, as its docs lay out. [`Request::collect`] and [`Request::restore`] do
//! that here when sigil has no sync for a system, so every system goes through the same two calls.
//!
//! Every call is synchronous and does file I/O: call from a blocking context.

mod ffi;

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::fs;
use std::os::raw::{c_char, c_int, c_void};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// What sigil said no with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub code: i32,
    pub message: String,
    /// The file, save or member at fault, when sigil names one.
    pub problem: Option<String>,
}

impl Error {
    fn new(code: c_int, problem: Option<String>) -> Self {
        Error { code, message: strerror(code), problem: problem.filter(|p| !p.is_empty()) }
    }

    /// sigil found none of what it was asked for — from [`Request::restore`], a unit that holds no
    /// save of this game.
    pub fn is_not_found(&self) -> bool {
        self.code == ffi::SIGIL_ERR_NOT_FOUND
    }

    /// A save that does not fit on the card or volume it goes on.
    pub fn is_no_space(&self) -> bool {
        self.code == ffi::SIGIL_ERR_NO_SPACE
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.problem {
            Some(problem) => write!(f, "{} ({})", self.message, problem.lines().next().unwrap_or(problem)),
            None => f.write_str(&self.message),
        }
    }
}

fn strerror(code: c_int) -> String {
    // SAFETY: sigil returns a pointer to a static string for any code.
    unsafe { text_at(ffi::sigil_strerror(code)) }
}

/// The library's version, as it reports it.
#[cfg(test)]
pub fn version() -> String {
    // SAFETY: a static string.
    unsafe { text_at(ffi::sigil_version()) }
}

/// A game as sigil read it out of its file: its id, the name its saves go by, and the cart facts
/// that change what a save holds.
#[derive(Clone, Copy)]
pub struct Identity(ffi::sigil_result);

impl Identity {
    /// The game's id — `SLUS-29464`, `ULUS01234`. Empty for a cartridge sigil reads only facts from.
    pub fn title_id(&self) -> String {
        text(&self.0.title_id)
    }

    /// The name its saves go by on disk — PCSX2's `BASLUS-29464`, PPSSPP's `ULUS01234`.
    pub fn save_id(&self) -> String {
        text(&self.0.save_id)
    }

    /// The platform sigil took it for, by its slug.
    pub fn platform(&self) -> String {
        // SAFETY: a static string for any value.
        unsafe { text_at(ffi::sigil_platform_to_slug(self.0.platform)) }
    }

    /// A made-up identity, for tests that have no game file to read one from.
    #[cfg(test)]
    pub fn made_up(platform: &str, title_id: &str, save_id: &str, usage: i32) -> Identity {
        let slug = CString::new(platform).unwrap();
        // SAFETY: an all-zero sigil_result is a valid empty one; the fields are filled below.
        let mut raw: ffi::sigil_result = unsafe { std::mem::zeroed() };
        raw.struct_version = ffi::SIGIL_RESULT_V4;
        // SAFETY: a NUL-terminated string.
        raw.platform = unsafe { ffi::sigil_platform_from_slug(slug.as_ptr()) };
        fill(&mut raw.title_id, title_id);
        fill(&mut raw.raw_serial, title_id);
        fill(&mut raw.save_id, save_id);
        raw.source = ffi::SIGIL_SOURCE_BINARY;
        raw.usage = usage;
        Identity(raw)
    }
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Identity")
            .field("platform", &self.platform())
            .field("title_id", &self.title_id())
            .field("save_id", &self.save_id())
            .finish()
    }
}

/// The game in `path`, read for `platform` (a sigil slug — see [`platform_of`]) when that is known.
///
/// Remembered for as long as the file is unchanged, so a sync over every game on the device reads
/// each disc once a session, not once a sync.
pub fn identify(path: &Path, platform: Option<&str>) -> Result<Identity, Error> {
    identify_with(path, platform, None)
}

/// [`identify`], with the user's Switch keys at `keys`: an NSP or XCI is encrypted, and without its
/// `prod.keys` only an id in the file's name says which game it is.
pub fn identify_with(path: &Path, platform: Option<&str>, keys: Option<&Path>) -> Result<Identity, Error> {
    type Key = (PathBuf, Option<String>, u64, Option<SystemTime>, Option<PathBuf>);
    static SEEN: OnceLock<Mutex<HashMap<Key, Result<Identity, Error>>>> = OnceLock::new();
    let meta = fs::metadata(path).map_err(|e| Error { code: -2, message: e.to_string(), problem: Some(path.display().to_string()) })?;
    let key: Key = (path.to_path_buf(), platform.map(str::to_string), meta.len(), meta.modified().ok(), keys.map(Path::to_path_buf));
    let seen = SEEN.get_or_init(Default::default);
    if let Some(known) = seen.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return known.clone();
    }
    let found = extract(path, platform, keys);
    seen.lock().unwrap_or_else(|e| e.into_inner()).insert(key, found.clone());
    found
}

fn extract(path: &Path, platform: Option<&str>, keys: Option<&Path>) -> Result<Identity, Error> {
    let file = c_path(path)?;
    let hint = match platform {
        Some(slug) => {
            let slug = CString::new(slug).unwrap_or_default();
            // SAFETY: a NUL-terminated string.
            unsafe { ffi::sigil_platform_from_slug(slug.as_ptr()) }
        }
        None => ffi::SIGIL_PLATFORM_AUTO,
    };
    let keys = keys.map(c_path).transpose()?;
    let support = keys.as_ref().map(|keys| ffi::sigil_support {
        struct_version: ffi::SIGIL_SUPPORT_V1,
        switch_header_key: std::ptr::null(),
        switch_prod_keys_path: keys.as_ptr(),
        switch_prod_keys_text: std::ptr::null(),
        switch_prod_keys_text_len: 0,
    });
    // Without keys, no options: sigil's defaults, which take an id from the file's name as well.
    let options = support.as_ref().map(|support| ffi::sigil_options {
        struct_version: ffi::SIGIL_OPTIONS_V1,
        support,
        flags: ffi::SIGIL_FLAG_FILENAME_FALLBACK,
    });
    // SAFETY: zeroed is a valid empty result, which sigil fills in.
    let mut out: ffi::sigil_result = unsafe { std::mem::zeroed() };
    out.struct_version = ffi::SIGIL_RESULT_V4;
    let opts = options.as_ref().map_or(std::ptr::null(), |o| o as *const ffi::sigil_options);
    // SAFETY: a valid path, options that point into `keys` and `support` (alive past the call) or
    // none, and a result to write into.
    let rc = unsafe { ffi::sigil_extract_from_path(file.as_ptr(), hint, opts, &mut out) };
    if rc != ffi::SIGIL_OK {
        return Err(Error::new(rc, Some(path.display().to_string())));
    }
    Ok(Identity(out))
}

/// The sigil platform slug for one of ES-DE's systems — the folder names this app files games
/// under. None for a system sigil has no platform of its own for, whose saves its default layout
/// covers from the content file's name alone.
pub fn platform_of(system: &str) -> Option<&'static str> {
    Some(match system.to_ascii_lowercase().as_str() {
        "psx" => "psx",
        "ps2" => "ps2",
        "ps3" => "ps3",
        "psp" => "psp",
        "psvita" => "psvita",
        "gb" => "gb",
        "gbc" => "gbc",
        "gba" => "gba",
        "nds" => "nds",
        "snes" | "sfc" | "snesna" => "snes",
        "n64" => "n64",
        "gc" => "gamecube",
        "wii" => "wii",
        "wiiu" => "wiiu",
        "n3ds" => "3ds",
        "switch" => "switch",
        "dreamcast" => "dreamcast",
        "saturn" | "saturnjp" => "saturn",
        "segacd" | "megacd" | "megacdjp" => "segacd",
        "genesis" | "megadrive" | "megadrivejp" => "genesis",
        "sega32" | "sega32x" | "sega32xjp" | "sega32xna" => "32x",
        "mastersystem" | "mark3" => "sms",
        "gamegear" => "gamegear",
        "fds" => "fds",
        "xbox" => "xbox",
        "xbox360" => "xbox360",
        _ => return None,
    })
}

/// How a unit holds a game's saves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Nothing there.
    None,
    /// One file, as it is on disk.
    Single,
    /// Several files, zipped flat.
    Multi,
    /// The game's save folders, zipped.
    Folder,
}

impl Shape {
    fn from_c(shape: c_int) -> Shape {
        match shape {
            ffi::SIGIL_SAVE_SHAPE_SINGLE => Shape::Single,
            ffi::SIGIL_SAVE_SHAPE_MULTI => Shape::Multi,
            ffi::SIGIL_SAVE_SHAPE_FOLDER => Shape::Folder,
            _ => Shape::None,
        }
    }
}

/// One file of a game's saves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Where it is, or would be.
    pub path: PathBuf,
    /// Its name in the unit's zip.
    pub entry: String,
}

/// Which files are a game's saves — see [`Request::resolve`].
#[derive(Debug, Clone)]
pub struct Resolved {
    /// The content's stem for a layout of files, the game's save id for one of folders.
    pub key: String,
    /// The unit's name — empty when nothing of the game's is there to name it after.
    pub artifact: String,
    pub shape: Shape,
    /// The game's files that are there.
    pub members: Vec<Member>,
    /// The ones that are not there yet, where the emulator would write them.
    pub expected: Vec<Member>,
    /// Files every game shares — a memory card, a backup RAM volume — that the game's saves sit on.
    pub shared: Vec<PathBuf>,
}

/// A game's saves, packed — see [`Request::collect`].
#[derive(Debug, Clone)]
pub struct Collected {
    /// The name the unit travels under. Not always [`Resolved::artifact`]: an N64 game's `.srm`
    /// resolves as itself, and is collected as a zip of its save types — or, holding only one, as
    /// that one under its own name, `eeprom`.
    pub artifact: String,
    /// How the unit holds the saves, which is what its bytes are: not always [`Resolved::shape`],
    /// for the same reason. [`Shape::None`] with no unit.
    pub shape: Shape,
    /// The unit, or None when the game has no saves here.
    pub data: Option<Vec<u8>>,
    /// RomM's `content_hash` of the unit.
    pub content_hash: String,
    /// True when sigil has no sync for this system, so the located files were packed under their
    /// own names ([`Request::pack_located`]) rather than collected into sigil's form.
    ///
    /// This is what says whether the unit is RomM's `neutral` form or its `native` one — see
    /// [`crate::sync::neutral`].
    pub located: bool,
}

/// What putting a unit back did — see [`Request::restore`].
#[derive(Debug, Clone, Default)]
pub struct Restored {
    /// Every file written, and every one taken away.
    pub written: Vec<PathBuf>,
    pub removed: Vec<PathBuf>,
}

/// One game's saves, as sigil is asked about them.
#[derive(Debug, Clone)]
pub struct Request {
    /// The emulator: a libretro core's id (`snes9x`, `swanstation`), or a standalone emulator's
    /// layout id (`pcsx2_standalone`).
    pub layout: String,
    /// The sigil platform slug, when the game has one.
    pub platform: Option<String>,
    /// The file the emulator loads, as it loads it — what a save named after the content takes its
    /// name from.
    pub content: PathBuf,
    pub identity: Option<Identity>,
    /// The core options or emulator settings the layout's files depend on — see [`layouts`].
    pub options: Vec<(String, String)>,
    /// The folder the layout's paths are relative to.
    pub root: PathBuf,
    /// The user profile whose saves these are, on an emulator that keeps several.
    pub profile: Option<String>,
    /// Every id the game's saves may carry — each disc of a set.
    pub game_ids: Vec<String>,
}

/// The C side of a [`Request`], alive for as long as the request struct points into it.
struct Prepared {
    layout: CString,
    platform: Option<CString>,
    content: CString,
    identity: Option<ffi::sigil_result>,
    // The strings the pointer arrays point into, kept alive with them.
    _option_text: Vec<(CString, CString)>,
    options: Vec<ffi::sigil_save_option>,
    _listing_text: Vec<CString>,
    listing: Vec<*const c_char>,
    root: CString,
    profile: Option<CString>,
    _game_id_text: Vec<CString>,
    game_ids: Vec<*const c_char>,
    open: Box<PathBuf>,
    /// What a restore cut short left among the listed files — see [`listing`].
    leftovers: Vec<PathBuf>,
}

impl Prepared {
    fn new(request: &Request) -> Result<Prepared, Error> {
        let cstring = |s: &str| CString::new(s).map_err(|_| Error { code: -1, message: format!("{s:?} has a NUL in it"), problem: None });
        let option_text: Vec<(CString, CString)> =
            request.options.iter().map(|(k, v)| Ok((cstring(k)?, cstring(v)?))).collect::<Result<_, Error>>()?;
        let options = option_text.iter().map(|(k, v)| ffi::sigil_save_option { key: k.as_ptr(), value: v.as_ptr() }).collect();
        let Listing { paths, leftovers } = listing(&request.root, &request.layout);
        let listing_text: Vec<CString> = paths.iter().filter_map(|p| CString::new(p.as_str()).ok()).collect();
        let listing = listing_text.iter().map(|p| p.as_ptr()).collect();
        let game_id_text: Vec<CString> = request.game_ids.iter().filter(|id| !id.is_empty()).filter_map(|id| CString::new(id.as_str()).ok()).collect();
        let game_ids = game_id_text.iter().map(|id| id.as_ptr()).collect();
        Ok(Prepared {
            layout: cstring(&request.layout)?,
            platform: request.platform.as_deref().map(cstring).transpose()?,
            content: c_path(&request.content)?,
            identity: request.identity.map(|i| i.0),
            _option_text: option_text,
            options,
            _listing_text: listing_text,
            listing,
            root: c_path(&request.root)?,
            profile: request.profile.as_deref().map(cstring).transpose()?,
            _game_id_text: game_id_text,
            game_ids,
            open: Box::new(request.root.clone()),
            leftovers,
        })
    }

    fn save_request(&self) -> ffi::sigil_save_request {
        ffi::sigil_save_request {
            struct_version: ffi::SIGIL_SAVE_REQUEST_V1,
            layout: self.layout.as_ptr(),
            platform: self.platform.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            content_path: self.content.as_ptr(),
            result: self.identity.as_ref().map_or(std::ptr::null(), |r| r as *const ffi::sigil_result),
            features: 0,
            options: self.options.as_ptr(),
            option_count: self.options.len(),
            listing: self.listing.as_ptr(),
            listing_count: self.listing.len(),
            open: Some(open_member),
            open_ctx: (&*self.open as *const PathBuf).cast_mut().cast::<c_void>(),
            root_path: self.root.as_ptr(),
            profile: self.profile.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            // For standalone mupen64plus, which this app does not sync.
            n64_goodname: std::ptr::null(),
        }
    }

    /// The request for a collect, which writes nothing.
    fn sync_request(&self, state: Option<&[u8]>) -> ffi::sigil_sync_request {
        ffi::sigil_sync_request {
            struct_version: ffi::SIGIL_SYNC_REQUEST_V5,
            save: self.save_request(),
            game_ids: if self.game_ids.is_empty() { std::ptr::null() } else { self.game_ids.as_ptr() },
            game_id_count: self.game_ids.len(),
            state: state.map_or(std::ptr::null(), <[u8]>::as_ptr),
            state_len: state.map_or(0, <[u8]>::len),
            // What to keep is this app's decision, made against RomM before anything is restored —
            // see `sync::channels` — so sigil's own check is not a second veto.
            overwrite_local: 1,
            write: None,
            write_ctx: std::ptr::null_mut(),
            claimed: std::ptr::null(),
            claimed_count: 0,
            remove: None,
            companions: std::ptr::null(),
            companion_count: 0,
            repair: 0,
            // Only an Xbox drive image is written in part, and none is synced here.
            write_at: None,
            write_from: None,
            unit_name: std::ptr::null(),
            rename: None,
            make_dir: None,
        }
    }

    /// The request for a restore through `writer`, of a unit RomM stores as `stored_as`.
    ///
    /// With `rename` given, sigil writes every file beside the one it is for and moves them over
    /// only once each has been read back whole: a restore that fails before then has changed
    /// nothing, where a set of files written one after another could be left half new.
    fn restore_request(&self, writer: &mut Writer, stored_as: Option<&CStr>) -> ffi::sigil_sync_request {
        ffi::sigil_sync_request {
            write: Some(write_member),
            write_ctx: (writer as *mut Writer).cast::<c_void>(),
            remove: Some(remove_member),
            rename: Some(rename_member),
            make_dir: Some(make_member_dir),
            unit_name: stored_as.map_or(std::ptr::null(), CStr::as_ptr),
            ..self.sync_request(None)
        }
    }
}

impl Request {
    /// Which files are the game's saves, and where missing ones would go. Reads names only.
    pub fn resolve(&self) -> Result<Resolved, Error> {
        let prepared = Prepared::new(self)?;
        let mut request = prepared.save_request();
        request.open = None;
        let mut out: *mut ffi::sigil_save_unit = std::ptr::null_mut();
        // SAFETY: the request points into `prepared`, which outlives the call.
        let rc = unsafe { ffi::sigil_save_resolve(&request, &mut out) };
        if rc != ffi::SIGIL_OK {
            // SAFETY: freeing what sigil allocated, or nothing.
            unsafe { ffi::sigil_save_unit_free(out) };
            return Err(Error::new(rc, None));
        }
        // SAFETY: on success `out` is a unit sigil allocated, read here and freed below — or NULL,
        // which sigil never answers a success with, and which is no unit to read.
        let Some(unit) = (unsafe { out.as_ref() }) else {
            return Err(Error { code: -1, message: "sigil resolved no unit".into(), problem: None });
        };
        let member = |m: &ffi::sigil_save_member| Member { path: self.root.join(text(&m.path)), entry: text(&m.entry) };
        // SAFETY: arrays of the counts sigil gave.
        let members = unsafe { slice(unit.members, unit.member_count) }.iter().map(member).collect();
        let expected = unsafe { slice(unit.expected, unit.expected_count) }.iter().map(member).collect();
        let shared = unsafe { slice(unit.unkeyed, unit.unkeyed_count) }.iter().map(|p| self.root.join(text(p))).collect();
        let resolved = Resolved { key: text(&unit.key), artifact: text(&unit.artifact), shape: Shape::from_c(unit.shape), members, expected, shared };
        // SAFETY: the unit sigil allocated, not used after this.
        unsafe { ffi::sigil_save_unit_free(out) };
        Ok(resolved)
    }

    /// The game's saves as the unit that travels to RomM. `state` is what the last call handed back.
    ///
    /// A cartridge's save of nothing but 0xFF is no save: it is how a chip no game has written
    /// reads, which some cores put in a file as soon as the game starts.
    pub fn collect(&self, state: Option<&[u8]>) -> Result<Collected, Error> {
        let prepared = Prepared::new(self)?;
        let request = prepared.sync_request(state);
        let mut out: *mut ffi::sigil_sync_result = std::ptr::null_mut();
        // SAFETY: the request points into `prepared` and `state`, which outlive the call.
        let rc = unsafe { ffi::sigil_collect(&request, &mut out) };
        let result = Outcome::take(out);
        // Either sigil has no sync for the system, or it has and does not know this file for one of
        // its saves. The file goes up as the emulator's own both ways: a copy no other emulator can
        // take is worth more than none.
        if rc == ffi::SIGIL_ERR_UNSUPPORTED_FORMAT {
            return self.pack_located();
        }
        // No saves at all is an empty unit, not a failure: a game never played here.
        if rc == ffi::SIGIL_ERR_NOT_FOUND {
            return Ok(Collected { artifact: result.artifact, shape: Shape::None, data: None, content_hash: String::new(), located: false });
        }
        if rc != ffi::SIGIL_OK {
            return Err(Error::new(rc, Some(result.problem)));
        }
        let shape = if result.data.is_some() { result.shape } else { Shape::None };
        Ok(Collected { artifact: result.artifact, shape, data: result.data, content_hash: result.content_hash, located: false })
    }

    /// Put `unit` — RomM's — in place of the game's saves here, writing only this game's files and
    /// only under the save root: all of them, or on a failure none.
    ///
    /// `stored_as` is the file name RomM keeps it under, which says what the bytes of a unit of one
    /// file cannot: which controller pak or memory unit it was, and for an N64 `.sra` that its words
    /// are in the order emulators keep them in rather than the cartridge's.
    pub fn restore(&self, unit: &[u8], stored_as: Option<&str>) -> Result<Restored, Error> {
        let prepared = Prepared::new(self)?;
        for left in &prepared.leftovers {
            let _ = fs::remove_file(left);
        }
        let name = stored_as.and_then(|name| CString::new(name).ok());
        let mut writer = Writer { root: self.root.clone(), written: Vec::new(), removed: Vec::new(), error: None };
        let request = prepared.restore_request(&mut writer, name.as_deref());
        let mut out: *mut ffi::sigil_sync_result = std::ptr::null_mut();
        // SAFETY: the request points into `prepared`, `name` and `writer`, which outlive the call.
        let rc = unsafe { ffi::sigil_restore(&request, unit.as_ptr(), unit.len(), &mut out) };
        let result = Outcome::take(out);
        if rc == ffi::SIGIL_ERR_UNSUPPORTED_FORMAT
            && writer.written.is_empty()
            && writer.removed.is_empty()
            && (!self.is_synced() || stored_as.is_some_and(|name| self.keeps_its_like(unit, name)))
        {
            return self.unpack_located(unit);
        }
        if rc == ffi::SIGIL_OK {
            return Ok(Restored { written: writer.written, removed: writer.removed });
        }
        Err(match writer.error {
            Some(message) => Error { code: rc, message, problem: None },
            None => Error::new(rc, Some(result.problem)),
        })
    }

    /// Whether sigil syncs this game's system, rather than only locating its files.
    ///
    /// It answers "unsupported" for the one and for a unit it cannot read alike, so it is asked about
    /// a folder with nothing in it, where only the first is left to say.
    fn is_synced(&self) -> bool {
        let Ok(prepared) = Prepared::new(self) else { return false };
        let mut request = prepared.sync_request(None);
        request.save.listing_count = 0;
        let mut out: *mut ffi::sigil_sync_result = std::ptr::null_mut();
        // SAFETY: the request points into `prepared`, which outlives the call, and lists no file.
        let rc = unsafe { ffi::sigil_collect(&request, &mut out) };
        Outcome::take(out);
        rc != ffi::SIGIL_ERR_UNSUPPORTED_FORMAT
    }

    /// Whether `unit`, stored as `name`, is a file of the very kind the emulator keeps here — which
    /// is how [`Request::collect`] sends one sigil does not know for a save, and so what it may be
    /// put back as when sigil does not know it coming down either.
    fn keeps_its_like(&self, unit: &[u8], name: &str) -> bool {
        let kind = |p: &Path| p.extension().map(|e| e.to_ascii_lowercase());
        let Ok(resolved) = self.resolve() else { return false };
        let Some(here) = resolved.members.first().or(resolved.expected.first()) else { return false };
        crate::sync::hash::zip_entries(unit).is_none() && kind(Path::new(name)).is_some_and(|k| Some(k) == kind(&here.path))
    }
}

impl Request {
    /// [`Request::collect`] for a system sigil only locates: the game's files packed by the unit's
    /// shape, hashed as RomM hashes the upload.
    fn pack_located(&self) -> Result<Collected, Error> {
        let resolved = self.resolve()?;
        if resolved.members.is_empty() {
            return Ok(Collected { artifact: resolved.artifact, shape: Shape::None, data: None, content_hash: String::new(), located: true });
        }
        let io = |e: std::io::Error, path: &Path| Error { code: -2, message: format!("can't read {}: {e}", path.display()), problem: None };
        let data = match resolved.shape {
            Shape::Single => {
                let path = &resolved.members[0].path;
                fs::read(path).map_err(|e| io(e, path))?
            }
            _ => {
                let mut set = Vec::with_capacity(resolved.members.len());
                for member in &resolved.members {
                    set.push((member.entry.clone(), fs::read(&member.path).map_err(|e| io(e, &member.path))?));
                }
                zip_of(&set).map_err(|e| Error { code: -2, message: format!("could not zip it ({e})"), problem: None })?
            }
        };
        let content_hash = crate::sync::hash::of_upload(&data);
        Ok(Collected { artifact: resolved.artifact, shape: resolved.shape, data: Some(data), content_hash, located: true })
    }

    /// [`Request::restore`] for a system sigil only locates: each file of `unit` written where the
    /// member it is goes — one file as it is, a zip by its entries' names.
    fn unpack_located(&self, unit: &[u8]) -> Result<Restored, Error> {
        let resolved = self.resolve()?;
        let places: Vec<&Member> = resolved.members.iter().chain(&resolved.expected).collect();
        let fail = |message: String| Error { code: -2, message, problem: None };
        let mut files: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        match crate::sync::hash::zip_entries(unit) {
            // A zip: each entry to the member of that name, or for a folder unit, under the save
            // folders' parent, which every member's path ends in its entry beneath.
            Some(entries) => {
                for (entry, bytes) in entries {
                    let path = match places.iter().find(|m| m.entry.eq_ignore_ascii_case(&entry)) {
                        Some(member) => member.path.clone(),
                        None if resolved.shape == Shape::Folder => {
                            let base = places
                                .iter()
                                .find_map(|m| m.path.to_str()?.strip_suffix(m.entry.as_str()).map(PathBuf::from))
                                .ok_or_else(|| fail(format!("nowhere here takes {entry}")))?;
                            inside(&base, &entry).ok_or_else(|| fail(format!("{entry} would land outside the save folder")))?
                        }
                        None => return Err(fail(format!("nowhere here takes {entry}"))),
                    };
                    files.push((path, bytes));
                }
            }
            None => {
                let member = places.first().ok_or_else(|| fail("the emulator keeps no file for this save".into()))?;
                files.push((member.path.clone(), unit.to_vec()));
            }
        }
        let mut restored = Restored::default();
        for (path, bytes) in files {
            if !path.starts_with(&self.root) {
                return Err(fail(format!("{} is outside the save folder", path.display())));
            }
            crate::files::write_atomic(&path, &bytes).map_err(|e| fail(format!("can't write {}: {e}", path.display())))?;
            restored.written.push(path);
        }
        Ok(restored)
    }
}

/// `set` zipped, each file at the name it is given.
fn zip_of(set: &[(String, Vec<u8>)]) -> zip::result::ZipResult<Vec<u8>> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in set {
        zip.start_file(name.as_str(), options)?;
        zip.write_all(bytes)?;
    }
    Ok(zip.finish()?.into_inner())
}

/// A sync result, copied out of sigil's memory and freed.
struct Outcome {
    artifact: String,
    shape: Shape,
    data: Option<Vec<u8>>,
    content_hash: String,
    problem: String,
}

impl Outcome {
    fn take(out: *mut ffi::sigil_sync_result) -> Outcome {
        if out.is_null() {
            return Outcome { artifact: String::new(), shape: Shape::None, data: None, content_hash: String::new(), problem: String::new() };
        }
        // SAFETY: a result sigil allocated; its arrays are of the lengths it gives.
        let outcome = unsafe {
            let r = &*out;
            Outcome {
                artifact: text(&r.artifact),
                shape: Shape::from_c(r.shape),
                data: (!r.data.is_null()).then(|| slice(r.data, r.len).to_vec()),
                content_hash: text(&r.content_hash),
                problem: text(&r.problem),
            }
        };
        // SAFETY: freed once, not used after.
        unsafe { ffi::sigil_sync_result_free(out) };
        outcome
    }
}

/// Where a restore writes, and what it did.
struct Writer {
    root: PathBuf,
    written: Vec<PathBuf>,
    removed: Vec<PathBuf>,
    /// The first thing that went wrong: what a restore says when it takes back what it had staged
    /// comes after.
    error: Option<String>,
}

impl Writer {
    /// `relative` under the root, or the refusal of a path that leaves it.
    fn place(&mut self, relative: &str) -> Option<PathBuf> {
        let path = inside(&self.root, relative);
        if path.is_none() {
            self.fail(format!("{relative} is outside the save folder"));
        }
        path
    }

    fn fail(&mut self, why: String) -> c_int {
        self.error.get_or_insert(why);
        -1
    }
}

/// Whether `path` is one of sigil's working files — what a restore writes beside a save before
/// moving it over, so never a save itself.
fn is_staged(path: &Path) -> bool {
    path.file_name().is_some_and(|n| is_sigils_own(&n.to_string_lossy()))
}

fn is_sigils_own(name: &str) -> bool {
    name.starts_with(".sigil-") && name.ends_with(".tmp")
}

/// `relative` under `root`, when it stays there: no root, no drive, no `..`.
fn inside(root: &Path, relative: &str) -> Option<PathBuf> {
    let relative = Path::new(relative.trim_end_matches('/'));
    relative.components().all(|c| matches!(c, Component::Normal(_))).then(|| root.join(relative))
}

unsafe extern "C" fn open_member(ctx: *mut c_void, relative: *const c_char) -> *mut ffi::sigil_io {
    // SAFETY: `ctx` is the request's root, alive for the call; `relative` a string sigil gives.
    let (root, relative) = unsafe { (&*ctx.cast::<PathBuf>(), text_at(relative)) };
    let Some(path) = inside(root, &relative) else { return std::ptr::null_mut() };
    match c_path(&path) {
        // SAFETY: a valid path; sigil owns and closes what it opens.
        Ok(path) => unsafe { ffi::sigil_io_open_file(path.as_ptr()) },
        Err(_) => std::ptr::null_mut(),
    }
}

unsafe extern "C" fn write_member(ctx: *mut c_void, relative: *const c_char, data: *const u8, len: usize) -> c_int {
    // SAFETY: `ctx` is the restore's writer, alive and not otherwise borrowed during the call.
    let (writer, relative) = unsafe { (&mut *ctx.cast::<Writer>(), text_at(relative)) };
    let Some(path) = writer.place(&relative) else { return -1 };
    // SAFETY: `len` bytes sigil holds for the call.
    let bytes = unsafe { slice(data, len) };
    if let Err(e) = crate::files::write_atomic(&path, bytes) {
        return writer.fail(format!("can't write {}: {e}", path.display()));
    }
    if !is_staged(&path) {
        writer.written.push(path);
    }
    0
}

unsafe extern "C" fn rename_member(ctx: *mut c_void, from: *const c_char, to: *const c_char) -> c_int {
    // SAFETY: as `write_member`.
    let (writer, from, to) = unsafe { (&mut *ctx.cast::<Writer>(), text_at(from), text_at(to)) };
    let (Some(from), Some(to)) = (writer.place(&from), writer.place(&to)) else { return -1 };
    if let Err(e) = crate::files::move_over(&from, &to) {
        return writer.fail(format!("can't write {}: {e}", to.display()));
    }
    writer.written.push(to);
    0
}

unsafe extern "C" fn make_member_dir(ctx: *mut c_void, relative: *const c_char) -> c_int {
    // SAFETY: as `write_member`.
    let (writer, relative) = unsafe { (&mut *ctx.cast::<Writer>(), text_at(relative)) };
    let Some(path) = writer.place(&relative) else { return -1 };
    match fs::create_dir_all(&path) {
        Ok(()) => 0,
        Err(e) => writer.fail(format!("can't make {}: {e}", path.display())),
    }
}

unsafe extern "C" fn remove_member(ctx: *mut c_void, relative: *const c_char) -> c_int {
    // SAFETY: as `write_member`.
    let (writer, relative) = unsafe { (&mut *ctx.cast::<Writer>(), text_at(relative)) };
    let Some(path) = writer.place(&relative) else { return -1 };
    // A path ending in `/` is a folder sigil emptied first: a dropped PCSX2 save folder.
    let gone = if relative.ends_with('/') { fs::remove_dir(&path) } else { fs::remove_file(&path) };
    match gone {
        Ok(()) => {
            if !is_staged(&path) {
                writer.removed.push(path);
            }
            0
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => writer.fail(format!("can't remove {}: {e}", path.display())),
    }
}

/// What is under a save root, as [`listing`] reads it.
#[derive(Debug, Default)]
struct Listing {
    /// Relative and `/`-separated. One ending in `/` is a folder with nothing in it.
    paths: Vec<String>,
    /// Working files a restore that was cut short — the app killed, the battery flat — left behind.
    leftovers: Vec<PathBuf>,
}

/// The files sigil needs to see under `root` for `layout`: those straight in the root, and
/// everything under the subfolders the layout writes into. Nothing else is walked — an emulator's own
/// folder holds caches and textures that are no save's.
///
/// This app's own working files are left out, and so is a file syncer's conflict copy: either would
/// read as one of the game's saves.
///
/// On a layout of save folders an empty folder is named too, since a game can want one there: some
/// 3DS games will not load a save whose empty folder went missing on the way.
fn listing(root: &Path, layout: &str) -> Listing {
    let mut out = Listing::default();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_sigils_own(&name) {
            out.leftovers.push(entry.path());
        } else if ours(&name) && entry.path().is_file() {
            out.paths.push(name);
        }
    }
    let empty_folders = keeps_folders(layout);
    for sub in subdirs(layout) {
        walk(&root.join(&sub), &sub, &mut out, empty_folders, 0);
    }
    out.paths.sort();
    out.paths.dedup();
    out
}

/// Add everything under `dir` to `out`, answering whether it was read and there is nothing in it.
fn walk(dir: &Path, relative: &str, out: &mut Listing, empty_folders: bool, depth: usize) -> bool {
    // Links are followed — RetroDECK links its emulators' save folders into its own tree — so a
    // loop is cut off rather than walked forever.
    if depth > 12 {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else { return false };
    let mut empty = true;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if is_sigils_own(&name) {
            out.leftovers.push(path);
            continue;
        }
        if !ours(&name) {
            continue;
        }
        empty = false;
        let child = format!("{relative}/{name}");
        if path.is_dir() {
            if walk(&path, &child, out, empty_folders, depth + 1) && empty_folders {
                out.paths.push(format!("{child}/"));
            }
        } else if path.is_file() {
            out.paths.push(child);
        }
    }
    empty
}

/// Whether a file is anyone's save rather than this app's leftover or a file syncer's copy.
fn ours(name: &str) -> bool {
    !name.contains(".deckhand-") && !name.contains("sync-conflict")
}

/// Whether `layout` keeps a game's saves as folders of their own under a user's, the layouts sigil
/// takes an empty folder on.
fn keeps_folders(layout: &str) -> bool {
    let Ok(layout) = CString::new(layout) else { return false };
    // SAFETY: a NUL-terminated string; the answer is a static one or NULL.
    !unsafe { ffi::sigil_save_layout_top(layout.as_ptr()) }.is_null()
}

/// The subfolders under a save root that `layout` writes into.
pub fn subdirs(layout: &str) -> Vec<String> {
    let Ok(layout) = CString::new(layout) else { return Vec::new() };
    let mut out = [std::ptr::null::<c_char>(); 16];
    // SAFETY: room for 16, and sigil writes at most that many static strings.
    let n = unsafe { ffi::sigil_save_layout_subdirs(layout.as_ptr(), out.as_mut_ptr(), out.len()) };
    // SAFETY: static strings.
    out[..n.min(out.len())].iter().map(|p| unsafe { text_at(*p) }).collect()
}

/// An option a layout's files depend on, and the value it counts as when it is not set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutOption {
    pub key: String,
    pub default: String,
}

/// One row of sigil's layout table.
#[derive(Debug, Clone)]
pub struct Layout {
    pub id: String,
    pub options: Vec<LayoutOption>,
}

/// Every layout row for `platform`, or every row at all.
pub fn layouts(platform: Option<&str>) -> Vec<Layout> {
    let slug = platform.and_then(|p| CString::new(p).ok());
    let mut out: *mut ffi::sigil_layout_info = std::ptr::null_mut();
    let mut count = 0usize;
    // SAFETY: a slug or NULL, and places for the array and its length.
    let rc = unsafe { ffi::sigil_layouts(slug.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()), &mut out, &mut count) };
    if rc != ffi::SIGIL_OK {
        return Vec::new();
    }
    // SAFETY: `count` rows sigil allocated, freed below.
    let rows = unsafe { slice(out, count) }
        .iter()
        .map(|row| Layout {
            id: text(&row.id),
            options: row.options[..row.option_count.min(ffi::SIGIL_LAYOUT_OPTIONS)]
                .iter()
                .map(|o| LayoutOption { key: text(&o.key), default: text(&o.default_value) })
                .collect(),
        })
        .collect();
    // SAFETY: freed once.
    unsafe { ffi::sigil_layouts_free(out) };
    rows
}

/// The layout row sigil uses for `layout` — its own, or the libretro default an id without one gets.
pub fn layout(layout: &str) -> Option<Layout> {
    static ALL: OnceLock<Vec<Layout>> = OnceLock::new();
    let all = ALL.get_or_init(|| layouts(None));
    all.iter().find(|l| l.id == layout).or_else(|| all.iter().find(|l| l.id == "libretro")).cloned()
}

/// The names of the saves on the memory card file at `path` — a PS2 card's `BASLUS-29464EMBR0000`.
/// sigil tells the format from the content; one it cannot read is an error.
///
/// Remembered for as long as the file is unchanged, as [`identify`] remembers a disc: a sync over
/// every game on the device asks once for each game the card holds.
pub fn card_saves(path: &Path) -> Result<Vec<String>, Error> {
    type Key = (PathBuf, u64, Option<SystemTime>);
    type Listed = Result<Vec<String>, Error>;
    static SEEN: OnceLock<Mutex<HashMap<Key, Listed>>> = OnceLock::new();
    let meta = fs::metadata(path).map_err(|e| Error { code: -2, message: e.to_string(), problem: Some(path.display().to_string()) })?;
    let key: Key = (path.to_path_buf(), meta.len(), meta.modified().ok());
    let seen = SEEN.get_or_init(Default::default);
    if let Some(known) = seen.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return known.clone();
    }
    let found = list_card(path);
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    // Only the card as it is now: an older listing of the same file is never asked for again.
    seen.retain(|(p, ..), _| p != path);
    seen.insert(key, found.clone());
    found
}

fn list_card(path: &Path) -> Result<Vec<String>, Error> {
    let file = c_path(path)?;
    // SAFETY: a valid path; NULL when it cannot be opened.
    let io = unsafe { ffi::sigil_io_open_file(file.as_ptr()) };
    if io.is_null() {
        return Err(Error { code: -2, message: "can't open it".into(), problem: Some(path.display().to_string()) });
    }
    let mut listing: *mut ffi::sigil_card_listing = std::ptr::null_mut();
    // SAFETY: an open stream, and a place for the listing sigil allocates.
    let rc = unsafe { ffi::sigil_card_list(io, &mut listing) };
    // SAFETY: opened above, closed once.
    unsafe { ffi::sigil_io_close(io) };
    // SAFETY: a listing sigil filled in on success, its `entry_count` entries alive until it is
    // freed below; NULL where it filled in none.
    let names = match unsafe { listing.as_ref() } {
        // SAFETY: the entries of the listing just read, as many as it says.
        Some(found) if rc == ffi::SIGIL_OK => Ok(unsafe { slice(found.entries, found.entry_count) }.iter().map(|e| text(&e.name)).collect()),
        None if rc == ffi::SIGIL_OK => Err(Error { code: -1, message: "sigil listed no card".into(), problem: Some(path.display().to_string()) }),
        _ => Err(Error::new(rc, Some(path.display().to_string()))),
    };
    // SAFETY: what sigil allocated, or NULL, which it takes; freed once.
    unsafe { ffi::sigil_card_listing_free(listing) };
    names
}

// ---- Strings and arrays across the boundary ----------------------------------------------------

fn c_path(path: &Path) -> Result<CString, Error> {
    let text = path.to_str().ok_or_else(|| Error { code: -1, message: format!("{} is not UTF-8", path.display()), problem: None })?;
    CString::new(text).map_err(|_| Error { code: -1, message: format!("{} has a NUL in it", path.display()), problem: None })
}

/// A fixed buffer's text, up to its first NUL.
fn text(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A C string's text, or empty for NULL.
///
/// # Safety
/// `p` is NULL or a NUL-terminated string alive for the call.
unsafe fn text_at(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: as the caller promises.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// `len` items at `p`, or none for NULL.
///
/// # Safety
/// `p` is NULL or points to `len` initialised items alive for the borrow.
unsafe fn slice<'a, T>(p: *const T, len: usize) -> &'a [T] {
    if p.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: as the caller promises.
    unsafe { std::slice::from_raw_parts(p, len) }
}

#[cfg(test)]
fn fill(buf: &mut [c_char], value: &str) {
    for (slot, byte) in buf.iter_mut().zip(value.bytes().chain(std::iter::once(0))) {
        *slot = byte as c_char;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("deckhand-sigil-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn md5(bytes: &[u8]) -> String {
        crate::sync::hash::file(bytes)
    }

    #[test]
    fn the_bindings_lay_every_struct_out_as_the_header_does() {
        use std::mem::{offset_of, size_of};
        // SAFETY: plain functions returning sizes.
        unsafe {
            assert_eq!(size_of::<ffi::sigil_result>(), ffi::deckhand_sigil_sizeof_result());
            assert_eq!(size_of::<ffi::sigil_support>(), ffi::deckhand_sigil_sizeof_support());
            assert_eq!(size_of::<ffi::sigil_options>(), ffi::deckhand_sigil_sizeof_options());
            assert_eq!(size_of::<ffi::sigil_save_member>(), ffi::deckhand_sigil_sizeof_save_member());
            assert_eq!(size_of::<ffi::sigil_save_request>(), ffi::deckhand_sigil_sizeof_save_request());
            assert_eq!(size_of::<ffi::sigil_save_unit>(), ffi::deckhand_sigil_sizeof_save_unit());
            assert_eq!(size_of::<ffi::sigil_layout_info>(), ffi::deckhand_sigil_sizeof_layout_info());
            assert_eq!(size_of::<ffi::sigil_sync_request>(), ffi::deckhand_sigil_sizeof_sync_request());
            assert_eq!(size_of::<ffi::sigil_sync_result>(), ffi::deckhand_sigil_sizeof_sync_result());
            assert_eq!(size_of::<ffi::sigil_card_entry>(), ffi::deckhand_sigil_sizeof_card_entry());
            assert_eq!(size_of::<ffi::sigil_card_listing>(), ffi::deckhand_sigil_sizeof_card_listing());
            assert_eq!(size_of::<ffi::sigil_sync_companion>(), ffi::deckhand_sigil_sizeof_sync_companion());
            assert_eq!(size_of::<ffi::sigil_sync_other_id>(), ffi::deckhand_sigil_sizeof_sync_other_id());
            assert_eq!(offset_of!(ffi::sigil_sync_result, problem), ffi::deckhand_sigil_offsetof_sync_result_problem());
            assert_eq!(offset_of!(ffi::sigil_sync_result, other_id_count), ffi::deckhand_sigil_offsetof_sync_result_other_id_count());
            assert_eq!(offset_of!(ffi::sigil_sync_request, remove), ffi::deckhand_sigil_offsetof_sync_request_remove());
            assert_eq!(offset_of!(ffi::sigil_sync_request, make_dir), ffi::deckhand_sigil_offsetof_sync_request_make_dir());
            assert_eq!(offset_of!(ffi::sigil_save_request, n64_goodname), ffi::deckhand_sigil_offsetof_save_request_n64_goodname());
            assert_eq!(offset_of!(ffi::sigil_save_unit, alternate_count), ffi::deckhand_sigil_offsetof_save_unit_alternate_count());
            assert_eq!(offset_of!(ffi::sigil_result, n64_md5_n64), ffi::deckhand_sigil_offsetof_result_n64_md5_n64());
        }
        assert!(!version().is_empty());
    }

    #[test]
    fn a_cartridge_save_is_its_srm_as_it_is_and_goes_back_where_the_core_reads_it() {
        let root = temp("srm");
        let save = b"golden tactics, chapter 3".to_vec();
        fs::write(root.join("Golden Tactics (USA).srm"), &save).unwrap();
        fs::write(root.join("Sunken Harbour (USA).srm"), b"another game").unwrap();
        let request = Request {
            layout: "snes9x".into(),
            platform: Some("snes".into()),
            content: PathBuf::from("/roms/snes/Golden Tactics (USA).sfc"),
            identity: None,
            options: Vec::new(),
            root: root.clone(),
            profile: None,
            game_ids: Vec::new(),
        };
        let resolved = request.resolve().unwrap();
        assert_eq!(resolved.shape, Shape::Single);
        assert_eq!(resolved.members.iter().map(|m| m.path.clone()).collect::<Vec<_>>(), [root.join("Golden Tactics (USA).srm")]);

        assert_eq!(resolved.artifact, "Golden Tactics (USA).srm");
        let unit = request.collect(None).unwrap();
        assert_eq!(unit.data.as_deref(), Some(&save[..]), "a single file travels as it is");
        assert_eq!(unit.content_hash, md5(&save), "RomM's hash of a plain file");

        let elsewhere = temp("srm-elsewhere");
        let restored = Request { root: elsewhere.clone(), ..request.clone() }.restore(&save, None).unwrap();
        assert_eq!(fs::read(elsewhere.join("Golden Tactics (USA).srm")).unwrap(), save);
        assert_eq!(restored.written, [elsewhere.join("Golden Tactics (USA).srm")]);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn a_game_with_no_saves_here_collects_to_nothing_rather_than_failing() {
        let root = temp("none");
        let request = Request {
            layout: "snes9x".into(),
            platform: Some("snes".into()),
            content: PathBuf::from("/roms/snes/Starfarer (USA).sfc"),
            identity: None,
            options: Vec::new(),
            root: root.clone(),
            profile: None,
            game_ids: Vec::new(),
        };
        let unit = request.collect(None).unwrap();
        assert!(unit.data.is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_psp_games_folders_are_its_own_and_no_other_games() {
        let root = temp("psp");
        let savedata = root.join("PSP/SAVEDATA");
        fs::create_dir_all(savedata.join("ULUS01234")).unwrap();
        fs::create_dir_all(savedata.join("ULUS01234DATA00")).unwrap();
        fs::create_dir_all(savedata.join("UCUS01289DATA01")).unwrap();
        fs::write(savedata.join("ULUS01234/SD.BIN"), b"beat runner").unwrap();
        fs::write(savedata.join("ULUS01234DATA00/DATA.BIN"), b"more beat runner").unwrap();
        fs::write(savedata.join("UCUS01289DATA01/DATA.BIN"), b"another game").unwrap();
        fs::write(savedata.join("ULUS01234/SD.BIN.deckhand-part"), b"half a write").unwrap();
        // FOLDER_PREFIX: a PSP game keeps every folder starting with its id.
        let identity = Identity::made_up("psp", "ULUS01234", "ULUS01234", 1);
        let request = Request {
            layout: "ppsspp_standalone".into(),
            platform: Some("psp".into()),
            content: PathBuf::from("/roms/psp/Beat Runner - Portable 3.chd"),
            identity: Some(identity),
            options: Vec::new(),
            root: root.clone(),
            profile: None,
            game_ids: vec!["ULUS01234".into()],
        };
        let resolved = request.resolve().unwrap();
        assert_eq!(resolved.shape, Shape::Folder);
        assert_eq!(resolved.artifact, "ULUS01234.zip");
        let unit = request.collect(None).unwrap();
        let data = unit.data.unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data.clone())).unwrap();
        let mut names: Vec<String> = (0..zip.len()).map(|i| zip.by_index(i).unwrap().name().unwrap().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["ULUS01234/SD.BIN", "ULUS01234DATA00/DATA.BIN"], "its folders, and not a half-written file or another game's");
        assert_eq!(unit.content_hash, crate::sync::hash::of_upload(&data), "RomM's hash of a zip");

        let fresh = temp("psp-fresh");
        fs::create_dir_all(fresh.join("PSP/SAVEDATA")).unwrap();
        Request { root: fresh.clone(), ..request }.restore(&data, None).unwrap();
        assert_eq!(fs::read(fresh.join("PSP/SAVEDATA/ULUS01234DATA00/DATA.BIN")).unwrap(), b"more beat runner");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&fresh);
    }

    /// Beat Runner's saves on a PSP memory stick at `root`.
    fn beat_runner(root: &Path) -> Request {
        Request {
            layout: "ppsspp_standalone".into(),
            platform: Some("psp".into()),
            content: PathBuf::from("/roms/psp/Beat Runner - Portable 3.chd"),
            identity: Some(Identity::made_up("psp", "ULUS01234", "ULUS01234", 1)),
            options: Vec::new(),
            root: root.to_path_buf(),
            profile: None,
            game_ids: vec!["ULUS01234".into()],
        }
    }

    /// Every file and folder under `dir`, a folder with a `/` after it.
    fn tree(dir: &Path) -> Vec<String> {
        fn down(dir: &Path, relative: &str, out: &mut Vec<String>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let name = format!("{relative}{}", entry.file_name().to_string_lossy());
                if entry.path().is_dir() {
                    out.push(format!("{name}/"));
                    down(&entry.path(), &format!("{name}/"), out);
                } else {
                    out.push(name);
                }
            }
        }
        let mut out = Vec::new();
        down(dir, "", &mut out);
        out.sort();
        out
    }

    #[test]
    fn a_folder_with_nothing_in_it_goes_along_with_the_save_it_is_in() {
        let (root, fresh) = (temp("empty-folder"), temp("empty-folder-fresh"));
        let save = root.join("PSP/SAVEDATA/ULUS01234");
        fs::create_dir_all(save.join("REPLAYS")).unwrap();
        fs::write(save.join("SD.BIN"), b"beat runner").unwrap();
        let unit = beat_runner(&root).collect(None).unwrap();
        let data = unit.data.unwrap();
        assert_eq!(unit.content_hash, crate::sync::hash::of_upload(&data), "which RomM's hash passes over");
        fs::create_dir_all(fresh.join("PSP/SAVEDATA")).unwrap();
        let restored = beat_runner(&fresh).restore(&data, None).unwrap();
        assert_eq!(tree(&fresh.join("PSP/SAVEDATA")), ["ULUS01234/", "ULUS01234/REPLAYS/", "ULUS01234/SD.BIN"]);
        assert_eq!(restored.written, [fresh.join("PSP/SAVEDATA/ULUS01234/SD.BIN")]);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&fresh);
    }

    #[test]
    fn a_restore_that_cannot_write_every_file_writes_none() {
        let (theirs, here) = (temp("all-theirs"), temp("all-here"));
        for (root, progress) in [(&theirs, "chapter 2"), (&here, "chapter 1")] {
            for folder in ["ULUS01234", "ULUS01234DATA00"] {
                fs::create_dir_all(root.join("PSP/SAVEDATA").join(folder)).unwrap();
                fs::write(root.join("PSP/SAVEDATA").join(folder).join("SD.BIN"), progress).unwrap();
            }
        }
        let unit = beat_runner(&theirs).collect(None).unwrap().data.unwrap();
        // The second folder cannot take a file: one is where the folder should be.
        let blocked = here.join("PSP/SAVEDATA/ULUS01234DATA00");
        fs::remove_dir_all(&blocked).unwrap();
        fs::write(&blocked, b"in the way").unwrap();
        let before = tree(&here);
        let said = beat_runner(&here).restore(&unit, None).unwrap_err();
        assert!(said.message.contains("can't write"), "{said}");
        assert_eq!(fs::read(here.join("PSP/SAVEDATA/ULUS01234/SD.BIN")).unwrap(), b"chapter 1", "the first is as it was");
        assert_eq!(tree(&here), before, "and nothing sigil was working on is left");

        fs::remove_file(&blocked).unwrap();
        let restored = beat_runner(&here).restore(&unit, None).unwrap();
        let mut written = restored.written;
        written.sort();
        assert_eq!(written, [here.join("PSP/SAVEDATA/ULUS01234/SD.BIN"), blocked.join("SD.BIN")], "the saves, not the working files");
        assert!(restored.removed.is_empty(), "{:?}", restored.removed);
        assert_eq!(fs::read(blocked.join("SD.BIN")).unwrap(), b"chapter 2");
        let _ = fs::remove_dir_all(&theirs);
        let _ = fs::remove_dir_all(&here);
    }

    #[test]
    fn what_a_restore_cut_short_left_is_no_save_and_goes_with_the_next() {
        let root = temp("cut-short");
        let save = root.join("PSP/SAVEDATA/ULUS01234");
        fs::create_dir_all(&save).unwrap();
        fs::write(save.join("SD.BIN"), b"beat runner").unwrap();
        let unit = beat_runner(&root).collect(None).unwrap();
        fs::write(save.join(".sigil-stage-7.tmp"), b"half a restore").unwrap();
        assert_eq!(beat_runner(&root).collect(None).unwrap().content_hash, unit.content_hash);
        beat_runner(&root).restore(&unit.data.unwrap(), None).unwrap();
        assert_eq!(tree(&save), ["SD.BIN"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// A cartridge game's `.srm` for `platform` under `core`, no game file to read facts from.
    fn cartridge(root: &Path, platform: &str, core: &str) -> Request {
        Request {
            layout: core.into(),
            platform: Some(platform.into()),
            content: PathBuf::from("/roms/x/Starfarer (USA).bin"),
            identity: None,
            options: Vec::new(),
            root: root.to_path_buf(),
            profile: None,
            game_ids: Vec::new(),
        }
    }

    #[test]
    fn a_cartridge_nothing_was_written_to_holds_no_save() {
        let root = temp("blank");
        let srm = root.join("Starfarer (USA).srm");
        for (platform, core, size) in [("gba", "mgba", 0x8000), ("gbc", "gambatte", 0x2000), ("genesis", "genesis_plus_gx", 0x2000), ("sms", "genesis_plus_gx", 0x2000)] {
            fs::write(&srm, vec![0xFFu8; size]).unwrap();
            let blank = cartridge(&root, platform, core).collect(None).unwrap();
            assert_eq!((blank.data, blank.shape), (None, Shape::None), "{platform}");
            let mut played = vec![0xFFu8; size];
            played[4] = 7;
            fs::write(&srm, &played).unwrap();
            let unit = cartridge(&root, platform, core).collect(None).unwrap();
            assert!(unit.data.is_some() && !unit.located, "{platform}");
            assert_eq!((unit.shape, unit.artifact.as_str()), (Shape::Single, "Starfarer (USA).srm"), "{platform}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_file_sigil_does_not_know_for_a_save_goes_up_and_comes_back_as_the_emulators_own() {
        let root = temp("unknown");
        let srm = root.join("Starfarer (USA).srm");
        // Larger than any GBA chip.
        let odd: Vec<u8> = (0..0x40000u32).map(|n| n as u8).collect();
        fs::write(&srm, &odd).unwrap();
        let game = cartridge(&root, "gba", "mgba");
        let unit = game.collect(None).unwrap();
        assert!(unit.located, "the emulator's own form, and declared so");
        assert_eq!(unit.data.as_ref(), Some(&odd));

        fs::write(&srm, b"something since").unwrap();
        // Not from a name that is no file of this emulator's: what sigil refuses is not written raw.
        assert!(game.restore(&odd, Some("sram")).is_err());
        assert!(game.restore(&odd, None).is_err());
        assert_eq!(fs::read(&srm).unwrap(), b"something since");
        game.restore(&odd, Some("Starfarer (USA) [2026-08-06_11-11-06].srm")).unwrap();
        assert_eq!(fs::read(&srm).unwrap(), odd);

        assert!(game.is_synced());
        assert!(!cartridge(&root, "snes", "snes9x").is_synced(), "only located, so anything it holds is put back");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_n64_files_name_says_which_order_its_words_are_in() {
        let root = temp("n64-order");
        let srm = root.join("Starfarer (USA).srm");
        let game = cartridge(&root, "n64", "mupen64plus_next");
        let sram: Vec<u8> = (0..0x8000u32).map(|n| (n % 251) as u8).collect();
        let swapped: Vec<u8> = sram.chunks(4).flat_map(|word| word.iter().rev().copied()).collect();
        game.restore(&sram, Some("sram")).unwrap();
        let as_sram = fs::read(&srm).unwrap();
        fs::remove_file(&srm).unwrap();
        // The same save, as an emulator's own file of it holds it.
        game.restore(&swapped, Some("Starfarer (USA).sra")).unwrap();
        assert!(fs::read(&srm).unwrap() == as_sram);
        let unit = game.collect(None).unwrap();
        assert_eq!((unit.artifact.as_str(), unit.shape), ("sram", Shape::Single));
        assert!(unit.data.as_ref() == Some(&sram));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_switch_dump_its_keys_cannot_open_is_known_by_the_id_in_its_name() {
        let dir = temp("switch-id");
        let dump = dir.join("Game [0100ABCD12345000][v0].nsp");
        fs::write(&dump, b"no PFS0 in here").unwrap();
        assert_eq!(identify(&dump, Some("switch")).unwrap().title_id(), "0100ABCD12345000", "no keys");
        let keys = dir.join("prod.keys");
        fs::write(&keys, "header_key = 00\n").unwrap();
        assert_eq!(identify_with(&dump, Some("switch"), Some(&keys)).unwrap().title_id(), "0100ABCD12345000", "keys that don't fit");
        let nameless = dir.join("Game.nsp");
        fs::write(&nameless, b"no PFS0 in here").unwrap();
        assert!(identify_with(&nameless, Some("switch"), Some(&keys)).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_3ds_cia_is_known_by_the_program_id_of_its_first_content() {
        let dir = temp("3ds-cia");
        // Header, certificates, ticket and TMD, each starting on a 0x40 boundary; content 0's NCCH
        // follows at 0x3940.
        let mut cia = vec![0u8; 0x3940 + 0x200];
        for (at, size) in [(0x00, 0x2020u32), (0x08, 0x0A00), (0x0C, 0x0350), (0x10, 0x0B64)] {
            cia[at..at + 4].copy_from_slice(&size.to_le_bytes());
        }
        cia[0x20] = 0x80; // content 0 is there
        cia[0x3940 + 0x100..0x3940 + 0x104].copy_from_slice(b"NCCH");
        cia[0x3940 + 0x118..0x3940 + 0x120].copy_from_slice(&0x0004_0000_0012_3456u64.to_le_bytes());
        fs::write(dir.join("game.cia"), &cia).unwrap();
        let game = identify(&dir.join("game.cia"), Some("3ds")).unwrap();
        assert_eq!(game.title_id(), "0004000000123456");
        assert_eq!(game.save_id(), "00040000/00123456", "Azahar's title/<high>/<low> folder");

        cia[0x3940 + 0x100..0x3940 + 0x104].copy_from_slice(&[0xA5; 4]);
        fs::write(dir.join("encrypted.cia"), &cia).unwrap();
        assert!(identify(&dir.join("encrypted.cia"), Some("3ds")).is_err(), "an encrypted content 0 has no id to read");
        let _ = fs::remove_dir_all(&dir);
    }

    /// An Eden NAND under `root` with one user: `profiles.dat` holds the UUID, and the user's save
    /// folder is named by it with its bytes reversed.
    fn eden_nand(root: &Path, uuid: [u8; 16]) -> String {
        let mut dat = vec![0u8; 0x10 + 8 * 0xC8];
        dat[0x10..0x20].copy_from_slice(&uuid);
        dat[0x10 + 0x28..0x10 + 0x2C].copy_from_slice(b"Mats");
        let avators = root.join("nand/system/save/8000000000000010/su/avators");
        fs::create_dir_all(&avators).unwrap();
        fs::write(avators.join("profiles.dat"), dat).unwrap();
        uuid.iter().rev().map(|b| format!("{b:02X}")).collect()
    }

    #[test]
    fn a_switch_games_saves_go_up_without_the_user_and_come_down_under_another() {
        let root = temp("eden");
        let user = eden_nand(&root, [0x01, 0xF4, 0xBC, 0xE1, 0x1E, 0x6E, 0x29, 0x00, 0x10, 0xB1, 0xDE, 0xEB, 0xBA, 0x2D, 0x5D, 0x12]);
        let saves = root.join("nand/user/save/0000000000000000");
        let device = "00000000000000000000000000000000";
        for (folder, file, bytes) in [
            (format!("{user}/0100ABCD12345000"), "progress.bin", &b"world 4"[..]),
            (format!("{device}/0100ABCD12345000"), "island.bin", b"the whole island"),
            (format!("{user}/0100FFFF00000000"), "progress.bin", b"another game"),
        ] {
            fs::create_dir_all(saves.join(&folder)).unwrap();
            fs::write(saves.join(&folder).join(file), bytes).unwrap();
        }
        fs::write(saves.join(&user).join("0100ABCD12345000/.yuzu_save_size"), b"size").unwrap();
        let request = Request {
            layout: "eden".into(),
            platform: Some("switch".into()),
            content: PathBuf::from("/roms/switch/Game.nsp"),
            identity: Some(Identity::made_up("switch", "0100ABCD12345000", "0100ABCD12345000", 0)),
            options: Vec::new(),
            root: root.clone(),
            profile: None,
            game_ids: vec!["0100ABCD12345000".into()],
        };
        let unit = request.collect(None).unwrap();
        assert_eq!(unit.artifact, "0100ABCD12345000.zip");
        let data = unit.data.unwrap();
        let mut names: Vec<String> = crate::sync::hash::zip_entries(&data).unwrap().into_iter().map(|(n, _)| n).collect();
        names.sort();
        assert_eq!(names, ["0100ABCD12345000/progress.bin", "device/0100ABCD12345000/island.bin"], "its saves, no user's id, nor the size file");

        // Another device, whose one user is someone else: the saves are theirs there.
        let other = temp("eden-other");
        let them = eden_nand(&other, [0xAA; 16]);
        Request { root: other.clone(), ..request }.restore(&data, None).unwrap();
        let theirs = other.join("nand/user/save/0000000000000000");
        assert_eq!(fs::read(theirs.join(&them).join("0100ABCD12345000/progress.bin")).unwrap(), b"world 4");
        assert_eq!(fs::read(theirs.join(device).join("0100ABCD12345000/island.bin")).unwrap(), b"the whole island");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&other);
    }

    /// A Ryujinx folder under `root` with one user, whose save index puts the account save of
    /// `title` in folder `account` and its device save in folder `device`.
    fn ryujinx_bis(root: &Path, title: u64, account: u64, device: u64) {
        let user = "00000000000000010000000000000000";
        fs::create_dir_all(root.join("system")).unwrap();
        let profiles = serde_json::json!({ "profiles": [{ "user_id": user, "name": "Ryu" }], "last_opened": user });
        fs::write(root.join("system/Profiles.json"), profiles.to_string()).unwrap();
        // LibHac's KeyValueArchive: "IMKV", the entry count, then each "IMEN" with its key and value.
        let mut arc: Vec<u8> = [0x564B_4D49u32, 0, 2].iter().flat_map(|n| n.to_le_bytes()).collect();
        for (folder, kind, user_high) in [(account, 1u8, 1u64), (device, 3, 0)] {
            arc.extend([0x4E45_4D49u32, 0x40, 0x40].iter().flat_map(|n| n.to_le_bytes()));
            let mut key = [0u8; 0x40];
            key[..8].copy_from_slice(&title.to_le_bytes());
            key[8..16].copy_from_slice(&user_high.to_le_bytes());
            key[0x20] = kind;
            let mut value = [0u8; 0x40];
            value[..8].copy_from_slice(&folder.to_le_bytes());
            value[0x18] = 1;
            arc.extend(key);
            arc.extend(value);
        }
        let index = root.join("bis/system/save/8000000000000000/0");
        fs::create_dir_all(&index).unwrap();
        fs::write(index.join("imkvdb.arc"), arc).unwrap();
    }

    #[test]
    fn a_switch_save_moves_between_ryujinx_and_eden_unchanged() {
        let game = |layout: &str, root: &Path| Request {
            layout: layout.into(),
            platform: Some("switch".into()),
            content: PathBuf::from("/roms/switch/Game.nsp"),
            identity: Some(Identity::made_up("switch", "0100ABCD12345000", "0100ABCD12345000", 0)),
            options: Vec::new(),
            root: root.to_path_buf(),
            profile: None,
            game_ids: vec!["0100ABCD12345000".into()],
        };
        let entries = |unit: &[u8]| {
            let mut names: Vec<String> = crate::sync::hash::zip_entries(unit).unwrap().into_iter().map(|(n, _)| n).collect();
            names.sort();
            names
        };
        let ryujinx = temp("ryujinx");
        ryujinx_bis(&ryujinx, 0x0100_ABCD_1234_5000, 1, 2);
        let saves = ryujinx.join("bis/user/save");
        for (file, bytes) in [
            ("0000000000000001/0/progress.bin", &b"world 4"[..]),
            ("0000000000000001/1/progress.bin", b"the working copy"),
            ("0000000000000002/0/island.bin", b"the whole island"),
        ] {
            fs::create_dir_all(saves.join(file).parent().unwrap()).unwrap();
            fs::write(saves.join(file), bytes).unwrap();
        }
        let unit = game("ryujinx", &ryujinx).collect(None).unwrap().data.unwrap();
        assert_eq!(entries(&unit), ["0100ABCD12345000/progress.bin", "device/0100ABCD12345000/island.bin"], "the committed copy only");

        // Eden on another device takes it as its own…
        let eden = temp("ryujinx-eden");
        let user = eden_nand(&eden, [0x33; 16]);
        game("eden", &eden).restore(&unit, None).unwrap();
        let eden_saves = eden.join("nand/user/save/0000000000000000");
        assert_eq!(fs::read(eden_saves.join(&user).join("0100ABCD12345000/progress.bin")).unwrap(), b"world 4");
        let from_eden = game("eden", &eden).collect(None).unwrap().data.unwrap();
        assert_eq!(entries(&from_eden), entries(&unit));

        // …and a Ryujinx whose index gave the game other folders takes Eden's.
        let back = temp("eden-ryujinx");
        ryujinx_bis(&back, 0x0100_ABCD_1234_5000, 9, 10);
        game("ryujinx", &back).restore(&from_eden, None).unwrap();
        assert_eq!(fs::read(back.join("bis/user/save/0000000000000009/0/progress.bin")).unwrap(), b"world 4");
        assert_eq!(fs::read(back.join("bis/user/save/000000000000000a/0/island.bin")).unwrap(), b"the whole island");
        for dir in [ryujinx, eden, back] {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_restore_never_writes_outside_its_root() {
        assert_eq!(inside(Path::new("/r"), "a/b.srm"), Some(PathBuf::from("/r/a/b.srm")));
        assert_eq!(inside(Path::new("/r"), "PSP/SAVEDATA/X/"), Some(PathBuf::from("/r/PSP/SAVEDATA/X")));
        assert_eq!(inside(Path::new("/r"), "../etc/passwd"), None);
        assert_eq!(inside(Path::new("/r"), "/etc/passwd"), None);
        assert_eq!(inside(Path::new("/r"), "a/../../b"), None);
    }

    #[test]
    fn the_layout_table_names_what_each_emulator_reads() {
        let duckstation = layout("duckstation").unwrap();
        assert!(duckstation.options.iter().any(|o| o.key == "Card1Type" && o.default == "PerGameTitle"));
        assert_eq!(layout("snes9x").unwrap().id, "libretro", "a core with no row of its own gets the default");
        assert_eq!(subdirs("ppsspp_standalone"), ["PSP/SAVEDATA"]);
        assert_eq!(subdirs("ryujinx"), ["bis/user/save", "bis/system/save/8000000000000000", "system"]);
        assert_eq!(subdirs("eden"), ["nand/user/save/0000000000000000", "nand/system/save/8000000000000010/su/avators"]);
        assert_eq!(platform_of("gc"), Some("gamecube"));
        assert_eq!(platform_of("mastersystem"), Some("sms"));
        assert_eq!(platform_of("nes"), None);
    }

    /// A PCSX2 folder card `card` under `root/memcards`, holding save folder `folder`.
    pub(crate) fn ps2_folder_card(root: &Path, card: &str, folder: &str, save: &[u8]) {
        let dir = root.join("memcards").join(card).join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SAVE.DAT"), save).unwrap();
        fs::write(dir.join("icon.sys"), b"icon").unwrap();
    }

    /// Sunfall's saves under PCSX2 rooted at `root`, with these cards in its slots.
    pub(crate) fn sunfall(root: &Path, slot1: &str, slot2: &str) -> Request {
        Request {
            layout: "pcsx2_standalone".into(),
            platform: Some("ps2".into()),
            content: PathBuf::from("/roms/ps2/Concrete Horizon - Sunfall (USA).chd"),
            // FOLDER_PREFIX: every folder starting with BASLUS-29464.
            identity: Some(Identity::made_up("ps2", "SLUS-29464", "BASLUS-29464", 1)),
            options: vec![("Slot1_Filename".into(), slot1.into()), ("Slot2_Filename".into(), slot2.into())],
            root: root.to_path_buf(),
            profile: None,
            game_ids: vec!["SLUS-29464".into()],
        }
    }

    /// A PCSX2 file card `card` under `root/memcards` holding `folder`: sigil's own unit of a folder
    /// card with it, which is an 8 MB card image.
    pub(crate) fn ps2_file_card(root: &Path, card: &str, folder: &str, save: &[u8]) {
        let scratch = root.join(format!(".{card}-scratch"));
        ps2_folder_card(&scratch, "Mcd001.ps2", folder, save);
        let unit = sunfall(&scratch, "Mcd001.ps2", "Mcd002.ps2").collect(None).unwrap();
        fs::create_dir_all(root.join("memcards")).unwrap();
        fs::write(root.join("memcards").join(card), unit.data.expect("a card with the save on it")).unwrap();
        fs::remove_dir_all(&scratch).unwrap();
    }

    #[test]
    fn a_memory_card_lists_its_saves_by_name() {
        let root = temp("card-saves");
        ps2_file_card(&root, "Mcd001.ps2", "BASLUS-29464EMBR0000", b"quarry lane");
        assert_eq!(card_saves(&root.join("memcards/Mcd001.ps2")).unwrap(), ["BASLUS-29464EMBR0000"]);
        fs::write(root.join("notes.txt"), b"not a card").unwrap();
        assert!(card_saves(&root.join("notes.txt")).is_err());
        assert!(card_saves(&root.join("missing.ps2")).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    /// What [`crate::sync::standalone`] holds a game back for. Should this start failing after a
    /// sigil update — sigil keeping the newer copy, or refusing — that stopgap can go.
    #[test]
    fn sigil_keeps_a_file_cards_copy_of_a_save_over_a_folder_cards() {
        let root = temp("two-cards");
        ps2_file_card(&root, "Mcd001.ps2", "BASLUS-29464EMBR0000", b"before the move");
        let old = sunfall(&root, "Mcd001.ps2", "Mcd002.ps2").collect(None).unwrap().content_hash;
        ps2_folder_card(&root, "PS2_1.ps2", "BASLUS-29464EMBR0000", b"played since, on the new card");
        let new = sunfall(&root, "PS2_1.ps2", "Mcd002.ps2").collect(None).unwrap().content_hash;
        assert_ne!(old, new);
        let both = sunfall(&root, "PS2_1.ps2", "Mcd001.ps2").collect(None).unwrap().content_hash;
        assert_eq!(both, old, "slot 1's newer copy is dropped for slot 2's file card's");
        let _ = fs::remove_dir_all(&root);
    }
}
