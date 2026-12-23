//! The versions of a game RomM keeps inside its folder: a hack, a translation, or a patch that makes
//! one.
//!
//! RomM has two ways to keep a hack. As a rom of its own it is a sibling of the game it is made from,
//! and the library shows it as one more build. Filed in the game's folder instead — `hack/`,
//! `translation/`, `patch/` — it is one of that rom's *files*, with no rom id: to RomM it is something
//! kept beside the game, as a manual is. To a player it is a version of the game like any other, so
//! that is what it is here: offered where the other builds are, started by the same Play button, and
//! keeping saves of its own.
//!
//! # Its id
//!
//! Everything on this device goes by rom id, and a version has none to go by. It gets one of its own:
//! its file's id, made negative. RomM's ids are positive and are never given out twice, so this can
//! neither be a rom nor become one, and it stays the same for as long as RomM keeps the file: a
//! rescan matches a file by its place and then by its content before giving it a new id.
//!
//! What it must never do is reach RomM. A request about the *game* — what it is, that it is being
//! played — goes by the rom the version is inside ([`Inside::rom_id`], [`super::Installed::rom`]),
//! and one about its *saves* by its file ([`key_of`]): RomM keeps a save channel per file, which is
//! what gives a hack playthroughs that the game it was made from never sees.
//!
//! # Its name
//!
//! An emulator names a save after the file it loaded, so a hack called what the game is called would
//! share the game's saves on disk whatever RomM kept apart. Each version therefore starts from a file
//! named like no other build of its game — see [`Inside::name`].
//!
//! # Patches
//!
//! A ready-made hack is fetched as it is. A patch is not a game, and RomM has a patcher: it puts the
//! patch on the game's own file and answers with the result, so this asks for that and keeps no patch
//! at all ([`crate::romm::RommClient::download_patched`]).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::layout::{self, extension, safe_name};
use super::fetch::{PROGRESS_INTERVAL, make_dir, room_for, still_the_game, system_dir};
use super::{choice, detect, extract, Installed, Phase, QueueItem};
use crate::config::Connection;
use crate::romm::models::{ChannelKey, RomDetail, RomFile};
use crate::romm::RommClient;
use crate::sync::names;

/// This device's id for the version RomM keeps as the file `file`.
pub fn id_of(file: i64) -> i64 {
    -file
}

/// Whether `id` is a version's rather than a rom's.
pub fn is_version(id: i64) -> bool {
    id < 0
}

/// RomM's id for the file a version is — None for a rom's id.
pub fn file_of(id: i64) -> Option<i64> {
    is_version(id).then_some(-id)
}

/// What a version's save channels are keyed by: its file. None for a rom, whose key is RomM's to say
/// ([`RomDetail::channel_key`]).
pub fn key_of(id: i64) -> Option<ChannelKey> {
    file_of(id).map(ChannelKey::RomFile)
}

/// Where a version is on RomM, and what it is called here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inside {
    /// The rom whose folder it is in.
    pub rom_id: i64,
    /// The name of the file it starts from, without its extension: the name RomM has it under, with
    /// what it is added where another build of the game goes by that already.
    pub name: String,
    /// For a patch, the game's own file it goes on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onto: Option<i64>,
}

/// One version inside a game's folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Version {
    pub id: i64,
    /// "Hack · Redux", "Translation · T+Eng".
    pub label: String,
    /// The file it is on RomM.
    pub detail: String,
    /// The files it is made of, by RomM's id: the game, or its disc images with their tracks, or the
    /// patch.
    pub files: Vec<i64>,
    pub bytes: u64,
    pub inside: Inside,
}

/// The folders whose games are versions. RomM's other categories are not: a demo, a prototype or a
/// mod is a thing beside the game, and stays among its extras.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Kind {
    Hack,
    Translation,
    Patch,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Hack => "Hack",
            Kind::Translation => "Translation",
            Kind::Patch => "Patch",
        }
    }
}

/// The patch formats RomM's patcher takes, by extension — its `SUPPORTED_PATCH_EXTENSIONS`.
const PATCHES: [&str; 10] = ["ips", "ups", "bps", "ppf", "rup", "aps", "bdf", "pmsr", "vcdiff", "xdelta"];

/// What a patch can't be put on: archives RomM's patcher does not open, and formats that pack a disc
/// or a card, inside which nothing is where the patch expects it.
const UNPATCHABLE: [&str; 24] = [
    "7z", "rar", "gz", "xz", "bz2", "zst", "tar", "chd", "cso", "ciso", "zso", "rvz", "wbfs", "wia", "gcz", "pbp", "nsp", "nsz",
    "xci", "xcz", "pkg", "cue", "gdi", "m3u",
];

/// What sits beside a hack in its folder and is not one: its notes and its pictures, besides what
/// [`detect::not_a_game`] knows.
const BESIDE_IT: [&str; 16] = [
    "pdf", "htm", "html", "md", "doc", "docx", "rtf", "url", "gif", "bmp", "webp", "xml", "json", "ini", "cfg", "db",
];

/// What a disc is made of, besides the file an emulator is pointed at.
const TRACKS: [&str; 11] = ["bin", "img", "raw", "sub", "wav", "ape", "flac", "ogg", "ccd", "mds", "sbi"];

fn is_patch(name: &str) -> bool {
    PATCHES.contains(&extension(name).as_str())
}

/// Whether a file in a hack's folder can be the hack.
fn is_playable(name: &str) -> bool {
    let ext = extension(name);
    !ext.is_empty() && !is_patch(name) && !detect::not_a_game(name) && !BESIDE_IT.contains(&ext.as_str())
}

/// A version before it has a name: what it is, and the files it is made of, the one it starts from
/// first.
struct Found<'a> {
    kind: Kind,
    entry: &'a RomFile,
    files: Vec<&'a RomFile>,
    /// What to call it, off RomM's name for it: a disc set's without the disc.
    stem: String,
    onto: Option<&'a RomFile>,
}

/// The versions inside a game's folder, ready-made ones first — `detail` being RomM's word on the
/// rom, and `builds` every build of its game with its file name.
///
/// Only what can be started as it is, or patched into being: a folder's notes and pictures are not
/// versions, and neither is a game kept as a folder tree of its own below `hack/`, which nothing here
/// can tell the start of. Those stay among the game's extras.
pub fn versions(detail: &RomDetail, builds: &[(i64, String)]) -> Vec<Version> {
    let mut found = ready_made(detail);
    found.extend(patches(detail));
    // Named in the order RomM gave the files their ids, so that a hack added later never takes the
    // name one here already has.
    found.sort_by_key(|f| f.entry.id);

    let own = detail.stamp().map(|s| s.stem).unwrap_or_default();
    let mut taken: HashSet<String> = builds
        .iter()
        .map(|(_, stem)| stem.as_str())
        .chain([own.as_str(), detail.name.as_deref().unwrap_or_default()])
        .chain(detail.files.iter().filter(|f| f.is_game()).map(|f| choice::stem(&f.file_name)))
        .flat_map(|stem| [safe_name(stem).to_lowercase(), safe_name(&names::without_disc(stem)).to_lowercase()])
        .collect();
    let mut labels: HashMap<String, usize> = HashMap::new();
    for one in &found {
        *labels.entry(label(one, &own)).or_default() += 1;
    }

    let mut used: HashSet<String> = HashSet::new();
    let mut versions: Vec<(Kind, String, Version)> = found
        .into_iter()
        .map(|one| {
            let stem = safe_name(&one.stem);
            let word = one.kind.word();
            let name = std::iter::once(stem.clone())
                .chain(std::iter::once(format!("{stem} ({word})")))
                .chain((2..).map(|n| format!("{stem} ({word} {n})")))
                .find(|name| !taken.contains(&name.to_lowercase()))
                .unwrap_or(stem);
            taken.insert(name.to_lowercase());
            // Two hacks the short label can't tell apart are called by their whole names.
            let short = label(&one, &own);
            let full = if labels.get(&short).is_some_and(|n| *n > 1) { format!("{word} · {}", one.stem) } else { short };
            let label = std::iter::once(full.clone())
                .chain((2..).map(|n| format!("{full} ({n})")))
                .find(|l| !used.contains(l))
                .unwrap_or(full);
            used.insert(label.clone());
            let version = Version {
                id: id_of(one.entry.id),
                label,
                detail: match one.onto {
                    Some(_) => format!("{} — RomM puts it on the game for you", one.entry.file_name),
                    None => one.entry.file_name.clone(),
                },
                files: one.files.iter().map(|f| f.id).collect(),
                // A patched game is about the size of the game.
                bytes: one.onto.map_or_else(|| one.files.iter().map(|f| f.size()).sum(), RomFile::size),
                inside: Inside { rom_id: detail.id, name, onto: one.onto.map(|f| f.id) },
            };
            (one.kind, choice::natural(&version.inside.name), version)
        })
        .collect();
    versions.sort_by(|a, b| {
        (a.2.inside.onto.is_some(), a.0, &a.1).cmp(&(b.2.inside.onto.is_some(), b.0, &b.1))
    });
    versions.into_iter().map(|(_, _, version)| version).collect()
}

/// The versions inside every build of one game: [`versions`] of each of `details`, with the build named
/// too where two builds have one of the same label.
pub fn of_game(details: &[RomDetail], builds: &[(i64, String)]) -> Vec<Version> {
    let each: Vec<Vec<Version>> = details.iter().map(|detail| versions(detail, builds)).collect();
    let mut labels: HashMap<String, usize> = HashMap::new();
    for version in each.iter().flatten() {
        *labels.entry(version.label.clone()).or_default() += 1;
    }
    let build = |rom_id: i64| builds.iter().find(|(id, _)| *id == rom_id).map(|(_, stem)| choice::build_label(stem));
    each.into_iter()
        .flatten()
        .map(|mut version| {
            if labels.get(&version.label).is_some_and(|n| *n > 1)
                && let Some(build) = build(version.inside.rom_id)
            {
                version.label = format!("{} · {build}", version.label);
            }
            version
        })
        .collect()
}

/// A file's folders below the game's own: `["hack", "Redux"]` for `…/hack/Redux/Game.sfc`.
fn folders<'a>(file: &'a RomFile, base: &str) -> Vec<&'a str> {
    let path = file.file_path.trim_matches('/');
    path.strip_prefix(base).unwrap_or_default().split('/').filter(|s| !s.is_empty()).collect()
}

/// The hacks and translations that are games already.
fn ready_made(detail: &RomDetail) -> Vec<Found<'_>> {
    let base = layout::base_path(detail);
    let kind_of = |file: &RomFile| match file.category.as_deref() {
        Some("hack") => Some(Kind::Hack),
        Some("translation") => Some(Kind::Translation),
        _ => None,
    };
    let filed: Vec<(Kind, Vec<&str>, &RomFile)> = detail
        .files
        .iter()
        .filter(|f| !f.missing_from_fs)
        .filter_map(|f| Some((kind_of(f)?, folders(f, &base), f)))
        .collect();
    // A folder with folders in it is a game kept as a tree, not a folder of games.
    let trees: HashSet<(Kind, &str)> = filed.iter().filter(|(_, at, _)| at.len() > 2).map(|(kind, at, _)| (*kind, at[1])).collect();
    let mut groups: Vec<(Kind, Vec<&str>, Vec<&RomFile>)> = Vec::new();
    for (kind, at, file) in filed {
        if at.get(1).is_some_and(|folder| trees.contains(&(kind, *folder))) {
            continue;
        }
        match groups.iter_mut().find(|(of, folder, _)| *of == kind && *folder == at) {
            Some((.., files)) => files.push(file),
            None => groups.push((kind, at, vec![file])),
        }
    }
    groups.into_iter().flat_map(|(kind, _, files)| games_of(kind, &files)).collect()
}

/// The games in one folder of hacks: each disc set with everything it is made of, and each other file
/// that can be started.
fn games_of<'a>(kind: Kind, files: &[&'a RomFile]) -> Vec<Found<'a>> {
    let files: Vec<&RomFile> = files.iter().copied().filter(|f| is_playable(&f.file_name)).collect();
    let find = |id: i64| files.iter().copied().find(|f| f.id == id);
    let mut found: Vec<Found<'a>> = Vec::new();
    let mut claimed: HashSet<i64> = HashSet::new();
    for image in choice::images(&files) {
        let Some(entry) = find(image.id) else { continue };
        claimed.extend(&image.files);
        // The file an emulator is pointed at first, whatever order RomM lists them in.
        let mut members: Vec<&RomFile> = image.files.iter().filter_map(|id| find(*id)).collect();
        members.sort_by_key(|f| f.id != entry.id);
        let own = choice::stem(&entry.file_name);
        let stem = names::without_disc(own);
        match found.iter_mut().find(|f| f.stem == stem && stem != own) {
            Some(set) => set.files.extend(members),
            None => found.push(Found { kind, entry, files: members, stem, onto: None }),
        }
    }
    // One disc of a set, alone, is a disc and keeps its number.
    let images = found.len();
    for one in &mut found {
        if choice::images(&one.files).len() == 1 {
            one.stem = choice::stem(&one.entry.file_name).to_string();
        }
    }
    for file in files.iter().copied().filter(|f| !claimed.contains(&f.id)) {
        // `track01.bin` beside a `.gdi`: the disc's, whatever it is called. Whose it is can only be
        // said where there is one disc.
        if images > 0 && TRACKS.contains(&extension(&file.file_name).as_str()) {
            if let [only] = found.as_mut_slice() {
                only.files.push(file);
            }
            continue;
        }
        found.push(Found { kind, entry: file, files: vec![file], stem: choice::stem(&file.file_name).to_string(), onto: None });
    }
    found
}

/// The patches RomM can put on the game: any it keeps with a game that is one file it can patch.
fn patches(detail: &RomDetail) -> Vec<Found<'_>> {
    let Some(game) = patchable(detail) else { return Vec::new() };
    let base = layout::base_path(detail);
    detail
        .files
        .iter()
        // RomM calls a file by its extension here before its folder, so one in `hack/` is a patch too.
        .filter(|f| f.category.as_deref() == Some("patch") && !f.missing_from_fs && is_patch(&f.file_name))
        .map(|file| {
            let folder = folders(file, &base).first().map(|f| f.to_lowercase()).unwrap_or_default();
            let kind = match folder.as_str() {
                "hack" | "hacks" => Kind::Hack,
                "translation" | "translations" => Kind::Translation,
                _ => Kind::Patch,
            };
            Found { kind, entry: file, files: vec![file], stem: choice::stem(&file.file_name).to_string(), onto: Some(game) }
        })
        .collect()
}

/// The game's own file, where it is one a patch can go on.
fn patchable(detail: &RomDetail) -> Option<&RomFile> {
    let mut games = detail.files.iter().filter(|f| f.is_game() && is_playable(&f.file_name));
    let only = games.next()?;
    let one = games.next().is_none() && !only.missing_from_fs && !UNPATCHABLE.contains(&extension(&only.file_name).as_str());
    one.then_some(only)
}

/// What a version is called beside the other builds: what it is, and what tells it from the game —
/// the tags the game's own name has not got, or its name where it goes by another.
fn label(one: &Found<'_>, own: &str) -> String {
    let word = one.kind.word();
    let (name, tags) = parts(&one.stem);
    let (own_name, own_tags) = parts(own);
    let says = if names::punctuation_free(name) == names::punctuation_free(own_name) || name.is_empty() {
        tags.iter().filter(|t| !own_tags.iter().any(|o| o.eq_ignore_ascii_case(t))).copied().collect::<Vec<_>>().join(" · ")
    } else {
        name.to_string()
    };
    if says.is_empty() || says.eq_ignore_ascii_case(word) { word.to_string() } else { format!("{word} · {says}") }
}

/// A file name's own name, and the tags after it: `Embers (USA) [T+Fre]` is Embers, with USA and T+Fre.
fn parts(stem: &str) -> (&str, Vec<&str>) {
    let end = stem.find(['(', '[']).unwrap_or(stem.len());
    let tags = stem[end..].split(['(', ')', '[', ']']).map(str::trim).filter(|t| !t.is_empty()).collect();
    (stem[..end].trim(), tags)
}

/// Takes what a download wrote away again when it is dropped before [`Written::keep`] — a download
/// that failed, or was cancelled, half way through a set of files. A `.part` stays, to carry on from.
struct Written {
    files: Vec<PathBuf>,
    /// The version's own folder, when it has one: gone too, once it is empty.
    folder: Option<PathBuf>,
}

impl Written {
    fn keep(mut self) {
        self.files.clear();
        self.folder = None;
    }
}

impl Drop for Written {
    fn drop(&mut self) {
        for file in &self.files {
            let _ = fs::remove_file(file);
        }
        if let Some(folder) = &self.folder {
            tidy(folder);
        }
    }
}

/// Remove the empty folders of `folder`, and it when that leaves it empty.
fn tidy(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.path().is_dir() {
            tidy(&entry.path());
        }
    }
    let _ = fs::remove_dir(folder);
}

/// The name a version already here goes by: its folder's, or its one file's.
fn name_of(record: &Installed) -> Option<String> {
    let first = record.files.first()?;
    Some(first.split_once('/').map_or_else(|| choice::stem(first), |(folder, _)| folder).to_string())
}

/// Whether a game here goes by `name` already: a file of that name whatever its extension, which is
/// what a save would be named after, or a folder with something in it. A save beside the games is not
/// one, and waits for the version it belongs to.
fn in_use(dir: &Path, name: &str) -> bool {
    let unfinished = |path: &Path| path.extension().is_some_and(|e| e == "part");
    let folder = fs::read_dir(dir.join(name)).is_ok_and(|mut all| all.any(|e| e.is_ok_and(|e| !unfinished(&e.path()))));
    folder
        || fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
            let path = e.path();
            path.file_stem().is_some_and(|s| s.eq_ignore_ascii_case(name))
                && !unfinished(&path)
                && !detect::not_a_game(&e.file_name().to_string_lossy())
                && path.is_file()
        })
}

/// Fetch a version — see [`super::fetch()`], whose half this is for an item with [`QueueItem::inside`].
///
/// One file goes in the platform folder as the game does; a disc set, and what an archive holds, go
/// in a folder of the version's own. Whatever it is, the file it starts from ends up with the
/// version's name ([`Inside::name`]).
pub(super) async fn fetch(
    client: &RommClient,
    conn: &Connection,
    roms_root: &Path,
    item: &QueueItem,
    inside: &Inside,
    existing: Option<&Installed>,
    mut progress: impl FnMut(Phase),
) -> Result<Installed, String> {
    let detail = client.fetch_rom_detail(conn, inside.rom_id).await.map_err(|e| e.to_string())?;
    let stamp = detail.stamp();
    still_the_game(item, &detail, stamp.as_ref())?;
    let find = |id: i64| detail.files.iter().find(|f| f.id == id && !f.missing_from_fs);
    let gone = || "RomM no longer has the files of this version — open the game again to choose".to_string();
    let ids = item.files.clone().unwrap_or_else(|| file_of(item.rom_id).into_iter().collect());
    let files: Vec<&RomFile> = ids.iter().map(|id| find(*id)).collect::<Option<_>>().filter(|f: &Vec<_>| !f.is_empty()).ok_or_else(gone)?;
    let onto = match inside.onto {
        Some(id) => Some(find(id).ok_or_else(gone)?),
        None => None,
    };

    let slug = detail.platform_slug.clone().unwrap_or_else(|| item.system_id.clone());
    let dir = system_dir(roms_root, &slug);
    make_dir(&dir)?;
    // What a patched game arrives as is the game's own file: RomM opens a `.zip` and closes it again.
    let first = onto.unwrap_or(files[0]);
    let single = onto.is_some() || files.len() == 1;
    let archive = extract::is_archive(&first.file_name);
    let unpacks = single && archive && !extract::keeps_archives(&slug);
    // What it is called already, when it is here: its saves are named after that.
    let name = existing.filter(|e| e.dir == dir).and_then(name_of).unwrap_or_else(|| {
        std::iter::once(inside.name.clone())
            .chain((2..).map(|n| format!("{} ({n})", inside.name)))
            .find(|name| !in_use(&dir, name))
            .unwrap_or_else(|| inside.name.clone())
    });
    // An arcade set is known to its emulator by its file name, so it keeps that in a folder instead.
    let keeps_name = archive && !unpacks && choice::stem(&first.file_name) != name;
    let folder = (!single || unpacks || keeps_name).then(|| name.clone());
    let place = |file: &RomFile| match &folder {
        Some(folder) => format!("{folder}/{}", safe_name(&file.file_name)),
        None => format!("{name}.{}", extension(&first.file_name)),
    };

    let total: u64 = onto.map_or_else(|| files.iter().map(|f| f.size()).sum(), RomFile::size);
    room_for(&dir, if unpacks { total * 2 } else { total })?;
    let total = total.max(1);
    let mut written = Written { files: Vec::new(), folder: folder.as_ref().map(|f| dir.join(f)) };
    let mut last_report = Instant::now() - PROGRESS_INTERVAL;
    let mut done = 0u64;
    let mut report = |done: u64| {
        if last_report.elapsed() >= PROGRESS_INTERVAL {
            last_report = Instant::now();
            progress(Phase::Fetching((done as f32 / total as f32).clamp(0.0, 1.0)));
        }
    };
    let mut here: Vec<String> = Vec::new();
    let mut ill_fitting = false;
    if let Some(game) = onto {
        let relative = place(game);
        let fits = client
            .download_patched(conn, game.id, files[0].id, &dir.join(&relative), &mut report)
            .await
            .map_err(|e| e.to_string())?;
        ill_fitting = !fits;
        written.files.push(dir.join(&relative));
        here.push(relative);
    } else {
        for file in &files {
            let relative = place(file);
            client
                .download_file(conn, detail.id, file, &dir.join(&relative), |copied| report(done + copied))
                .await
                .map_err(|e| format!("{}: {e}", file.file_name))?;
            done += file.size();
            written.files.push(dir.join(&relative));
            here.push(relative);
        }
    }
    progress(Phase::Fetching(1.0));

    if unpacks {
        let archive = dir.join(&here[0]);
        let own = dir.join(&name);
        let mut last = Instant::now() - PROGRESS_INTERVAL;
        let unpacked = tokio::task::block_in_place(|| {
            extract::unpack(&archive, &|p| p.starts_with(&own), &mut |fraction| {
                if last.elapsed() >= PROGRESS_INTERVAL {
                    last = Instant::now();
                    progress(Phase::Unpacking(fraction));
                }
            })
        });
        match unpacked {
            Ok(unpacked) => {
                let _ = fs::remove_file(&archive);
                here = unpacked
                    .iter()
                    .filter_map(|p| p.strip_prefix(&dir).ok())
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .collect();
                written.files = unpacked;
            }
            // Kept as it came, as a game is — see `super::fetch`.
            Err(extract::Failure::Unreadable(why)) => eprintln!("deckhand: kept {} as it came — {why}", here[0]),
            Err(extract::Failure::Device(why)) => return Err(why),
        }
        // A `.zip` in a hack's folder is as likely to hold the patch and its notes.
        if !here.iter().any(|f| is_playable(f)) {
            return Err(match here.iter().any(|f| is_patch(f)) {
                true => format!(
                    "{} holds a patch, not a game — put the patch itself in the game's folder on RomM, and RomM can apply it",
                    first.file_name
                ),
                false => format!("{} holds no game", first.file_name),
            });
        }
    }

    // The playlist of a disc set, which is then what starts.
    if let Some(folder) = &folder {
        let discs: Vec<String> = here
            .iter()
            .filter(|f| extension(f) != "m3u")
            .map(|f| f.strip_prefix(&format!("{folder}/")).unwrap_or(f).to_string())
            .collect();
        if let Some(content) = layout::m3u_content(&discs) {
            let playlist = format!("{folder}/{name}.m3u");
            fs::write(dir.join(&playlist), content).map_err(|e| format!("can't write {playlist}: {e}"))?;
            here.retain(|f| extension(f) != "m3u");
            written.files.push(dir.join(&playlist));
            here.push(playlist);
        }
    }

    let mut record = Installed {
        host: String::new(),
        rom_id: item.rom_id,
        inside: Some(inside.rom_id),
        title: item.title.clone(),
        system_id: item.system_id.clone(),
        platform_id: detail.platform_id,
        dir,
        files: here,
        source_files: ids,
        build: item.build.clone(),
        stamp,
        ill_fitting,
        installed_at: existing
            .and_then(|e| e.installed_at.clone())
            .or_else(|| Some(crate::timestamps::format_timestamp(std::time::SystemTime::now()))),
        played_at: existing.and_then(|e| e.played_at.clone()),
        pinned: existing.is_some_and(|e| e.pinned),
        ..Default::default()
    };
    if !keeps_name {
        name_the_start(&mut record, &name);
    }
    record.bytes = record.paths().filter_map(|p| fs::metadata(p).ok()).map(|m| m.len()).sum();
    written.keep();
    progress(Phase::Unpacking(1.0));
    Ok(record)
}

/// Give the file `record` starts from the name `name`, when it came with another: what an archive
/// held, or a disc's `.cue`. A save is named after it.
///
/// Left as it is where another file of the disc goes by its name, as a `.ccd` does to its `.img`.
fn name_the_start(record: &mut Installed, name: &str) {
    let start = crate::emulators::target(record);
    let Ok(inside) = start.strip_prefix(&record.dir) else { return };
    let inside = inside.to_string_lossy().replace('\\', "/");
    let Some(at) = record.files.iter().position(|f| *f == inside) else { return };
    let ext = extension(&inside);
    let paired = ["img", "mdf"].contains(&ext.as_str());
    if paired || start.file_stem().is_some_and(|s| s == name) {
        return;
    }
    let to = match inside.rsplit_once('/') {
        Some((folder, _)) => format!("{folder}/{name}.{ext}"),
        None => format!("{name}.{ext}"),
    };
    let target = record.dir.join(&to);
    if !target.exists() && fs::rename(&start, &target).is_ok() {
        record.files[at] = to;
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::testing::stub_server;

    /// A game RomM keeps in a folder of its own, `Golden Tactics`: each file its id, the folder below
    /// the game's, its name and its bytes. RomM's category is the first folder's name — but a patch's,
    /// which it goes by the extension for.
    fn romm(id: i64, platform: &str, files: &[(i64, &str, &str, usize)]) -> RomDetail {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": "Golden Tactics",
            "fs_name": "Golden Tactics (USA)",
            "fs_name_no_ext": "Golden Tactics (USA)",
            "fs_path": format!("roms/{platform}"),
            "platform_slug": platform,
            "files": files.iter().map(|(file, folder, name, size)| serde_json::json!({
                "id": file,
                "file_name": name,
                "file_size_bytes": size,
                "category": match folder.split('/').next() {
                    _ if is_patch(name) => "patch",
                    None | Some("") => "game",
                    Some(folder) => folder,
                },
                "file_path": format!("roms/{platform}/Golden Tactics (USA)/{folder}").trim_end_matches('/'),
            })).collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    fn labels(versions: &[Version]) -> Vec<&str> {
        versions.iter().map(|v| v.label.as_str()).collect()
    }

    fn names(versions: &[Version]) -> Vec<&str> {
        versions.iter().map(|v| v.inside.name.as_str()).collect()
    }

    const USA: &str = "Golden Tactics (USA)";

    #[test]
    fn a_versions_id_is_its_files_and_no_roms() {
        assert_eq!(id_of(52), -52);
        assert!(is_version(-52) && !is_version(52));
        assert_eq!(file_of(-52), Some(52));
        assert_eq!(key_of(-52), Some(ChannelKey::RomFile(52)), "its saves go by the file");
        assert_eq!(key_of(52), None);
    }

    #[test]
    fn the_hacks_and_translations_in_a_games_folder_are_versions_of_it_and_the_rest_is_not() {
        let detail = romm(
            5,
            "snes",
            &[
                (50, "", "Golden Tactics (USA).sfc", 100),
                (51, "hack", "Golden Tactics (USA) (Redux).sfc", 120),
                (52, "translation", "Golden Tactics (USA) [T+Fre].sfc", 110),
                (53, "hack", "readme.txt", 1),
                (54, "hack", "box.png", 1),
                (55, "manual", "Golden Tactics (USA).pdf", 9),
                (56, "demo", "Golden Tactics (USA) (Demo).sfc", 50),
            ],
        );
        let found = versions(&detail, &[(5, USA.into())]);
        assert_eq!(labels(&found), ["Hack · Redux", "Translation · T+Fre"]);
        assert_eq!(names(&found), ["Golden Tactics (USA) (Redux)", "Golden Tactics (USA) [T+Fre]"]);
        assert_eq!((found[0].id, found[0].bytes, &found[0].files[..]), (-51, 120, &[51][..]));
        assert_eq!(found[0].inside, Inside { rom_id: 5, name: "Golden Tactics (USA) (Redux)".into(), onto: None });
        assert!(versions(&romm(5, "snes", &[(50, "", "Golden Tactics (USA).sfc", 100)]), &[]).is_empty());
    }

    /// An emulator names a save after the file it loads, so no two builds of a game may start from
    /// files of one name.
    #[test]
    fn a_hack_named_as_the_game_is_gets_a_name_of_its_own() {
        let detail = romm(
            5,
            "snes",
            &[
                (50, "", "Golden Tactics (USA).sfc", 100),
                (51, "hack", "Golden Tactics (USA).sfc", 120),
                (52, "translation", "golden tactics (usa).smc", 110),
                (53, "hack/Hard", "Golden Tactics (Europe).sfc", 110),
            ],
        );
        let builds = [(5, USA.to_string()), (6, "Golden Tactics (Europe)".to_string())];
        let found = versions(&detail, &builds);
        assert_eq!(names(&found), ["Golden Tactics (Europe) (Hack)", "Golden Tactics (USA) (Hack)", "golden tactics (usa) (Translation)"]);
        let unique: HashSet<String> = found.iter().map(|v| v.inside.name.to_lowercase()).collect();
        assert_eq!(unique.len(), 3);
        assert_eq!(labels(&found), ["Hack · Europe", "Hack", "Translation"]);

        // One more hack on RomM takes nothing from those already here.
        let mut more = detail.clone();
        more.files.insert(1, RomFile { id: 60, ..more.files[1].clone() });
        let again = versions(&more, &builds);
        let name_of = |id: i64| again.iter().find(|v| v.id == id).unwrap().inside.name.clone();
        assert_eq!((name_of(-51), name_of(-60)), ("Golden Tactics (USA) (Hack)".into(), "Golden Tactics (USA) (Hack 2)".into()));
    }

    #[test]
    fn a_hack_on_discs_is_one_version_with_everything_it_is_made_of() {
        let detail = romm(
            5,
            "psx",
            &[
                (50, "", "Golden Tactics (USA).chd", 100),
                (51, "hack", "Golden Tactics (Redux) (Disc 1).cue", 1),
                (52, "hack", "Golden Tactics (Redux) (Disc 1).bin", 60),
                (53, "hack", "Golden Tactics (Redux) (Disc 2).cue", 1),
                (54, "hack", "Golden Tactics (Redux) (Disc 2).bin", 70),
                (55, "hack/Lite", "Golden Tactics (Lite).cue", 1),
                (56, "hack/Lite", "Golden Tactics (Lite).bin", 30),
            ],
        );
        let found = versions(&detail, &[(5, USA.into())]);
        assert_eq!(labels(&found), ["Hack · Lite", "Hack · Redux"]);
        assert_eq!((&found[0].files[..], found[0].bytes), (&[55, 56][..], 31));
        assert_eq!((&found[1].files[..], found[1].bytes), (&[51, 52, 53, 54][..], 132));
        assert_eq!(found[1].id, -51, "its first disc's file");
        assert_eq!(found[1].inside.name, "Golden Tactics (Redux)");
    }

    #[test]
    fn a_patch_is_a_version_where_romm_can_put_it_on_the_game() {
        let patches: [(i64, &str, &str, usize); 3] =
            [(51, "patch", "Redux.bps", 3), (52, "hack", "Hard Mode.ips", 4), (53, "translation", "French.xdelta", 5)];
        let with = |game: &[(i64, &'static str, &'static str, usize)]| versions(&romm(5, "snes", &[game, &patches].concat()), &[(5, USA.into())]);
        let found = with(&[(50, "", "Golden Tactics (USA).sfc", 100)]);
        assert_eq!(labels(&found), ["Hack · Hard Mode", "Translation · French", "Patch · Redux"]);
        assert!(found.iter().all(|v| v.inside.onto == Some(50) && v.bytes == 100), "{found:?}");
        assert_eq!(found[2].files, [51]);
        // Nothing for one to go on: a packed disc, an archive RomM doesn't open, or more than one file.
        assert!(with(&[(50, "", "Golden Tactics (USA).chd", 100)]).is_empty());
        assert!(with(&[(50, "", "Golden Tactics (USA).7z", 100)]).is_empty());
        assert!(with(&[(50, "", "Golden Tactics (USA).bin", 100), (49, "", "Golden Tactics (USA) (Disc 2).bin", 100)]).is_empty());
        assert_eq!(with(&[(50, "", "Golden Tactics (USA).zip", 100)]).len(), 3);
    }

    #[test]
    fn a_hack_two_builds_both_have_says_which_it_is_made_from() {
        let usa = romm(5, "snes", &[(50, "", "Golden Tactics (USA).sfc", 1), (51, "hack", "Golden Tactics (Redux).sfc", 1)]);
        let europe = romm(6, "snes", &[(60, "", "Golden Tactics (Europe).sfc", 1), (61, "hack", "Golden Tactics (Redux).sfc", 1)]);
        let builds = [(5, USA.to_string()), (6, "Golden Tactics (Europe)".to_string())];
        assert_eq!(labels(&of_game(&[usa.clone(), europe], &builds)), ["Hack · Redux · USA", "Hack · Redux · Europe"]);
        assert_eq!(labels(&of_game(&[usa], &builds)), ["Hack · Redux"]);
    }

    // ---- Fetching one ---------------------------------------------------------------------------

    struct Root(PathBuf);

    impl Root {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("deckhand-patched-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn read(&self, file: &str) -> Vec<u8> {
            fs::read(self.0.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn connection(host: &str) -> Connection {
        Connection { host: host.into(), token: "rmm_test".into(), insecure: false, token_id: None, token_name: None, device_id: None }
    }

    /// The queue's item for the version `id` of `detail`.
    fn item(detail: &RomDetail, id: i64) -> QueueItem {
        let version = versions(detail, &[]).into_iter().find(|v| v.id == id).expect("a version of that id");
        QueueItem {
            rom_id: version.id,
            system_id: detail.platform_slug.clone().unwrap(),
            title: "Golden Tactics".into(),
            build: Some(version.label),
            files: Some(version.files),
            inside: Some(version.inside),
            ..Default::default()
        }
    }

    async fn get(host: &str, root: &Root, item: &QueueItem, existing: Option<Installed>) -> Result<Installed, String> {
        super::super::fetch(&RommClient::new().unwrap(), &connection(host), &root.0, item, existing, |_| {}).await
    }

    fn json(detail: &serde_json::Value) -> Vec<u8> {
        detail.to_string().into_bytes()
    }

    /// `detail` as RomM sends it.
    fn sent(files: &[(i64, &str, &str, usize)], platform: &str) -> Vec<u8> {
        let files: Vec<serde_json::Value> = files
            .iter()
            .map(|(id, folder, name, size)| {
                let category = if is_patch(name) { "patch" } else if folder.is_empty() { "game" } else { folder };
                serde_json::json!({
                    "id": id, "file_name": name, "file_size_bytes": size, "category": category,
                    "file_path": format!("roms/{platform}/{USA}/{folder}").trim_end_matches('/'),
                })
            })
            .collect();
        json(&serde_json::json!({
            "id": 5, "name": "Golden Tactics", "fs_name": USA, "fs_name_no_ext": USA, "fs_path": format!("roms/{platform}"),
            "platform_slug": platform, "platform_id": 3, "files": files,
        }))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hack_lands_beside_the_game_under_its_own_name_and_again_under_the_same_one() {
        let files = [(50, "", "Golden Tactics (USA).sfc", 4), (51, "hack", "Golden Tactics (USA).sfc", 4)];
        let host = stub_server::start_bytes(vec![("GET file_ids=51", 200, b"hack".to_vec()), ("GET /api/roms/5", 200, sent(&files, "snes"))]).await;
        let root = Root::new("beside");
        fs::create_dir_all(root.0.join("snes")).unwrap();
        fs::write(root.0.join("snes/Golden Tactics (USA).sfc"), b"game").unwrap();
        let wanted = item(&romm(5, "snes", &files), -51);
        let installed = get(&host, &root, &wanted, None).await.unwrap();

        assert_eq!(installed.files, ["Golden Tactics (USA) (Hack).sfc"]);
        assert_eq!(root.read("snes/Golden Tactics (USA) (Hack).sfc"), b"hack");
        assert_eq!(root.read("snes/Golden Tactics (USA).sfc"), b"game", "the game is as it was");
        assert_eq!((installed.rom_id, installed.inside, installed.rom(), installed.platform_id), (-51, Some(5), 5, Some(3)));
        assert_eq!(installed.name(), "Golden Tactics — Hack");
        assert!(!installed.ill_fitting);

        // Fetched again, it goes over itself: its saves are named after it.
        let kept = Installed { pinned: true, played_at: Some("2026-12-01T10:00:00Z".into()), ..installed };
        let again = get(&host, &root, &wanted, Some(kept.clone())).await.unwrap();
        assert_eq!(again.files, kept.files);
        assert!(again.pinned && again.played_at == kept.played_at);

        // Another game of that name, which nothing here put there, is not written over.
        let twice = Root::new("not-over");
        fs::create_dir_all(twice.0.join("snes")).unwrap();
        fs::write(twice.0.join("snes/Golden Tactics (USA) (Hack).smc"), b"mine").unwrap();
        assert_eq!(get(&host, &twice, &wanted, None).await.unwrap().files, ["Golden Tactics (USA) (Hack) (2).sfc"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hack_on_two_discs_gets_a_folder_and_a_playlist_that_starts_it() {
        let files = [
            (50, "", "Golden Tactics (USA).chd", 4),
            (51, "hack", "Golden Tactics (Redux) (Disc 1).chd", 2),
            (52, "hack", "Golden Tactics (Redux) (Disc 2).chd", 2),
        ];
        let host = stub_server::start_bytes(vec![
            ("GET file_ids=51", 200, b"d1".to_vec()),
            ("GET file_ids=52", 200, b"d2".to_vec()),
            ("GET /api/roms/5", 200, sent(&files, "psx")),
        ])
        .await;
        let root = Root::new("discs");
        let installed = get(&host, &root, &item(&romm(5, "psx", &files), -51), None).await.unwrap();
        assert_eq!(crate::emulators::target(&installed), root.0.join("psx/Golden Tactics (Redux)/Golden Tactics (Redux).m3u"));
        assert_eq!(root.read("psx/Golden Tactics (Redux)/Golden Tactics (Redux) (Disc 2).chd"), b"d2");
        let playlist = String::from_utf8(root.read("psx/Golden Tactics (Redux)/Golden Tactics (Redux).m3u")).unwrap();
        assert_eq!(playlist.lines().collect::<Vec<_>>(), ["Golden Tactics (Redux) (Disc 1).chd", "Golden Tactics (Redux) (Disc 2).chd"]);
    }

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in files {
            writer.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_zipped_hack_starts_from_a_file_named_as_it_is_and_a_zipped_patch_is_no_game() {
        let files = [(50, "", "Golden Tactics (USA).sfc", 4), (51, "hack", "Redux.zip", 200)];
        let detail = romm(5, "snes", &files);
        // Inside, it is called what the game is.
        let archive = zip(&[("Golden Tactics (USA).sfc", b"hack"), ("notes.txt", b"hello")]);
        let host = stub_server::start_bytes(vec![("GET file_ids=51", 200, archive), ("GET /api/roms/5", 200, sent(&files, "snes"))]).await;
        let root = Root::new("zipped");
        let installed = get(&host, &root, &item(&detail, -51), None).await.unwrap();
        assert_eq!(crate::emulators::target(&installed), root.0.join("snes/Redux/Redux.sfc"));
        assert_eq!(root.read("snes/Redux/Redux.sfc"), b"hack");
        assert!(!root.0.join("snes/Redux/Redux.zip").exists());

        let archive = zip(&[("Redux.ips", b"PATCHEOF"), ("notes.txt", b"hello")]);
        let host = stub_server::start_bytes(vec![("GET file_ids=51", 200, archive), ("GET /api/roms/5", 200, sent(&files, "snes"))]).await;
        let root = Root::new("zipped-patch");
        let why = get(&host, &root, &item(&detail, -51), None).await.unwrap_err();
        assert!(why.contains("holds a patch, not a game"), "{why}");
        assert_eq!(fs::read_dir(root.0.join("snes")).unwrap().count(), 0, "and nothing of it is left behind");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn romm_puts_a_patch_on_the_game_and_says_when_it_was_made_for_another() {
        let files = [(50, "", "Golden Tactics (USA).sfc", 4), (51, "patch", "Redux.bps", 2)];
        let detail = romm(5, "snes", &files);
        let routes = || vec![("POST /api/roms/50/patch", 200, b"patched".to_vec()), ("GET /api/roms/5", 200, sent(&files, "snes"))];
        let (host, requests, bodies) = stub_server::start_saying("X-Patch-Validated: true", routes()).await;
        let root = Root::new("patch");
        let installed = get(&host, &root, &item(&detail, -51), None).await.unwrap();
        assert_eq!(installed.files, ["Redux.sfc"], "the game's kind of file, by the patch's name");
        assert_eq!(root.read("snes/Redux.sfc"), b"patched");
        assert!(!installed.ill_fitting);
        assert_eq!(installed.name(), "Golden Tactics — Patch · Redux");
        let asked = requests.lock().unwrap().iter().position(|line| line.starts_with("POST /api/roms/50/patch")).expect("RomM patches it");
        let said = bodies.lock().unwrap()[asked].clone();
        assert!(said.contains("name=\"patch_file_id\"") && said.contains("51"), "{said}");

        let (host, ..) = stub_server::start_saying("X-Patch-Validated: false", routes()).await;
        let root = Root::new("ill-fitting");
        assert!(get(&host, &root, &item(&detail, -51), None).await.unwrap().ill_fitting);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_patch_romm_cannot_apply_says_why_and_a_version_gone_from_romm_says_so() {
        let files = [(50, "", "Golden Tactics (USA).sfc", 4), (51, "patch", "Redux.bps", 2)];
        let detail = romm(5, "snes", &files);
        let refusing = |status: u16, body: &'static str| {
            let sent = sent(&files, "snes");
            async move { stub_server::start_bytes(vec![("POST /patch", status, body.into()), ("GET /api/roms/5", 200, sent)]).await }
        };
        let root = Root::new("refused");
        let why = get(&refusing(500, r#"{"detail":"Patching failed"}"#).await, &root, &item(&detail, -51), None).await.unwrap_err();
        assert!(why.contains("couldn't patch it: Patching failed"), "{why}");
        let why = get(&refusing(404, r#"{"detail":"Not Found"}"#).await, &root, &item(&detail, -51), None).await.unwrap_err();
        assert!(why.contains("can't patch games"), "{why}");
        assert_eq!(fs::read_dir(root.0.join("snes")).unwrap().count(), 0);

        let host = stub_server::start_bytes(vec![("GET /api/roms/5", 200, sent(&files[..1], "snes"))]).await;
        let why = get(&host, &root, &item(&detail, -51), None).await.unwrap_err();
        assert!(why.contains("no longer has the files"), "{why}");
    }
}
