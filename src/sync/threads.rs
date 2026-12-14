//! The saves a sync works on, where they live on this device, and the two things every engine
//! needs around them: the backups nothing is overwritten without, and the lock that keeps one
//! sync running at a time.
//!
//! A [`Thread`] is one save as RomM pairs it — a game's slot — and the place on disk it is kept:
//! a RetroArch battery file, a standalone emulator's set of files, or a game's saves as sigil
//! keeps them ([`super::units`]). Reading it, writing it, hashing it and describing its shape to
//! RomM are all here, so the channel engine ([`super::channels`]) works in these terms and nothing
//! below it has to know which engine asked.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::standalone::{self, Bundle};
use super::units::{self, Unit};
use super::hash;
use crate::library::Stamp;


/// The slot a game's rolling save starts in — RomM's own convention, which its web player, Argosy,
/// Grout and this app all keep to. Every save Deckhand sends states it, and a snapshot's save is
/// filed there.
pub const AUTOSAVE: &str = "autosave";

/// One save as RomM pairs it — a game's slot — and where it lives on this device.
#[derive(Debug, Clone)]
pub struct Thread {
    pub rom_id: i64,
    /// Which rom that is, as the library has it now — see [`Stamp`]. What the save's history is held
    /// to, and recorded with. None where nothing said.
    pub stamp: Option<Stamp>,
    /// The name it goes up under: `Chrono Trigger (USA).srm`, `GALE01.gci.zip`.
    pub name: String,
    /// RomM's `emulator` for it: the core, or the standalone emulator.
    pub emulator: String,
    pub place: Place,
}

impl Thread {
    /// Whether any of `changed` is this save: its file, one of its set's, or — for a set kept as a
    /// folder of its own — anything in that folder.
    pub fn covers(&self, changed: &[PathBuf]) -> bool {
        match &self.place {
            Place::File(path) => changed.contains(path),
            Place::Set(bundle) => changed
                .iter()
                .any(|p| (bundle.folder && p.starts_with(&bundle.target)) || bundle.files.iter().any(|(_, file)| file == p)),
            Place::Sigil(unit) => unit.covers(changed),
        }
    }
}

/// Where a [`Thread`] lives.
#[derive(Debug, Clone)]
pub enum Place {
    /// One file — a RetroArch battery save. It need not exist yet: it is also where one from RomM
    /// goes.
    File(PathBuf),
    /// A standalone emulator's set of files, which travels as one zip — the shape before sigil.
    Set(Bundle),
    /// A game's saves as sigil keeps them — see [`super::units`].
    Sigil(Box<Unit>),
}

/// A save as it is on this device right now.
#[derive(Debug, Clone)]
pub(super) struct Held {
    /// RomM's hash of it.
    hash: String,
    /// A set's hash the way the engine before this one took it — what an index entry from then holds.
    legacy: Option<String>,
    /// For a sigil unit that is one file of its own, RomM's hash of the file as it is on disk. sigil
    /// sends some files in a form of its own — a PS1 card with its free blocks zeroed, where
    /// DuckStation leaves them 0xFF — so the unit's hash is not the file's, and an agreement this
    /// device or another client recorded with the file as it was is still this content.
    raw: Option<String>,
}

impl Held {
    /// Whether this is the content an agreement recorded as `hash`.
    ///
    /// Three spellings can mean the same save. The hash RomM would give what is here; the file a
    /// sigil unit of one file was read from, since sigil sends some files in a form of its own — a
    /// PS1 card with its free blocks zeroed, where the emulator leaves them 0xFF — so the unit's
    /// hash is not the file's; and, for a set, the hash the engine before this one gave it.
    pub(super) fn is_agreed(&self, hash: &str) -> bool {
        self.hash == hash || self.raw.as_deref() == Some(hash) || self.legacy.as_deref() == Some(hash)
    }
}

impl Thread {
    pub(crate) fn key(&self) -> PathBuf {
        match &self.place {
            Place::File(path) => path.clone(),
            Place::Set(bundle) => bundle.key.clone(),
            Place::Sigil(unit) => unit.key(),
        }
    }

    /// Every file on this device this save is held in — what a sync that writes it changes, for
    /// [`super::Report::written`].
    pub(crate) fn paths(&self) -> Vec<PathBuf> {
        match &self.place {
            Place::File(path) => vec![path.clone()],
            Place::Set(bundle) => bundle.files.iter().map(|(_, path)| path.clone()).collect(),
            Place::Sigil(unit) => unit.paths(),
        }
    }

    /// What is here, as an agreement would have recorded it, or None when there is nothing.
    pub(super) fn held(&self) -> Result<Option<Held>, String> {
        match &self.place {
            Place::File(path) => match fs::read(path) {
                Ok(bytes) => Ok(Some(Held { hash: hash::file(&bytes), legacy: None, raw: None })),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.to_string()),
            },
            Place::Set(bundle) => {
                let set = standalone::read_set(&bundle.files).map_err(|e| e.to_string())?;
                if set.is_empty() {
                    return Ok(None);
                }
                Ok(Some(Held { hash: hash::set(&set), legacy: Some(standalone::set_hash(&set)), raw: None }))
            }
            Place::Sigil(unit) => Ok(unit.held()?.map(|(hash, _, _)| Held { hash, legacy: None, raw: unit.raw() })),
        }
    }

    /// Put `bytes` from RomM — its file `server_name` — in place, made at `made` by RomM's clock,
    /// answering the hash of what is here now — what this device's next sync will read — and the
    /// files it was written to.
    pub(crate) fn put(&self, bytes: &[u8], made: Option<SystemTime>, server_name: &str) -> Result<(String, Vec<PathBuf>), String> {
        match &self.place {
            Place::File(path) => {
                super::write_atomic(path, bytes).map_err(|e| e.to_string())?;
                // RomM's time rather than now: a later conflict weighs when the progress was made,
                // not when it was copied here.
                if let Some(time) = made
                    && let Ok(file) = fs::File::options().write(true).open(path)
                {
                    let _ = file.set_modified(time);
                }
                Ok((hash::file(bytes), vec![path.clone()]))
            }
            Place::Set(bundle) => {
                let set = standalone::unpack(bytes, &bundle.target, bundle.folder, &bundle.files)?;
                let written = set.iter().map(|(relative, _)| bundle.target.join(relative)).collect();
                Ok((hash::set(&set), written))
            }
            Place::Sigil(unit) => unit.put(bytes, made, server_name),
        }
    }

    /// The save as it is here right now, read once — what a channel push decides from and carries
    /// in the same breath. None when this device holds none of this game's saves.
    ///
    /// [`Thread::held`] answers the same question without the bytes, which is what reading an
    /// agreement needs: a hash to compare, with nothing carried.
    pub(crate) fn local(&self) -> Result<Option<units::Packed>, String> {
        match &self.place {
            Place::File(path) => match fs::read(path) {
                Ok(bytes) => {
                    let hash = hash::file(&bytes);
                    // A battery save is the emulator's own file, whatever form it keeps it in.
                    let format = crate::romm::models::SaveFormat::Native;
                    Ok(Some(units::Packed { bytes, hash, modified: modified(path), format, disagreement: None }))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.to_string()),
            },
            Place::Set(bundle) => {
                let set = standalone::read_set(&bundle.files).map_err(|e| e.to_string())?;
                if set.is_empty() {
                    return Ok(None);
                }
                let modified = bundle.files.iter().filter_map(|(_, p)| modified(p)).max();
                let hash = hash::set(&set);
                let bytes = standalone::pack(&set).map_err(|e| format!("could not zip it ({e})"))?;
                // The shape before sigil: the save folder's own files under their own names.
                let format = crate::romm::models::SaveFormat::Native;
                Ok(Some(units::Packed { bytes, hash, modified, format, disagreement: None }))
            }
            Place::Sigil(unit) => unit.content(),
        }
    }

    /// How the save travels, as RomM names it, for the `bytes` [`Thread::local`] read.
    ///
    /// RomM checks the shape against the bytes — a `SINGLE` save goes raw, a `MULTI` or `FOLDER`
    /// one as a zip — and refuses a push where the two disagree, so the answer has to describe
    /// what is actually being sent.
    ///
    /// A unit resolved as holding nothing that has since been written has no shape of its own to
    /// give, and the bytes decide: a zip is read as `MULTI` rather than `FOLDER`, which RomM's own
    /// check cannot tell apart anyway. Guessing there is better than refusing to sync a save that
    /// is plainly here.
    pub(crate) fn shape(&self, bytes: &[u8]) -> crate::romm::models::SaveShape {
        use crate::romm::models::SaveShape;
        let zipped = |bytes: &[u8]| if hash::zip_entries(bytes).is_some() { SaveShape::Multi } else { SaveShape::Single };
        match &self.place {
            // A battery save is one file, as it is on disk.
            Place::File(_) => SaveShape::Single,
            Place::Set(bundle) if bundle.folder => SaveShape::Folder,
            Place::Set(_) => SaveShape::Multi,
            Place::Sigil(unit) => match unit.shape {
                crate::sigil::Shape::Single => SaveShape::Single,
                crate::sigil::Shape::Multi => SaveShape::Multi,
                crate::sigil::Shape::Folder => SaveShape::Folder,
                crate::sigil::Shape::None => zipped(bytes),
            },
        }
    }

    /// The files this device's copy is held in, for taking it off the disk.
    ///
    /// Only the game's own. A save kept on a volume other games are on too — a memory card, a
    /// backup RAM file — cannot be taken off without taking theirs with it, so one of those is
    /// refused in words rather than half removed.
    pub(crate) fn own_files(&self) -> Result<Vec<PathBuf>, String> {
        match &self.place {
            Place::File(path) => Ok(vec![path.clone()]),
            Place::Set(bundle) => Ok(bundle.files.iter().map(|(_, path)| path.clone()).collect()),
            Place::Sigil(unit) => unit.own_files().map_err(|volume| {
                let named = volume.file_name().map_or_else(|| volume.display().to_string(), |n| n.to_string_lossy().into_owned());
                format!("its saves are kept on {named}, which other games are on too, so they cannot be set aside on their own")
            }),
        }
    }

    /// The local copy as one blob, for `save-backups/`: the file, or the set zipped.
    pub(crate) fn snapshot(&self) -> Result<Vec<u8>, String> {
        match &self.place {
            Place::File(path) => fs::read(path).map_err(|e| e.to_string()),
            Place::Set(bundle) => {
                let set = standalone::read_set(&bundle.files).map_err(|e| e.to_string())?;
                standalone::pack(&set).map_err(|e| format!("could not zip a copy ({e})"))
            }
            Place::Sigil(unit) => unit.snapshot(),
        }
    }

}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Take `paths` off the disk: every file that went, and why each that did not.
///
/// A file already gone is no failure — what is wanted is that none is left, not that this is what
/// removed it — and one that will not go does not stop the rest. Going on past a failure is
/// deliberate: a save left half here reads to the next sync as progress and goes up, where one
/// left wholly gone reads as nothing and comes back down from the playthrough it was in.
pub(super) fn take_off(paths: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let (mut gone, mut stuck) = (Vec::new(), Vec::new());
    for path in paths {
        match fs::remove_file(path) {
            Ok(()) => gone.push(path.clone()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => stuck.push(format!("{} ({e})", path.display())),
        }
    }
    (gone, stuck)
}

/// Write `bytes` into `dir` as `<milliseconds> <name>`, so the copies sort by when they were made.
///
/// Never over a copy already there: a second one of the same save in the same millisecond — a
/// conflict settled for two of a game's save folders in one run — takes the next free name, because
/// the whole point of the folder is that what it holds is the only copy left of something.
pub(super) fn back_up(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for n in 0..=1000u32 {
        let kept = match n {
            0 => dir.join(format!("{stamp} {name}")),
            n => dir.join(format!("{stamp} ({n}) {name}")),
        };
        match fs::OpenOptions::new().create_new(true).write(true).open(&kept) {
            Ok(mut file) => {
                std::io::Write::write_all(&mut file, bytes).map_err(|e| e.to_string())?;
                file.sync_all().map_err(|e| e.to_string())?;
                return Ok(kept);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 1000 => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("the backups folder already holds a thousand copies made this millisecond".into())
}

/// How many copies of one save `save-backups/` keeps, and how long every copy is kept whatever else
/// is in there.
const KEEP_COPIES: usize = 10;
const KEEP_FOR: Duration = Duration::from_secs(7 * 24 * 3600);

/// Trim `save-backups/`: of one save's copies, the newest [`KEEP_COPIES`] stay, and so does every
/// copy made within the last [`KEEP_FOR`] however many there are.
///
/// Nothing else ever cleared the folder, and a device that settles a conflict or takes a download
/// over something now leaves a copy each time — on a Deck's drive that adds up. But what is in there
/// can be the last copy of a save, so one goes only once ten newer copies of that same save are
/// there and a week has passed. Called at the end of a sync, where a failure costs nothing.
pub(super) fn prune_backups(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut per_save: HashMap<String, Vec<(u128, PathBuf)>> = HashMap::new();
    for entry in entries.flatten() {
        let Some((made, save)) = copy_of(&entry.file_name().to_string_lossy()) else { continue };
        per_save.entry(save).or_default().push((made, entry.path()));
    }
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let keep_after = now.saturating_sub(KEEP_FOR.as_millis());
    for copies in per_save.values_mut() {
        copies.sort_unstable_by_key(|(made, _)| std::cmp::Reverse(*made));
        for (made, path) in copies.iter().skip(KEEP_COPIES) {
            if *made < keep_after {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// A copy's name read back: when it was made, and which save it is a copy of. None for anything in
/// the folder this app did not put there, which is then left alone.
fn copy_of(name: &str) -> Option<(u128, String)> {
    let (stamp, rest) = name.split_once(' ')?;
    let made: u128 = stamp.parse().ok()?;
    // `<millis> (2) <name>`, the second copy of one save made in one millisecond.
    let save = rest.strip_prefix('(').and_then(|r| r.split_once(") ")).map_or(rest, |(_, name)| name);
    Some((made, save.to_string()))
}

/// The one sync running at a time on this device, across processes: the window, a launch's
/// `deckhand pre`/`post`, ES-DE's hooks. Two runs writing one index would each record half of what
/// happened, and two pushing one playthrough would branch it against itself.
pub struct Exclusive(#[allow(dead_code)] fs::File);

/// Wait for the sync lock in `store`, for up to two minutes. A filesystem that cannot lock is let
/// through unlocked rather than stopping every sync.
pub async fn exclusive(store: &Path) -> Result<Exclusive, String> {
    let path = store.join("sync.lock");
    tokio::task::spawn_blocking(move || {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
        }
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| format!("can't open {}: {e}", path.display()))?;
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Exclusive(file)),
                Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(200));
                }
                Err(fs::TryLockError::WouldBlock) => return Err("another Deckhand sync is still running".to_string()),
                Err(fs::TryLockError::Error(_)) => return Ok(Exclusive(file)),
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
}
