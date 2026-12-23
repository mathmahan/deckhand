//! What a finished download leaves behind: its entry in `installed.json`, and its files.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::fetch::hide_from_es_de;
use super::layout;
use crate::library::{Fingerprint, Stamp};

/// One game on this device: where its files are, and what they are.
///
/// The file list is recorded rather than re-derived from the folder, so removal takes exactly what
/// the download put there and nothing a user dropped in beside it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Installed {
    /// The server this rom came from, as the stored connection spells it.
    ///
    /// A rom id means nothing without it: RomM's ids are per-install, so a device paired to a
    /// second server would otherwise show *that* server's game 10 as on disk because the first
    /// server's game 10 is. [`crate::library::cache`] keys the library the same way, for the same reason —
    /// the difference here is that nothing is dropped on a mismatch, because the files are real and
    /// the first server's records have to survive a visit to the second.
    #[serde(default)]
    pub host: String,
    pub rom_id: i64,
    /// For a version RomM keeps inside a game's folder, that game: `rom_id` is then this device's own
    /// id for the version, which RomM knows nothing of — see [`super::patched`]. Ask by [`Installed::rom`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inside: Option<i64>,
    pub title: String,
    pub system_id: String,
    /// RomM's id for the platform, which is what its BIOS is listed under. None on a record written
    /// before it was kept; a launch then asks RomM for it.
    #[serde(default)]
    pub platform_id: Option<i64>,
    /// The **platform** folder the files were written under — `<downloads>/psx`, never deeper.
    ///
    /// A rom RomM keeps as a directory of its own has that directory in each of its [`files`]
    /// instead. Keeping the split here is what lets [`delete`] clean up: it may remove the
    /// directories it emptied up to and including this one, and must never climb past it into the
    /// downloads folder the user chose.
    ///
    /// [`files`]: Installed::files
    pub dir: PathBuf,
    /// Every file written, relative to [`Installed::dir`], in the order it was written — so a
    /// folder-structured rom's entries carry its folder. Includes the generated `.m3u`, which is a
    /// file this app made and must therefore be a file it removes.
    pub files: Vec<String>,
    pub bytes: u64,
    /// RomM's fingerprint of the rom when it was downloaded — see [`super::SyncState::UpdateAvailable`].
    /// None on a record from before it was kept, until a library refresh can vouch for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<Fingerprint>,
    /// The RomM files this holds, by id — which discs of a set, for one fetched a disc at a time, and
    /// which extras.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_files: Vec<i64>,
    /// RomM's hash of each file as it was fetched ([`crate::romm::models::RomFile::sum`]), by its place in [`files`] —
    /// what tells an update's unchanged files from the ones it changed. Only for files RomM hashes,
    /// and only for ones fetched since this was kept.
    ///
    /// [`files`]: Installed::files
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sums: BTreeMap<String, String>,
    /// Only some of the rom's files are here — "Disc 1", "Disc 1, Disc 3" — or None for all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subset: Option<String>,
    /// A build other than the one the game's tile stands for — "Europe · Rev 1" — or None for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// Kept when a space budget makes room.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// When it was downloaded, and when last played here — what "least recently used" weighs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub played_at: Option<String>,
    /// Which rom `rom_id` was when this was downloaded — see [`Stamp`]. None on a record from before
    /// it was kept, until a library load vouches for one ([`super::Downloads::reconcile`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Stamp>,
    /// The ids RomM kept this game under before a rebuild gave it the one it has — what a Steam
    /// shortcut made before then still starts it by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formerly: Vec<i64>,
    /// RomM gives this record's id to another game now, and has this one under no other: set aside
    /// until it does — see [`super::Downloads::reconcile`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub astray: bool,
    /// RomM put a patch on a file the patch says it was not made for, so this may not run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ill_fitting: bool,
}

impl Installed {
    /// The rom RomM knows this by: its own, or the one a version is inside.
    pub fn rom(&self) -> i64 {
        self.inside.unwrap_or(self.rom_id)
    }

    /// Absolute paths of everything this install owns.
    pub fn paths(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.files.iter().map(|f| self.dir.join(f))
    }

    /// When this was last used here — played, or failing that downloaded. What a space budget's
    /// "least recently used" means: a game that has only just arrived is not first in line.
    pub fn used(&self, played: Option<&str>) -> Option<std::time::SystemTime> {
        [self.played_at.as_deref(), self.installed_at.as_deref(), played]
            .into_iter()
            .flatten()
            .filter_map(crate::timestamps::parse_timestamp)
            .max()
    }

    /// Whether `now` — what RomM holds under this record's id — is the rom it was downloaded from.
    ///
    /// A record from before stamps were kept goes by its files' names, which are RomM's names for the
    /// rom: `Sunken Harbour (USA).sfc`, or the folder a game kept as one is in.
    pub fn is(&self, now: &Stamp) -> bool {
        holds(self.stamp.as_ref(), &self.names(), now)
    }

    /// What RomM called the rom, as far as this record knows: the stamp's file name, or the names of
    /// the files it wrote.
    pub fn names(&self) -> Vec<String> {
        if let Some(stamp) = &self.stamp {
            return vec![stamp.stem.clone()];
        }
        let mut names: Vec<String> = self
            .files
            .iter()
            .flat_map(|file| {
                let path = Path::new(file);
                let first = path.components().next().filter(|_| path.components().count() > 1);
                [path.file_stem(), first.map(|c| c.as_os_str())]
            })
            .flatten()
            .map(|n| n.to_string_lossy().into_owned())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// The title with what part of the game this is, for a list: "Lantern Legend VII — Disc 1".
    pub fn name(&self) -> String {
        match (&self.build, &self.subset) {
            (Some(build), Some(part)) => format!("{} — {build}, {part}", self.title),
            (Some(build), None) => format!("{} — {build}", self.title),
            (None, Some(part)) => format!("{} — {part}", self.title),
            (None, None) => self.title.clone(),
        }
    }
}

/// Whether `now` is the rom a record stamped `stamp`, whose files are named `names`, was downloaded
/// from — see [`Installed::is`].
///
/// With neither to go by there is nothing that says it is another game, and it is taken as this one.
pub fn holds(stamp: Option<&Stamp>, names: &[String], now: &Stamp) -> bool {
    match stamp {
        Some(then) => then.same_rom(now),
        None => names.is_empty() || names.iter().any(|n| n.eq_ignore_ascii_case(&now.stem)),
    }
}

pub(super) const INSTALLED_FILE: &str = "installed.json";

pub(super) const PENDING_FILE: &str = "downloads.json";

/// Whether two stored server addresses are the same one. Trailing slash only, as [`crate::library::cache`]
/// compares them — both come from the same stored connection, not from user input.
pub(super) fn same_host(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

pub(super) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// Write `value` as JSON, through a temp file — flushed to the disk before it replaces the old one —
/// so neither a crash nor a power cut mid-write leaves a truncated record.
///
/// Best effort: a record that cannot be written costs the next launch its knowledge of one
/// download, which is not worth failing a working session over.
pub(super) fn write_json<T: Serialize>(path: &Path, value: &T) {
    let Ok(json) = serde_json::to_string_pretty(value) else { return };
    let Some(dir) = path.parent() else { return };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = path.with_extension("json.tmp");
    let written = fs::File::create(&tmp).and_then(|mut file| {
        file.write_all(json.as_bytes())?;
        file.sync_all()
    });
    if written.is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

/// Hold `path`'s lock until the answer is dropped — the turn-taking between processes over one file.
/// None where the filesystem cannot lock, which then goes ahead as it would have without.
pub(super) fn lock(path: &Path) -> Option<fs::File> {
    let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()?;
    file.lock().ok()?;
    Some(file)
}

/// `record` without the files at `paths`, RomM's `ids` — an extra of the game, taken off this device.
/// The files go from the disk, and so does the folder they were in when that leaves it empty.
pub fn shed(record: &Installed, ids: &[i64], paths: &[String]) -> Installed {
    let mut out = record.clone();
    for path in paths.iter().filter(|p| record.files.contains(p)) {
        let path = record.dir.join(path);
        let _ = fs::remove_file(&path);
        if let Some(folder) = path.parent()
            && folder.starts_with(&record.dir)
            && folder != record.dir
        {
            let _ = fs::remove_dir(folder);
        }
    }
    out.files.retain(|f| !paths.contains(f));
    hide_from_es_de(&record.dir, &mut out.files);
    out.source_files.retain(|id| !ids.contains(id));
    out.sums.retain(|path, _| out.files.contains(path));
    out.bytes = out.paths().filter_map(|p| fs::metadata(p).ok()).map(|m| m.len()).sum();
    out
}

/// What a record's files weigh on disk now, or None when one is missing.
pub(super) fn on_disk_bytes(record: &Installed) -> Option<u64> {
    record
        .paths()
        .filter(|p| layout::extension(&p.to_string_lossy()) != "m3u")
        .map(|p| fs::metadata(p).ok().map(|m| m.len()))
        .sum()
}

/// The games downloaded from `host` whose files are all still here, from `installed.json` in `store`
/// — what a save sweep syncs beyond the saves already on disk.
pub fn installed(store: &Path, host: &str) -> Vec<Installed> {
    let installed: Vec<Installed> = read_json(&store.join(INSTALLED_FILE)).unwrap_or_default();
    installed.into_iter().filter(|i| same_host(&i.host, host) && i.paths().all(|p| p.exists())).collect()
}

/// Every folder a downloaded game's files are in, from `installed.json` in `store`, for every server.
///
/// What a save sweep reads when RetroArch keeps saves beside the games: these are the only folders
/// this app knows hold games. Every server's, because a save's game is decided by its name against
/// the library, not by which record pointed at the folder.
pub fn content_dirs(store: &Path) -> Vec<PathBuf> {
    let installed: Vec<Installed> = read_json(&store.join(INSTALLED_FILE)).unwrap_or_default();
    let mut dirs: Vec<PathBuf> =
        installed.iter().flat_map(|i| i.paths().filter_map(|p| p.parent().map(Path::to_path_buf)).collect::<Vec<_>>()).collect();
    dirs.sort();
    dirs.dedup();
    dirs
}

/// Delete everything an install owns, then the directories it emptied.
///
/// Children before parents, and only a directory this left empty: the rom's own folder goes, the
/// platform folder it sat in goes if that was the last game in it, and anything a user put there
/// keeps the folder alive. Returns how many files went, so the banner can say.
pub fn delete(installed: &Installed) -> std::io::Result<usize> {
    let paths: Vec<PathBuf> = installed.paths().collect();
    let mut removed = 0;
    let mut first_error = None;
    for path in &paths {
        match fs::remove_file(path) {
            Ok(()) => removed += 1,
            // Already gone is the outcome asked for, not a failure.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => first_error = first_error.or(Some(e)),
        }
    }

    // `fs::remove_dir` refuses a non-empty directory, which is exactly the test wanted: a folder
    // still holding a disc image a second game needs, or something the user dropped in, is left
    // alone and the attempt costs nothing. Deepest first, so a rom's own folder is tried before the
    // platform folder holding it, and never past `dir` — above it is the downloads folder the user
    // chose, which is not this app's to tidy away.
    let mut dirs: Vec<&Path> = paths.iter().filter_map(|p| p.parent()).collect();
    dirs.push(&installed.dir);
    dirs.sort_unstable_by_key(|d| std::cmp::Reverse(d.components().count()));
    dirs.dedup();
    for dir in dirs {
        if dir.starts_with(&installed.dir) {
            let _ = fs::remove_dir(dir);
        }
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(removed),
    }
}
