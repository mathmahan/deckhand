//! The library as saves are matched against it: which game a save belongs to.

use std::collections::HashMap;
use std::path::Path;

use super::file_name;
use super::names;
use crate::library::{Library, Stamp};

/// One build of one game, as a save is matched against it: the rom, the file name RomM holds it
/// under (without extension), and the system it is filed under.
#[derive(Debug, Clone)]
pub struct Build {
    pub rom_id: i64,
    pub stem: String,
    pub system_id: String,
    /// When the rom entered RomM, for a tile's own rom — see [`Stamp::born`].
    pub born: Option<String>,
    /// For a version RomM keeps inside a game's folder, the rom it is inside: `rom_id` is then this
    /// device's own id for it, and `stem` the file here — see [`crate::downloads::patched`].
    pub inside: Option<Inside>,
}

/// The rom a version is inside — what RomM knows it by, and what says it is still there.
#[derive(Debug, Clone, PartialEq)]
pub struct Inside {
    pub rom_id: i64,
    pub stamp: Stamp,
}

impl Build {
    /// Which rom this is — what a save synced as it records, and is held to after. A version is that
    /// file of its rom for as long as the rom is the same one.
    pub fn stamp(&self) -> Stamp {
        match &self.inside {
            Some(inside) => inside.stamp.clone(),
            None => Stamp { stem: self.stem.clone(), born: self.born.clone() },
        }
    }

    /// The rom RomM knows this by.
    pub fn rom(&self) -> i64 {
        self.inside.as_ref().map_or(self.rom_id, |inside| inside.rom_id)
    }
}

/// The stamp of the build `rom_id` among `builds`.
pub fn stamp_of(builds: &[Build], rom_id: i64) -> Option<Stamp> {
    builds.iter().find(|b| b.rom_id == rom_id).map(Build::stamp)
}

/// Every build of every game in `library` — siblings too, since a save made with a regional build
/// belongs to that build's rom, not the tile's — and every version of one among `here`, what is
/// downloaded: only this device knows of those.
pub fn builds<'a>(library: &Library, here: impl IntoIterator<Item = &'a crate::downloads::Installed>) -> Vec<Build> {
    let versions = here.into_iter().filter_map(|installed| {
        Some(Build {
            rom_id: installed.rom_id,
            // The file here, which its saves are named after. RomM's name for it may be another's.
            stem: crate::emulators::target(installed).file_stem()?.to_str()?.to_string(),
            system_id: installed.system_id.clone(),
            born: None,
            inside: Some(Inside { rom_id: installed.inside?, stamp: installed.stamp.clone()? }),
        })
    });
    library
        .all_games().iter()
        .flat_map(|game| {
            game.file_stems.iter().map(|(rom_id, stem)| Build {
                rom_id: *rom_id,
                stem: stem.clone(),
                system_id: game.system_id.clone(),
                born: game.created_at.clone().filter(|_| *rom_id == game.rom_id),
                inside: None,
            })
        })
        .chain(versions)
        .collect()
}

/// The game a save named `name` is the save of, by the library's file stems, as a sweep matches
/// them — for an [`super::Event`] the run could only name. None for no game, or several.
pub fn game_of(builds: &[Build], name: &str) -> Option<i64> {
    // The longest stem the name starts with, then a dot: a state's name runs on past the save's
    // (`.slot2.retroarch.deckhand.state`), and a name can hold dots of its own (`Vol. 3`).
    let name = name.to_lowercase();
    let named = |b: &&Build| name.strip_prefix(&b.stem.to_lowercase()).is_some_and(|rest| rest.starts_with('.'));
    let longest = builds.iter().filter(named).map(|b| b.stem.len()).max()?;
    let mut found = builds.iter().filter(named).filter(|b| b.stem.len() == longest).map(|b| b.rom_id);
    let first = found.next()?;
    found.all(|other| other == first).then_some(first)
}

/// Which rom in the library `rom` is, by its file name and folder — for a caller handed only a file,
/// like a launcher's hook. The ROM's folder is the system's for any game not kept in a folder of its
/// own, which is what tells two games of one name on different systems apart.
pub fn find_rom(builds: &[Build], rom: &Path) -> Result<i64, String> {
    let name = file_name(rom);
    let stem = rom.file_stem().and_then(|s| s.to_str()).ok_or_else(|| format!("{name} is not a game file"))?;
    let folder = rom.parent().and_then(Path::file_name).and_then(|f| f.to_str());
    match Matcher::new(builds).find(stem, folder) {
        Match::One(id) => Ok(id),
        Match::None => Err(format!("{name} is not in the library Deckhand last loaded")),
        Match::Many => Err(format!("{name} matches more than one game in the library")),
    }
}

/// Which game a save belongs to, by its name against every build's file name.
pub(super) struct Matcher<'a> {
    builds: &'a [Build],
    /// Each build's place in `builds`, by rom id.
    roms: HashMap<i64, usize>,
    /// The same builds keyed three ways, tried in order, each looser than the last.
    forms: [HashMap<String, Vec<usize>>; 3],
}

pub(super) enum Match {
    One(i64),
    None,
    Many,
}

impl<'a> Matcher<'a> {
    pub(super) fn new(builds: &'a [Build]) -> Self {
        let mut forms: [HashMap<String, Vec<usize>>; 3] = Default::default();
        for (i, build) in builds.iter().enumerate() {
            for (form, key) in forms.iter_mut().zip(keys(&build.stem)) {
                form.entry(key).or_default().push(i);
            }
        }
        Self { builds, roms: builds.iter().enumerate().map(|(i, b)| (b.rom_id, i)).collect(), forms }
    }

    pub(super) fn build(&self, rom_id: i64) -> Option<&Build> {
        self.roms.get(&rom_id).map(|&i| &self.builds[i])
    }

    pub(super) fn stamp(&self, rom_id: i64) -> Option<Stamp> {
        self.build(rom_id).map(Build::stamp)
    }

    /// Whether `game`'s id is not another game's in the library — see
    /// [`crate::downloads::Installed::is`]. An id the library does not have at all is no sign of one:
    /// a system that failed to load says nothing about the games on it.
    pub(super) fn holds(&self, game: &crate::emulators::Plan) -> bool {
        self.build(game.rom_id).is_none_or(|b| game.is(&b.stamp()))
    }

    /// The exact name first, then without a disc tag, then without punctuation. A looser form is
    /// only tried because the stricter one named no game at all, so an exact match always wins.
    ///
    /// The same name on two systems is settled by `folder` — the content folder a save was sorted
    /// under, or a launched ROM's own folder, either of which is the system's for most games — and
    /// otherwise left unmatched rather than guessed.
    pub(super) fn find(&self, stem: &str, folder: Option<&str>) -> Match {
        for (form, key) in self.forms.iter().zip(keys(stem)) {
            let Some(hits) = form.get(&key) else { continue };
            let roms = |filter: &dyn Fn(&Build) -> bool| {
                let mut ids: Vec<i64> =
                    hits.iter().map(|&i| &self.builds[i]).filter(|b| filter(b)).map(|b| b.rom_id).collect();
                ids.sort_unstable();
                ids.dedup();
                ids
            };
            let all = roms(&|_| true);
            if let [id] = all[..] {
                return Match::One(id);
            }
            if let Some(folder) = folder
                && let [id] = roms(&|b| b.system_id.eq_ignore_ascii_case(folder))[..]
            {
                return Match::One(id);
            }
            return Match::Many;
        }
        Match::None
    }
}

/// A name in the three forms [`Matcher`] compares.
pub(super) fn keys(stem: &str) -> [String; 3] {
    [stem.to_lowercase(), names::without_disc(stem).to_lowercase(), names::punctuation_free(stem)]
}
