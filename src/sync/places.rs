//! Two builds of a game that keep their saves in the same place, and whose saves are there now.
//!
//! RetroArch names a save after the file it loaded, and every version of a game has a file name of its
//! own ([`crate::downloads::patched`]), so there a hack's save is never the game's. Most standalone
//! emulators, and a few cores, go by what the disc says it is instead. A hack is made from the game's
//! own disc and says it is the game, so the two are one game to them, with one save.
//!
//! So the place is handed over. The build that was played last holds it; before another is played, what
//! is there is set aside in `parked-saves/` under the build it belongs to, and what this one had is put
//! back ([`take`]). All of it is on this device alone: it needs no RomM, and what each build holds on
//! RomM goes by its own playthroughs as ever.
//!
//! A sync of a build that does not hold its place has none of that build's saves to look at — what is
//! there is another's, and sending it up as this one's is the very mix-up all this is about — so it is
//! left alone until it is played ([`elsewhere`]).
//!
//! None of it applies to two *roms* of RomM's that say they are the same disc, as before: only a
//! version is known to be another game under the same name.
//!
//! What says whose saves are where is one file, `shared-places.json`. Where that is there but cannot be
//! read, nothing says whose they are, and the likeliest guess — that they are the game's — is the
//! mix-up again. So nothing is moved or synced of a game that keeps its saves in such a place, and the
//! file is left as it is: it is all that tells what is in `parked-saves/`.
//!
//! **What it cannot do.** A game's saves on a memory card with other games' cannot be taken off it, so a
//! version with none of its own starts with the ones that are there ([`Taken::borrowed`]). And a game
//! started without Deckhand knowing — from ES-DE without its hooks — finds whatever was left there.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::channels::{Memory, MEMORY_FILE};
use super::retroarch::Install;
use super::units::{self, Runner};
use super::{standalone, threads};
use crate::downloads::patched::is_version;
use crate::sigil::{self, Shape};

/// Where who holds what is kept, in the app's store.
const BOOK: &str = "shared-places.json";
/// Where the saves of the builds that do not hold their place are.
const PARKED: &str = "parked-saves";

/// What a sync says of a build whose place another holds.
const ELSEWHERE: &str = "Another version of this game keeps its save in the same place and was played last, so the save there is \
                         that one's. This version's comes back when it is played";

/// What a sync says of a build whose saves are only half back.
const UNFINISHED: &str = "Its saves could not all be put back after another version of this game was played. The rest come back when \
                          it is played";

/// Every place more than one build has used, by what tells it from any other — see [`Spot::id`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Book(BTreeMap<String, Place>);

/// One place: whose saves are in it, and the saves of the others that use it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Place {
    holder: i64,
    #[serde(default)]
    aside: BTreeMap<i64, Aside>,
}

impl Place {
    /// Why the saves here are not all `rom_id`'s own, or None when they are.
    fn not_of(&self, rom_id: i64) -> Option<&'static str> {
        if self.holder != rom_id {
            return Some(ELSEWHERE);
        }
        // Its own, but not all back yet: what is there now is not what it was left at.
        self.aside.contains_key(&rom_id).then_some(UNFINISHED)
    }
}

/// One build's saves, set aside.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Aside {
    /// Where each of its files goes back to. The files themselves are numbered in this order.
    #[serde(default)]
    files: Vec<PathBuf>,
    /// For a game whose saves are on a card with others': the name sigil gave them, packed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    card: Option<String>,
    /// The keys its agreements with RomM were under.
    #[serde(default)]
    keys: Vec<PathBuf>,
}

impl Book {
    /// The book in `store`, empty where there is none yet. An error is one that is there and cannot be
    /// read, which is not the same: it may say that the saves in a place are a version's.
    fn load(store: &Path) -> Result<Self, String> {
        let file = store.join(BOOK);
        let read = match fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.to_string()),
        };
        read.map_err(|e| format!("{}, which says which version of a game the saves here are of, can't be read ({e})", file.display()))
    }

    fn save(&self, store: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::files::write_atomic(&store.join(BOOK), &json).map_err(|e| format!("can't write {BOOK}: {e}"))
    }
}

/// A place saves are kept that goes by what the disc says it is, rather than by the file loaded.
struct Spot {
    request: sigil::Request,
    rom: PathBuf,
    emulator: Option<standalone::Emulator>,
}

impl Spot {
    /// Where `game` keeps its saves, when that is a place another version of it would use too. None
    /// for one named after its own file.
    fn of(game: units::Game<'_>, runner: Runner<'_>, install: Result<&Install, &str>) -> Result<Option<Self>, String> {
        let emulator = match runner {
            Runner::Standalone(emulator) => Some(emulator),
            Runner::RetroArch(_) => None,
        };
        Self::kept_by(units::request(game, runner, install)?, game.rom, emulator)
    }

    /// The place `request` finds the saves of the game `rom` in — see [`Spot::of`].
    fn kept_by(request: sigil::Request, rom: &Path, emulator: Option<standalone::Emulator>) -> Result<Option<Self>, String> {
        if ids(&request).is_empty() {
            return Ok(None);
        }
        let found = request.resolve().map_err(|e| format!("sigil could not find its saves: {e}"))?;
        let stems: Vec<String> = [rom, &request.content]
            .iter()
            .filter_map(|p| p.file_stem())
            .map(|s| s.to_string_lossy().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let named = |path: &Path| {
            let below = path.strip_prefix(&request.root).unwrap_or(path);
            below.components().any(|c| {
                let name = c.as_os_str().to_string_lossy().to_lowercase();
                stems.iter().any(|s| name.starts_with(s.as_str()))
            })
        };
        let mut files = found.members.iter().chain(&found.expected).peekable();
        let own = found.shared.is_empty() && files.peek().is_some() && files.all(|m| named(&m.path));
        Ok((!own).then_some(Spot { request, rom: rom.to_path_buf(), emulator }))
    }

    /// What tells this place from every other: the emulator, its save folder, and the game's own ids.
    fn id(&self) -> String {
        format!("{}|{}|{}", self.request.layout, self.request.root.display(), ids(&self.request).join("+"))
    }

    /// The folder in `parked-saves/` for what is set aside from here.
    fn folder(&self, store: &Path) -> PathBuf {
        store.join(PARKED).join(super::hash::file(self.id().as_bytes()))
    }
}

/// The ids a game goes by, off its discs.
fn ids(request: &sigil::Request) -> Vec<String> {
    let mut ids: Vec<String> = request.game_ids.clone();
    if ids.is_empty() {
        ids.extend(request.identity.map(|i| i.title_id()).filter(|id| !id.is_empty()));
    }
    ids.sort();
    ids.dedup();
    ids
}

/// Why `game`'s saves are not the ones on this device now — another build of it holds the place — or
/// None when they are, which is every game that shares its place with no version.
///
/// Reads the game's id off its disc, so only once some version is known to be in this: an ordinary game
/// on a device without one costs a missing file.
///
/// An error is that nobody can say, for a game whose place could be shared: its saves are not to be
/// synced, and that is a failure rather than how things are meant to be.
pub fn elsewhere(
    store: &Path,
    game: units::Game<'_>,
    runner: Runner<'_>,
    install: Result<&Install, &str>,
) -> Result<Option<String>, String> {
    let book = Book::load(store);
    let version = is_version(game.rom_id);
    if !version && book.as_ref().is_ok_and(|book| book.0.is_empty()) {
        return Ok(None);
    }
    let spot = match Spot::of(game, runner, install) {
        Ok(Some(spot)) => spot,
        Ok(None) => return Ok(None),
        // Nothing to say where its saves are. The engine before sigil finds a standalone emulator's by
        // the disc, so for a version those would be the game's own.
        Err(why) => {
            let untold = version && matches!(runner, Runner::Standalone(_));
            return Ok(untold.then(|| format!("Its saves can't be told from the game's own: {why}")));
        }
    };
    Ok(match book?.0.get(&spot.id()) {
        Some(place) => place.not_of(game.rom_id).map(str::to_string),
        // Nobody has been said to hold it, so it is the game's: a version holds it once it is played.
        None => version.then(|| ELSEWHERE.to_string()),
    })
}

/// What [`take`] did.
#[derive(Debug, Clone, Default)]
pub struct Taken {
    /// What is worth saying of it.
    pub notes: Vec<String>,
    /// The saves here now are another build's, which could not be taken off the card they are on: what
    /// this build starts from, and not progress of its own.
    pub borrowed: bool,
    /// Every file on this device it wrote or took away.
    pub written: Vec<PathBuf>,
    /// Why nobody can say where a version's saves are, and so whether they are the game's: nothing was
    /// moved, and nothing is synced of it.
    pub unknown: Option<String>,
}

/// Put `game`'s own saves where its emulator looks for them, and set aside another build's that are
/// there — what comes before the game is played, or a save of it is put back.
///
/// `original` is the rom a version is inside, whose saves are the ones there when nothing says
/// otherwise: the game was here first. Nothing is written over or taken away before it is kept: a file
/// is moved, a card's saves are packed first, and a hand-over cut short is taken up again at the next.
///
/// An error is a hand-over that did not happen, or not all of it: the saves there may be another build's,
/// and a game started on them would write over them.
pub async fn take(
    store: &Path,
    game: units::Game<'_>,
    runner: Runner<'_>,
    install: Result<&Install, &str>,
    original: i64,
) -> Result<Taken, String> {
    let version = is_version(game.rom_id);
    // One that can't be read is found out about below, and only for a game with a place to share.
    if !version && Book::load(store).is_ok_and(|book| book.0.is_empty()) {
        return Ok(Taken::default());
    }
    let spot = match Spot::of(game, runner, install) {
        Ok(Some(spot)) => spot,
        Ok(None) => return Ok(Taken::default()),
        // RetroArch's go by the file loaded where nothing says otherwise, and a game that is no version
        // is as it always was.
        Err(why) => {
            let unknown = (version && matches!(runner, Runner::Standalone(_))).then_some(why);
            return Ok(Taken { unknown, ..Taken::default() });
        }
    };
    let _one_at_a_time = threads::exclusive(store).await?;
    // The keys the saves here are agreed under, whichever build asks: they go by the place too.
    let keys: Vec<PathBuf> = units::thread(game, runner, install)
        .map(|thread| {
            let old = match &thread.place {
                threads::Place::Sigil(unit) => unit.legacy.iter().map(threads::Thread::key).collect(),
                _ => Vec::new(),
            };
            std::iter::once(thread.key()).chain(thread.former_key()).chain(old).collect()
        })
        .unwrap_or_default();
    hand_over(store, &spot, game.rom_id, original, &keys)
}

/// [`take`] of `spot` for the build `rom_id`, whose agreements are under `keys` when it holds it.
fn hand_over(store: &Path, spot: &Spot, rom_id: i64, original: i64, keys: &[PathBuf]) -> Result<Taken, String> {
    let id = spot.id();
    let mut book = Book::load(store)?;
    if !is_version(rom_id) && !book.0.contains_key(&id) {
        return Ok(Taken::default());
    }
    let mut taken = Taken::default();
    let folder = spot.folder(store);
    let backups = store.join("save-backups");
    let mut memory = Memory::load(store.join(MEMORY_FILE));

    let place = book.0.entry(id.clone()).or_insert_with(|| Place {
        holder: keys.iter().find_map(|key| memory.get(key)).map_or(original, |agreed| agreed.rom_id),
        aside: BTreeMap::new(),
    });
    // The holder's own set aside is a hand-over that never finished: its saves go back first.
    if let Some(left) = place.aside.get(&place.holder).cloned() {
        let holder = place.holder;
        put_back(spot, &folder, holder, &left, &backups, &mut taken)?;
        memory.bring_back(&left.keys, holder);
        place.aside.remove(&holder);
        book.save(store)?;
        let _ = fs::remove_dir_all(folder.join(holder.to_string()));
    }
    let place = book.0.get_mut(&id).expect("entered above");
    let holder = place.holder;
    if holder == rom_id {
        book.save(store)?;
        return Ok(taken);
    }

    let found = spot.request.resolve().map_err(|e| format!("sigil could not find its saves: {e}"))?;
    let theirs = folder.join(holder.to_string());
    let mut aside = Aside { keys: keys.to_vec(), ..Aside::default() };
    if found.shared.is_empty() {
        aside.files.extend(found.members.iter().map(|m| m.path.clone()));
    } else {
        let packed = spot.request.collect(None).map_err(|e| format!("sigil could not read its saves: {e}"))?;
        if let Some(bytes) = &packed.data {
            crate::files::write_atomic(&theirs.join("card"), bytes).map_err(|e| format!("can't keep a copy of them ({e})"))?;
            aside.card = Some(packed.artifact);
            taken.borrowed = true;
        }
    }
    if let Some((dir, names)) = spot.emulator.and_then(|e| standalone::states_on_disk(e, &spot.rom)) {
        aside.files.extend(names.iter().map(|name| dir.join(name)));
    }
    // Written down before a file moves, so that one cut short is known for what it is.
    place.aside.insert(holder, aside.clone());
    book.save(store)?;
    for (n, from) in aside.files.iter().enumerate() {
        if let Err(e) = shift(from, &theirs.join(n.to_string())) {
            // Back as it was: the game's own save is worth more than telling the two apart.
            let undone = put_back(spot, &folder, holder, &aside, &backups, &mut taken);
            if undone.is_ok() {
                book.0.get_mut(&id).expect("entered above").aside.remove(&holder);
                let _ = book.save(store);
            }
            return Err(format!("{} could not be moved aside ({e})", from.display()));
        }
        taken.written.push(from.clone());
        // An emulator lists a save folder with nothing in it as a save it cannot read.
        if found.shape == Shape::Folder
            && let Some(parent) = from.parent()
        {
            let _ = fs::remove_dir(parent);
        }
    }
    memory.set_aside(keys, holder);

    // From here it is this build's place, whatever it finds there.
    let place = book.0.get_mut(&id).expect("entered above");
    place.holder = rom_id;
    let mine = place.aside.get(&rom_id).cloned();
    book.save(store)?;
    if let Some(mine) = mine {
        put_back(spot, &folder, rom_id, &mine, &backups, &mut taken)?;
        if mine.card.is_some() {
            taken.borrowed = false;
        }
        memory.bring_back(&mine.keys, rom_id);
        book.0.get_mut(&id).expect("entered above").aside.remove(&rom_id);
        book.save(store)?;
        let _ = fs::remove_dir_all(folder.join(rom_id.to_string()));
    }
    if taken.borrowed {
        taken.notes.push(
            "its saves share a memory card with another version's, so it starts from that one's until it has saved its own".to_string(),
        );
    }
    Ok(taken)
}

/// Put the saves set aside for `build` back where they were.
fn put_back(spot: &Spot, folder: &Path, build: i64, aside: &Aside, backups: &Path, taken: &mut Taken) -> Result<(), String> {
    let parked = folder.join(build.to_string());
    for (n, to) in aside.files.iter().enumerate() {
        let from = parked.join(n.to_string());
        if !from.is_file() {
            continue;
        }
        // Whatever is in the way was not a save anything knew of. It is kept all the same.
        if let Ok(bytes) = fs::read(to) {
            threads::back_up(backups, &super::file_name(to), &bytes)?;
        }
        shift(&from, to).map_err(|e| format!("{} could not be put back ({e})", to.display()))?;
        taken.written.push(to.clone());
    }
    if let Some(name) = &aside.card {
        let bytes = fs::read(parked.join("card")).map_err(|e| format!("its saves, set aside, could not be read ({e})"))?;
        let restored = spot.request.restore(&bytes, Some(name)).map_err(|e| format!("its saves could not be put back on the card ({e})"))?;
        taken.written.extend(restored.written);
        taken.written.extend(restored.removed);
    }
    Ok(())
}

/// Move the file `from` to `to`, across drives if it comes to that, keeping when it was last changed —
/// which is what a conflict between two saves is weighed by.
fn shift(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    let changed = fs::metadata(from)?.modified()?;
    let mut part = to.as_os_str().to_owned();
    part.push(".deckhand-part");
    let part = PathBuf::from(part);
    let copied = fs::copy(from, &part).and_then(|_| {
        let file = fs::File::options().write(true).open(&part)?;
        file.set_modified(changed.max(UNIX_EPOCH + Duration::from_secs(1)).min(SystemTime::now()))?;
        file.sync_all()?;
        crate::files::move_over(&part, to)
    });
    if copied.is_err() {
        let _ = fs::remove_file(&part);
    }
    copied?;
    fs::remove_file(from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sigil::tests::{ps2_file_card, sunfall};

    const GAME: i64 = 7;
    const HACK: i64 = -71;
    const OTHER_HACK: i64 = -72;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("deckhand-places-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Beat Runner under PPSSPP rooted at `root`, started from `rom`: its save folders go by its serial.
    fn beat_runner(root: &Path, rom: &str) -> Spot {
        let request = sigil::Request {
            layout: "ppsspp_standalone".into(),
            platform: Some("psp".into()),
            content: PathBuf::from(rom),
            identity: Some(sigil::Identity::made_up("psp", "ULUS01234", "ULUS01234", 1)),
            options: Vec::new(),
            root: root.to_path_buf(),
            profile: None,
            game_ids: vec!["ULUS01234".into()],
        };
        Spot::kept_by(request, Path::new(rom), None).unwrap().expect("a place its hacks would use too")
    }

    fn savedata(root: &Path) -> PathBuf {
        root.join("PSP/SAVEDATA/ULUS01234DATA00/DATA.BIN")
    }

    fn play(root: &Path, progress: &str) {
        fs::create_dir_all(savedata(root).parent().unwrap()).unwrap();
        fs::write(savedata(root), progress).unwrap();
    }

    fn save(root: &Path) -> Option<String> {
        fs::read_to_string(savedata(root)).ok()
    }

    #[test]
    fn a_game_and_its_hacks_take_turns_where_the_emulator_goes_by_the_serial() {
        let root = temp("turns");
        let (store, sd) = (root.join("store"), root.join("sd"));
        let (game, hack) = (beat_runner(&sd, "/roms/psp/Beat Runner (USA).chd"), beat_runner(&sd, "/roms/psp/Beat Runner (Redux).iso"));
        assert_eq!(game.id(), hack.id(), "one place to the emulator");
        play(&sd, "the game, chapter 4");

        // The hack is played for the first time: it starts with nothing, and the game's is kept.
        let taken = hand_over(&store, &hack, HACK, GAME, &[]).unwrap();
        assert_eq!(taken.written, [savedata(&sd)]);
        assert!(!taken.borrowed && taken.notes.is_empty());
        assert_eq!(save(&sd), None);
        assert!(!savedata(&sd).parent().unwrap().exists(), "nor an empty folder PPSSPP would list as a broken save");
        play(&sd, "the hack, chapter 1");

        // Played again, it is its own already.
        assert!(hand_over(&store, &hack, HACK, GAME, &[]).unwrap().written.is_empty());
        assert_eq!(save(&sd).as_deref(), Some("the hack, chapter 1"));

        // Then the game, another hack, and the first hack again: each has its own.
        hand_over(&store, &game, GAME, GAME, &[]).unwrap();
        assert_eq!(save(&sd).as_deref(), Some("the game, chapter 4"));
        hand_over(&store, &hack, OTHER_HACK, GAME, &[]).unwrap();
        assert_eq!(save(&sd), None);
        play(&sd, "the other hack");
        hand_over(&store, &hack, HACK, GAME, &[]).unwrap();
        assert_eq!(save(&sd).as_deref(), Some("the hack, chapter 1"));
        hand_over(&store, &hack, OTHER_HACK, GAME, &[]).unwrap();
        assert_eq!(save(&sd).as_deref(), Some("the other hack"));
        hand_over(&store, &game, GAME, GAME, &[]).unwrap();
        assert_eq!(save(&sd).as_deref(), Some("the game, chapter 4"));
        assert!(!store.join("save-backups").exists(), "nothing was ever in the way");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_ordinary_game_is_left_alone_until_a_version_shares_its_place() {
        let root = temp("ordinary");
        let (store, sd) = (root.join("store"), root.join("sd"));
        play(&sd, "chapter 4");
        let game = beat_runner(&sd, "/roms/psp/Beat Runner (USA).chd");
        // Another rom of the same disc is another game as far as anything here knows, as ever.
        assert!(hand_over(&store, &game, GAME, GAME, &[]).unwrap().written.is_empty());
        assert!(hand_over(&store, &game, 8, 8, &[]).unwrap().written.is_empty());
        assert!(!store.join(BOOK).exists());
        assert_eq!(save(&sd).as_deref(), Some("chapter 4"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_save_named_after_its_own_file_is_no_shared_place() {
        let root = temp("named");
        fs::create_dir_all(root.join("saves")).unwrap();
        let request = |stem: &str| sigil::Request {
            layout: "swanstation".into(),
            platform: Some("psx".into()),
            content: PathBuf::from(format!("/roms/psx/{stem}.chd")),
            identity: None,
            options: Vec::new(),
            root: root.join("saves"),
            profile: None,
            game_ids: vec!["SLUS-29464".into()],
        };
        let spot = |stem: &str| Spot::kept_by(request(stem), Path::new(&format!("/roms/psx/{stem}.chd")), None).unwrap();
        assert!(spot("Beat Runner (Redux)").is_none(), "nor one with no save yet");
        fs::write(root.join("saves/Beat Runner (Redux).srm"), vec![0u8; 128]).unwrap();
        assert!(spot("Beat Runner (Redux)").is_none());
        // One nothing tells the disc of has nothing to share by either.
        let nameless = sigil::Request { game_ids: Vec::new(), ..request("Beat Runner") };
        assert!(Spot::kept_by(nameless, Path::new("/roms/psx/Beat Runner.chd"), None).unwrap().is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_hand_over_cut_short_is_taken_up_again() {
        let root = temp("cut-short");
        let (store, sd) = (root.join("store"), root.join("sd"));
        let spot = beat_runner(&sd, "/roms/psp/Beat Runner (USA).chd");
        play(&sd, "the game, chapter 4");
        // Written down, and one file moved, when the power went: the game still holds the place.
        let parked = spot.folder(&store).join(GAME.to_string()).join("0");
        shift(&savedata(&sd), &parked).unwrap();
        let aside = Aside { files: vec![savedata(&sd)], ..Aside::default() };
        Book([(spot.id(), Place { holder: GAME, aside: [(GAME, aside)].into() })].into()).save(&store).unwrap();

        // Something wrote another there meanwhile, which nothing here knows of: it is kept as well.
        play(&sd, "from nowhere");
        hand_over(&store, &spot, GAME, GAME, &[]).unwrap();
        assert_eq!(save(&sd).as_deref(), Some("the game, chapter 4"), "the game has it back");
        assert!(!parked.exists());
        let kept: Vec<String> =
            fs::read_dir(store.join("save-backups")).unwrap().flatten().map(|e| fs::read_to_string(e.path()).unwrap()).collect();
        assert_eq!(kept, ["from nowhere"]);

        // One that is the hack's own place, with its save still aside, is not synced as it stands.
        let half = Place { holder: HACK, aside: [(HACK, Aside::default())].into() };
        assert_eq!(half.not_of(HACK), Some(UNFINISHED));
        assert_eq!(half.not_of(GAME), Some(ELSEWHERE));
        assert_eq!(Place { holder: HACK, ..Place::default() }.not_of(HACK), None);

        // The same, and it is the hack that is played next: the game's is still not lost.
        shift(&savedata(&sd), &parked).unwrap();
        let aside = Aside { files: vec![savedata(&sd)], ..Aside::default() };
        Book([(spot.id(), Place { holder: GAME, aside: [(GAME, aside)].into() })].into()).save(&store).unwrap();
        hand_over(&store, &spot, HACK, GAME, &[]).unwrap();
        assert_eq!(save(&sd), None);
        hand_over(&store, &spot, GAME, GAME, &[]).unwrap();
        assert_eq!(save(&sd).as_deref(), Some("the game, chapter 4"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_save_that_cannot_be_moved_aside_stays_where_it_is_and_the_place_with_its_build() {
        let root = temp("no-room");
        let (store, sd) = (root.join("store"), root.join("sd"));
        let spot = beat_runner(&sd, "/roms/psp/Beat Runner (USA).chd");
        play(&sd, "the game");
        // Nowhere to put it: a file where the folder would be.
        fs::create_dir_all(&store).unwrap();
        fs::write(store.join(PARKED), "in the way").unwrap();
        let why = hand_over(&store, &spot, HACK, GAME, &[]).unwrap_err();
        assert!(why.contains("could not be moved aside"), "{why}");
        assert_eq!(save(&sd).as_deref(), Some("the game"));
        assert_eq!(Book::load(&store).unwrap().0[&spot.id()], Place { holder: GAME, ..Place::default() });

        // Once there is room it goes as it should have.
        fs::remove_file(store.join(PARKED)).unwrap();
        hand_over(&store, &spot, HACK, GAME, &[]).unwrap();
        assert_eq!(save(&sd), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_save_put_there_by_hand_is_the_builds_that_holds_the_place() {
        let root = temp("by-hand");
        let (store, sd) = (root.join("store"), root.join("sd"));
        let spot = beat_runner(&sd, "/roms/psp/Beat Runner (USA).chd");
        play(&sd, "the game");
        hand_over(&store, &spot, HACK, GAME, &[]).unwrap();
        play(&sd, "copied here by hand");
        hand_over(&store, &spot, GAME, GAME, &[]).unwrap();
        assert_eq!(save(&sd).as_deref(), Some("the game"));
        hand_over(&store, &spot, HACK, GAME, &[]).unwrap();
        assert_eq!(save(&sd).as_deref(), Some("copied here by hand"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_card_other_games_are_on_keeps_theirs_and_each_build_gets_its_own_back() {
        let root = temp("card");
        let store = root.join("store");
        let folder = "BASLUS-29464EMBR0000";
        let spot = || {
            let request = sunfall(&root, "Mcd001.ps2", "Mcd002.ps2");
            let rom = request.content.clone();
            Spot::kept_by(request, &rom, Some(standalone::Emulator::Pcsx2)).unwrap().expect("a card is a shared place")
        };
        let hash = || spot().request.collect(None).unwrap().content_hash;
        ps2_file_card(&root, "Mcd001.ps2", folder, b"the game, chapter 4");
        let game = hash();

        let taken = hand_over(&store, &spot(), HACK, GAME, &[]).unwrap();
        assert!(taken.borrowed, "it can't be taken off the card: {taken:?}");
        assert!(taken.notes[0].contains("memory card"), "{taken:?}");
        assert_eq!(hash(), game, "so it is still there to start from");

        // The hack saves over it, and the game is played again.
        ps2_file_card(&root, "Mcd001.ps2", folder, b"the hack, chapter 1");
        let hack = hash();
        assert_ne!(hack, game);
        let taken = hand_over(&store, &spot(), GAME, GAME, &[]).unwrap();
        assert!(!taken.borrowed && taken.notes.is_empty(), "{taken:?}");
        assert_eq!(hash(), game);
        let taken = hand_over(&store, &spot(), HACK, GAME, &[]).unwrap();
        assert!(!taken.borrowed, "it has its own to go back to now");
        assert_eq!(hash(), hack);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unreadable_book_stops_the_hand_over_and_keeps_what_is_set_aside() {
        let root = temp("unreadable");
        let (store, sd) = (root.join("store"), root.join("sd"));
        let spot = beat_runner(&sd, "/roms/psp/Beat Runner (USA).chd");
        play(&sd, "the game, chapter 4");
        hand_over(&store, &spot, HACK, GAME, &[]).unwrap();
        play(&sd, "the hack, chapter 1");
        let whole = fs::read(store.join(BOOK)).unwrap();

        // Cut short, empty, and not to be read at all: a folder where the file would be.
        let unreadable = |bytes: Option<&[u8]>| {
            let _ = fs::remove_file(store.join(BOOK));
            match bytes {
                Some(bytes) => fs::write(store.join(BOOK), bytes).unwrap(),
                None => fs::create_dir(store.join(BOOK)).unwrap(),
            }
            for build in [GAME, HACK, OTHER_HACK] {
                let why = hand_over(&store, &spot, build, GAME, &[]).unwrap_err();
                assert!(why.contains(BOOK), "{why}");
            }
            assert_eq!(save(&sd).as_deref(), Some("the hack, chapter 1"), "nothing is moved");
            if let Some(bytes) = bytes {
                assert_eq!(fs::read(store.join(BOOK)).unwrap(), bytes, "nor the book written over");
            }
        };
        unreadable(Some(&whole[..whole.len() / 2]));
        unreadable(Some(b""));
        unreadable(None);

        fs::remove_dir(store.join(BOOK)).unwrap();
        fs::write(store.join(BOOK), &whole).unwrap();
        hand_over(&store, &spot, GAME, GAME, &[]).unwrap();
        assert_eq!(save(&sd).as_deref(), Some("the game, chapter 4"));
        hand_over(&store, &spot, HACK, GAME, &[]).unwrap();
        assert_eq!(save(&sd).as_deref(), Some("the hack, chapter 1"));
        let _ = fs::remove_dir_all(&root);
    }
}
