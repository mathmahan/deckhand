//! Fetching one game: its files from RomM into the folder they belong in, unpacked and recorded.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{Installed, QueueItem, extract, human_bytes, layout, patched, storage};
use crate::config::Connection;
use crate::library::{Fingerprint, Stamp};
use crate::romm::RommClient;
use crate::romm::models::{RomDetail, RomFile};

/// How often a running download reports its progress. A rom arrives in thousands of chunks and each
/// report rebuilds the page, so this is a budget rather than a delay — four frames a second is as
/// finely as a percentage reads.
pub(super) const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

/// How far a worker has got: fetching the files, then unpacking any that came as an archive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    Fetching(f32),
    Unpacking(f32),
}

/// Fetch one game — or the part of it `item` chose — under `roms_root`, and answer with the record
/// of what is on disk now.
///
/// `existing` is this rom's record when some of it is already here: another disc of a set joins the
/// discs it has, and the playlist is rebuilt over all of them; an update replaces what changed. It is
/// also where the files go — the drive they are on — whatever the downloads folder has since become.
///
/// `progress` is called with how far it has got, already throttled to [`PROGRESS_INTERVAL`] — the
/// throttle is here rather than at the call site because this is what knows how many chunks are
/// behind each percent.
pub async fn fetch(
    client: &RommClient,
    conn: &Connection,
    roms_root: &Path,
    item: &QueueItem,
    existing: Option<Installed>,
    mut progress: impl FnMut(Phase),
) -> Result<Installed, String> {
    if let Some(inside) = &item.inside {
        return patched::fetch(client, conn, roms_root, item, inside, existing.as_ref(), progress).await;
    }
    let detail = client.fetch_rom_detail(conn, item.rom_id).await.map_err(|e| e.to_string())?;
    let stamp = detail.stamp();
    if let Some(now) = &stamp
        && existing.as_ref().is_some_and(|e| !e.is(now))
    {
        return Err(another_game(&detail, now));
    }
    still_the_game(item, &detail, stamp.as_ref())?;
    // A metadata-only rom: RomM knows this build of the game — often a sibling variant — but has no
    // file uploaded for it, so there is genuinely nothing to fetch. Said plainly, because a retry
    // cannot fix it.
    if detail.files.is_empty() {
        return Err("RomM has no file for this build of the game, so there is nothing to download".into());
    }

    let slug = detail.platform_slug.clone().unwrap_or_else(|| item.system_id.clone());
    let dir = match &existing {
        Some(record) => record.dir.clone(),
        None => system_dir(roms_root, &slug),
    };
    make_dir(&dir)?;

    // A rom RomM keeps as its own directory gets that directory here too, as a prefix on every one
    // of its files rather than as a deeper `dir` — see [`Installed::dir`].
    let places = layout::Places::of(&detail);
    let sub = places.folder().map(str::to_string);
    let relative_of = |file: &RomFile| places.path(file);

    let wanted: Vec<&RomFile> = match &item.files {
        Some(ids) => {
            let picked: Vec<_> = detail.files.iter().filter(|f| ids.contains(&f.id)).collect();
            if picked.is_empty() {
                return Err("RomM no longer has the files that were picked — choose again".into());
            }
            picked
        }
        // The game, and the update and DLC that complete it. Its extras — a manual, a hack — are
        // fetched one at a time, when asked for. A folder RomM holds nothing but extras in — a demo
        // filed under `demo/` alone — is fetched whole, as every folder was before categories.
        None => {
            let game: Vec<_> = detail.files.iter().filter(|f| f.comes_with_game()).collect();
            if game.is_empty() { detail.files.iter().collect() } else { game }
        }
    };
    // Extras alone join the game as it is: whether it is up to date is the game's question, not
    // theirs, so they are never taken for an update of it.
    let extras_only = item.files.is_some() && wanted.iter().all(|f| !f.comes_with_game());
    let fingerprint = Fingerprint::of(detail.fs_size_bytes, detail.md5_hash.as_deref());
    // An update replaces what changed; another disc of a set or an extra only adds to what is here.
    let update = !extras_only
        && existing.as_ref().is_some_and(|e| match (&e.fingerprint, &fingerprint) {
            (Some(then), Some(now)) => !then.same(now),
            _ => false,
        });
    let have: HashSet<String> = existing.iter().flat_map(|e| e.files.iter().cloned()).collect();
    let recorded = |relative: &str| existing.as_ref().and_then(|e| e.sums.get(relative));
    // A file is here already when it is at its place at RomM's size. For an update that is not
    // enough on its own, since a file can change and keep its size: RomM's hash has to match the one
    // it had when the file came. A platform RomM doesn't hash has only the size and the name to go
    // by — an update there comes under a name of its own, and the game it updates is fetched once.
    let here = |f: &RomFile| {
        let relative = relative_of(f);
        have.contains(&relative)
            && fs::metadata(dir.join(&relative)).is_ok_and(|m| m.len() == f.size())
            && (!update
                || match (f.sum(), recorded(&relative)) {
                    (Some(now), Some(then)) => now == *then,
                    (None, _) => true,
                    // Hashed now and not then: nothing to tell it by.
                    (Some(_), None) => false,
                })
    };
    let needed: Vec<&RomFile> = wanted.iter().copied().filter(|f| !here(f)).collect();

    // Room for the files, and for unpacking an archive among them before the archive goes.
    let unpacks = |f: &RomFile| f.is_game() && extract::is_archive(&f.file_name) && !extract::keeps_archives(&slug);
    let total = needed.iter().map(|f| f.size()).sum::<u64>();
    let room = total + needed.iter().filter(|f| unpacks(f)).map(|f| f.size()).sum::<u64>();
    room_for(&dir, room)?;

    let total = total.max(1);
    let mut done = 0u64;
    let mut fetched: Vec<(String, bool)> = Vec::new();
    let mut last_report = Instant::now() - PROGRESS_INTERVAL;
    for file in &needed {
        let relative = relative_of(file);
        client
            .download_file(conn, detail.id, file, &dir.join(&relative), |copied| {
                if last_report.elapsed() >= PROGRESS_INTERVAL {
                    last_report = Instant::now();
                    progress(Phase::Fetching(((done + copied) as f32 / total as f32).clamp(0.0, 1.0)));
                }
            })
            .await
            .map_err(|e| format!("{}: {e}", file.file_name))?;
        // The server's figure, not the bytes that arrived, so the running total stays comparable
        // with `total` even on a server that under-reports a file's size.
        done += file.size();
        fetched.push((relative, unpacks(file)));
    }
    progress(Phase::Fetching(1.0));

    // Everything this rom has on disk now: what was here, what arrived. Which are the game itself
    // decides the playlist — an update or a manual beside two discs must not become a third disc.
    let game_files: HashSet<String> = detail.files.iter().filter(|f| f.is_game()).map(&relative_of).collect();
    let playlist_name = match &sub {
        Some(sub) => format!("{sub}/{}.m3u", layout::safe_name(&item.title)),
        None => format!("{}.m3u", layout::safe_name(&item.title)),
    };
    let mut files: Vec<String> = existing.iter().flat_map(|e| e.files.iter().cloned()).filter(|f| *f != playlist_name).collect();
    let mut extracted: HashSet<String> = HashSet::new();
    for (relative, _) in &fetched {
        if !files.contains(relative) {
            files.push(relative.clone());
        }
    }

    // Unpack what came as an archive, where it landed — see [`extract`].
    for (relative, _) in fetched.iter().filter(|(_, unpack)| *unpack) {
        let archive = dir.join(relative);
        let ours: HashSet<PathBuf> = files.iter().map(|f| dir.join(f)).collect();
        let mut last = Instant::now() - PROGRESS_INTERVAL;
        let unpacked = tokio::task::block_in_place(|| {
            extract::unpack(&archive, &|p| ours.contains(p), &mut |fraction| {
                if last.elapsed() >= PROGRESS_INTERVAL {
                    last = Instant::now();
                    progress(Phase::Unpacking(fraction));
                }
            })
        });
        let unpacked = match unpacked {
            Ok(unpacked) => unpacked,
            // Kept as RomM sent it, as every download was before anything here unpacked: an emulator
            // that reads archives may still open it, and fetching it again would read no better.
            Err(extract::Failure::Unreadable(why)) => {
                eprintln!("deckhand: kept {relative} as it came — {why}");
                continue;
            }
            Err(extract::Failure::Device(why)) => return Err(why),
        };
        let _ = fs::remove_file(&archive);
        files.retain(|f| f != relative);
        for path in unpacked {
            if let Ok(inside) = path.strip_prefix(&dir) {
                let inside = inside.to_string_lossy().replace('\\', "/");
                extracted.insert(inside.clone());
                if !files.contains(&inside) {
                    files.push(inside);
                }
            }
        }
    }

    // An update's files RomM no longer has: this install's, so they go. What RomM still has stays —
    // the files the update left as they were, and extras fetched before it.
    if update {
        let on_romm: HashSet<String> = detail.files.iter().map(&relative_of).collect();
        let fresh: HashSet<String> = fetched.iter().map(|(f, _)| f.clone()).chain(extracted.iter().cloned()).collect();
        let kept = |f: &String| fresh.contains(f) || on_romm.contains(f) || layout::noload_for(f).as_deref() == Some(f.as_str());
        for old in files.iter().filter(|f| !kept(f)) {
            let _ = fs::remove_file(dir.join(old));
        }
        files.retain(kept);
    }
    hide_from_es_de(&dir, &mut files);

    // The multi-disc playlist, over every disc here now — relative to the playlist, which sits in the
    // rom's own folder when it has one.
    let discs: Vec<String> = files
        .iter()
        .filter(|f| game_files.contains(*f) || extracted.contains(*f))
        .filter(|f| layout::extension(f) != "m3u")
        .map(|path| match &sub {
            Some(sub) => path.strip_prefix(&format!("{sub}/")).unwrap_or(path).to_string(),
            None => path.clone(),
        })
        .collect();
    let playlist = dir.join(&playlist_name);
    match layout::m3u_content(&discs) {
        Some(content) => {
            fs::write(&playlist, &content).map_err(|e| format!("can't write {}: {e}", playlist.display()))?;
            files.push(playlist_name);
        }
        // Down to one disc, or none: no playlist, and none left over from before.
        None => {
            let _ = fs::remove_file(&playlist);
        }
    }

    // What of the rom this holds, and what that is called when it is not all of it. An update keeps
    // what RomM still has of the files here, extras fetched before it among them.
    let mut source_files: Vec<i64> = existing.as_ref().map(|e| e.source_files.clone()).unwrap_or_default();
    if update {
        source_files.retain(|id| detail.files.iter().any(|f| f.id == *id));
    }
    for file in &wanted {
        if !source_files.contains(&file.id) {
            source_files.push(file.id);
        }
    }
    let complete = detail.files.iter().filter(|f| f.is_game()).all(|f| source_files.contains(&f.id));
    let subset = (!complete).then(|| {
        let mut parts: Vec<String> = existing.as_ref().and_then(|e| e.subset.clone()).into_iter().filter(|_| !update).collect();
        // An extra's label names the extra, not a part of the game.
        if let Some(label) = item.label.as_ref().filter(|_| !extras_only)
            && !parts.iter().any(|p| p.split(", ").any(|x| x == label))
        {
            parts.push(label.clone());
        }
        parts.join(", ")
    });
    // RomM's hash of each file as it came, for the next update to tell it by.
    let mut sums = existing.as_ref().map(|e| e.sums.clone()).unwrap_or_default();
    for file in &needed {
        match file.sum() {
            Some(sum) => sums.insert(relative_of(file), sum),
            None => sums.remove(&relative_of(file)),
        };
    }
    sums.retain(|path, _| files.contains(path));

    let bytes = files.iter().filter_map(|f| fs::metadata(dir.join(f)).ok()).map(|m| m.len()).sum();
    progress(Phase::Unpacking(1.0));
    Ok(Installed {
        // Left blank here and stamped by `Downloads::finish`: this knows which server it talked
        // to, but not which one the session is on, and those have to be the same answer.
        host: String::new(),
        rom_id: item.rom_id,
        inside: None,
        title: item.title.clone(),
        system_id: item.system_id.clone(),
        platform_id: detail.platform_id,
        dir,
        files,
        bytes,
        // Extras alone leave the game as up to date as it was.
        fingerprint: if extras_only { existing.as_ref().and_then(|e| e.fingerprint.clone()) } else { fingerprint },
        source_files,
        sums,
        subset: subset.filter(|s| !s.is_empty()),
        build: item.build.clone(),
        pinned: existing.as_ref().is_some_and(|e| e.pinned),
        formerly: existing.as_ref().map(|e| e.formerly.clone()).unwrap_or_default(),
        stamp,
        astray: false,
        ill_fitting: false,
        installed_at: existing
            .as_ref()
            .and_then(|e| e.installed_at.clone())
            .or_else(|| Some(crate::timestamps::format_timestamp(std::time::SystemTime::now()))),
        played_at: existing.and_then(|e| e.played_at),
    })
}

/// Refuse a download whose id is no longer the game it was asked for: a queue resumed after RomM was
/// rebuilt would otherwise fetch whichever game was scanned into that place.
pub(super) fn still_the_game(item: &QueueItem, detail: &RomDetail, stamp: Option<&Stamp>) -> Result<(), String> {
    match (&item.stamp, stamp) {
        (Some(asked), Some(now)) if !asked.same_rom(now) => Err(another_game(detail, now)),
        _ => Ok(()),
    }
}

fn another_game(detail: &RomDetail, now: &Stamp) -> String {
    let other = detail.name.as_deref().unwrap_or(&now.stem);
    format!("RomM has given this game's id to \"{other}\" since — open the game again to download it")
}

/// The folder a system's games go in, under the downloads folder.
pub(super) fn system_dir(roms_root: &Path, slug: &str) -> PathBuf {
    // In RetroDECK's roms folder, ES-DE's name for the system: the folders it scans are its own.
    let folder = if crate::emulators::retrodeck_roms().as_deref() == Some(roms_root) { crate::emulators::es_system(slug) } else { slug.to_string() };
    roms_root.join(layout::safe_name(&folder))
}

/// Naming the directory is the difference between "download failed" and something the user can act
/// on. A downloads folder pointed at a drive that is no longer mounted fails here first and fails
/// here always, and without this it surfaces as a bare "No such file or directory" naming a file
/// rather than the folder.
pub(super) fn make_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("can't create {} — check where downloads go in Settings: {e}", dir.display()))
}

/// Refuse a download the drive of `dir` has not got `room` bytes for.
pub(super) fn room_for(dir: &Path, room: u64) -> Result<(), String> {
    match storage::available(dir) {
        Some(free) if free < room => Err(format!(
            "not enough space on the drive for {}: it needs {}, and {} is free",
            dir.display(),
            human_bytes(room),
            human_bytes(free)
        )),
        _ => Ok(()),
    }
}

/// Give each folder beside the game ([`layout::beside_the_game`]) an empty `noload.txt`, which ES-DE
/// skips a folder for: without one, ES-DE lists an update as a game of its own. Recorded in `files`
/// like anything the download wrote, so Remove takes it too, and taken away — with the folder, when
/// that leaves it empty — once nothing else of the game's is in the folder.
///
/// Only beside a game: a folder RomM holds nothing but extras in was fetched whole, and what is in
/// it is all there is to start.
pub(super) fn hide_from_es_de(dir: &Path, files: &mut Vec<String>) {
    let is_mark = |f: &String| layout::noload_for(f).as_deref() == Some(f.as_str());
    let game_here = files.iter().any(|f| !layout::beside_the_game(f));
    let marks: std::collections::BTreeSet<String> =
        files.iter().filter(|f| game_here && !is_mark(f)).filter_map(|f| layout::noload_for(f)).collect();
    files.retain(|f| {
        if !is_mark(f) || marks.contains(f) {
            return true;
        }
        let path = dir.join(f);
        let _ = fs::remove_file(&path);
        if let Some(folder) = path.parent() {
            // Refused for a folder something else is still in, which is the test wanted.
            let _ = fs::remove_dir(folder);
        }
        false
    });
    for mark in marks {
        if files.contains(&mark) {
            continue;
        }
        // Not worth failing a download over: what it costs is a line in ES-DE.
        match fs::write(dir.join(&mark), b"") {
            Ok(()) => files.push(mark),
            Err(e) => eprintln!("deckhand: can't write {mark}: {e}"),
        }
    }
}

/// End-to-end tests against a stub RomM server.
///
/// `fetch` is almost entirely *translation*: RomM's library-root paths into local ones, its file
/// list into a write order, and a multi-disc set into a playlist. None of that is exercised by
/// testing [`layout`] alone, because the bug that mattered was in how the two were joined — so
/// these talk HTTP and then look at the disk.
#[cfg(test)]
mod round_trip {
    use super::*;
    use crate::downloads::{delete, shed};
    use std::collections::BTreeMap;
    use crate::testing::stub_server;

    /// A download target in a temp directory of its own, removed when the test ends.
    struct Root(PathBuf);

    impl Root {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("deckhand-fetch-{name}"));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn connection(host: &str) -> Connection {
        Connection {
            host: host.to_string(),
            token: "rmm_test".into(),
            insecure: false,
            token_id: None,
            token_name: None,
            device_id: None,
        }
    }

    fn item(rom_id: i64, system: &str, title: &str) -> QueueItem {
        QueueItem {
            host: String::new(),
            rom_id,
            system_id: system.into(),
            title: title.into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_plain_rom_lands_in_its_platform_folder_under_the_name_romm_knows() {
        let detail = serde_json::json!({
            "id": 7,
            "fs_name": "Golden Tactics (USA).sfc",
            "fs_path": "roms/snes",
            "platform_slug": "snes",
            "files": [{
                "id": 70,
                "file_name": "Golden Tactics (USA).sfc",
                "file_size_bytes": 11,
                "file_path": "roms/snes",
                "category": "game"
            }]
        })
        .to_string();
        // The content route goes first: the detail route's path is a prefix of it, and the stub
        // answers with the first pattern the request line contains.
        let host = stub_server::start(vec![
            ("GET /api/roms/7/content/", 200, "rom-content".into()),
            ("GET /api/roms/7", 200, detail),
        ])
        .await;

        let root = Root::new("flat");
        let client = RommClient::new().unwrap();
        let mut seen: Vec<Phase> = Vec::new();
        let installed = fetch(
            &client,
            &connection(&host),
            &root.0,
            &item(7, "snes", "Golden Tactics"),
            None,
            |f| seen.push(f),
        )
        .await
        .expect("the download succeeds");

        let landed = root.0.join("snes").join("Golden Tactics (USA).sfc");
        assert_eq!(fs::read_to_string(&landed).unwrap(), "rom-content");
        assert_eq!(installed.dir, root.0.join("snes"), "the platform folder, nothing deeper");
        assert_eq!(installed.files, vec!["Golden Tactics (USA).sfc"]);
        assert_eq!(installed.bytes, 11);
        assert!(seen.contains(&Phase::Fetching(1.0)), "and it reports finishing");
        // Nothing is marked installed until it is under its real name.
        assert!(!root.0.join("snes").join("Golden Tactics (USA).sfc.part").exists());
    }

    #[tokio::test]
    async fn a_multi_disc_rom_keeps_its_own_folder_and_gets_a_playlist() {
        let files = |id: i64, name: &str| {
            serde_json::json!({
                "id": id,
                "file_name": name,
                "file_size_bytes": 4,
                // Filed from RomM's library root, *including* the rom's own folder — the shape
                // that was once read as a subpath and rebuilt the whole library under the
                // platform directory.
                "file_path": "roms/psx/Drifter 2 (USA)",
                "category": "game"
            })
        };
        let detail = serde_json::json!({
            "id": 8,
            "fs_name": "Drifter 2 (USA)",
            "fs_path": "roms/psx",
            "platform_slug": "psx",
            "files": [
                files(80, "disc1.cue"),
                files(81, "disc1.bin"),
                files(82, "disc2.cue"),
                files(83, "disc2.bin"),
            ]
        })
        .to_string();
        let host = stub_server::start(vec![
            ("GET /api/roms/8/content/", 200, "disc".into()),
            ("GET /api/roms/8", 200, detail),
        ])
        .await;

        let root = Root::new("multi-disc");
        let client = RommClient::new().unwrap();
        let installed =
            fetch(&client, &connection(&host), &root.0, &item(8, "psx", "Drifter 2"), None, |_| {})
                .await
                .expect("the download succeeds");

        let game_dir = root.0.join("psx").join("Drifter 2 (USA)");
        assert!(game_dir.join("disc1.cue").is_file());
        assert!(game_dir.join("disc2.bin").is_file());
        assert_eq!(
            installed.files,
            vec![
                "Drifter 2 (USA)/disc1.cue",
                "Drifter 2 (USA)/disc1.bin",
                "Drifter 2 (USA)/disc2.cue",
                "Drifter 2 (USA)/disc2.bin",
                "Drifter 2 (USA)/Drifter 2.m3u",
            ],
            "the rom's folder is a prefix on each file, not a deeper `dir`"
        );
        assert_eq!(installed.dir, root.0.join("psx"));
        // The playlist sits beside the discs and names them without the folder they share with it.
        assert_eq!(
            fs::read_to_string(game_dir.join("Drifter 2.m3u")).unwrap(),
            "disc1.cue\ndisc2.cue\n"
        );
        // And nothing from the library root above the platform folder was rebuilt underneath it.
        assert!(!root.0.join("psx").join("roms").exists());

        // Removing it takes the files, the rom's folder and the platform folder it emptied.
        assert_eq!(delete(&installed).unwrap(), 5);
        assert!(!root.0.join("psx").exists());
        assert!(root.0.exists(), "but never the downloads folder itself");
    }

    #[tokio::test]
    async fn a_download_asked_for_before_romm_was_rebuilt_is_not_fetched_as_the_game_now_under_its_id() {
        let detail = serde_json::json!({
            "id": 7,
            "name": "Zephyr",
            "fs_name": "Zephyr (Japan).sfc",
            "fs_name_no_ext": "Zephyr (Japan)",
            "created_at": "2026-10-12T19:00:00+00:00",
            "platform_slug": "snes",
            "files": [{ "id": 70, "file_name": "Zephyr (Japan).sfc", "file_size_bytes": 11, "file_path": "roms/snes" }]
        })
        .to_string();
        let (host, requests) = stub_server::start_recording(vec![("GET /api/roms/7", 200, detail)]).await;

        let root = Root::new("rebuilt-queue");
        let asked = QueueItem {
            stamp: Some(Stamp { stem: "Sunken Harbour (USA)".into(), born: Some("2026-08-01T22:26:48+00:00".into()) }),
            ..item(7, "snes", "Sunken Harbour")
        };
        let error = fetch(&RommClient::new().unwrap(), &connection(&host), &root.0, &asked, None, |_| {})
            .await
            .expect_err("another game is under that id now");

        assert!(error.contains("\"Zephyr\""), "{error}");
        assert!(!requests.lock().unwrap().iter().any(|r| r.contains("/content/")), "nothing of Zephyr's was fetched");
    }

    #[tokio::test]
    async fn a_build_with_no_file_on_the_server_says_so_rather_than_failing_obscurely() {
        // RomM knows this build — often a sibling variant — but has no file uploaded for it, so
        // there is genuinely nothing to fetch and a retry cannot fix it.
        let detail = serde_json::json!({ "id": 9, "platform_slug": "snes", "files": [] }).to_string();
        let host = stub_server::start(vec![("GET /api/roms/9", 200, detail)]).await;

        let root = Root::new("no-files");
        let client = RommClient::new().unwrap();
        let error = fetch(&client, &connection(&host), &root.0, &item(9, "snes", "Ghost"), None, |_| {})
            .await
            .expect_err("there is nothing to download");

        assert!(error.contains("no file for this build"), "{error}");
        assert!(!root.0.join("snes").exists(), "and nothing was created for it");
    }

    #[tokio::test]
    async fn a_refused_file_leaves_no_partial_behind_and_names_the_file() {
        let detail = serde_json::json!({
            "id": 6,
            "fs_name": "Gone.sfc",
            "fs_path": "roms/snes",
            "platform_slug": "snes",
            "files": [{ "id": 60, "file_name": "Gone.sfc", "file_size_bytes": 9, "file_path": "roms/snes" }]
        })
        .to_string();
        let host = stub_server::start(vec![
            ("GET /api/roms/6/content/", 404, "{\"detail\":\"gone\"}".into()),
            ("GET /api/roms/6", 200, detail),
        ])
        .await;

        let root = Root::new("refused");
        let client = RommClient::new().unwrap();
        let error = fetch(&client, &connection(&host), &root.0, &item(6, "snes", "Gone"), None, |_| {})
            .await
            .expect_err("the server refused the file");

        assert!(error.starts_with("Gone.sfc:"), "the reason names the file: {error}");
        assert!(!root.0.join("snes").join("Gone.sfc").exists());
        assert!(
            !root.0.join("snes").join("Gone.sfc.part").exists(),
            "a partial of unknown age is worse than no file at all"
        );
    }

    #[tokio::test]
    async fn one_disc_of_a_set_is_selected_by_id_rather_than_by_name_alone() {
        // Without `file_ids` RomM zips *every* file of a multi-file rom and serves that, so asking
        // by name alone would download the whole set under one disc's name.
        let detail = serde_json::json!({
            "id": 5,
            "fs_name": "Set",
            "fs_path": "roms/psx",
            "platform_slug": "psx",
            "files": [{ "id": 55, "file_name": "a b.chd", "file_size_bytes": 1, "file_path": "roms/psx/Set" }]
        })
        .to_string();
        let (host, requests) = stub_server::start_recording(vec![
            ("GET /api/roms/5/content/", 200, "x".into()),
            ("GET /api/roms/5", 200, detail),
        ])
        .await;

        let root = Root::new("file-ids");
        let client = RommClient::new().unwrap();
        fetch(&client, &connection(&host), &root.0, &item(5, "psx", "Set"), None, |_| {})
            .await
            .expect("the download succeeds");

        let asked = requests.lock().unwrap().clone();
        let content = asked.iter().find(|l| l.contains("/content/")).expect("a content request");
        assert!(content.contains("file_ids=55"), "{content}");
        // The name travels percent-encoded — it is what RomM knows this file as.
        assert!(content.contains("/content/a%20b.chd"), "{content}");
    }

    // --- Choosing, unpacking, updating ----------------------------------------------------------

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn rom_detail(id: i64, platform: &str, files: &[(i64, &str, usize)]) -> Vec<u8> {
        serde_json::json!({
            "id": id,
            "fs_name": files[0].1,
            "fs_path": format!("roms/{platform}"),
            "platform_slug": platform,
            "fs_size_bytes": files.iter().map(|f| f.2).sum::<usize>(),
            "md5_hash": "abc",
            "files": files.iter().map(|(fid, name, size)| serde_json::json!({
                "id": fid, "file_name": name, "file_size_bytes": size, "file_path": format!("roms/{platform}"), "category": "game"
            })).collect::<Vec<_>>(),
        })
        .to_string()
        .into_bytes()
    }

    // Unpacking runs beside the async runtime rather than on it, which wants a runtime with threads.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_zipped_rom_is_unpacked_where_it_landed_and_the_zip_goes() {
        let archive = zip_bytes(&[("Game (USA).cue", b"FILE \"Game (USA).bin\""), ("Game (USA).bin", &[3u8; 64])]);
        let host = stub_server::start_bytes(vec![
            ("GET /api/roms/30/content/", 200, archive.clone()),
            ("GET /api/roms/30", 200, rom_detail(30, "psx", &[(300, "Game (USA).zip", archive.len())])),
        ])
        .await;
        let root = Root::new("unzip");
        let mut phases = Vec::new();
        let installed = fetch(&RommClient::new().unwrap(), &connection(&host), &root.0, &item(30, "psx", "Game"), None, |p| phases.push(p))
            .await
            .expect("downloads and unpacks");
        let mut files = installed.files.clone();
        files.sort();
        assert_eq!(files, ["Game (USA).bin", "Game (USA).cue"]);
        assert!(!root.0.join("psx/Game (USA).zip").exists(), "the archive is gone once unpacked");
        assert_eq!(installed.bytes, 64 + 21);
        assert!(phases.iter().any(|p| matches!(p, Phase::Unpacking(_))));
        assert_eq!(crate::emulators::target(&installed), root.0.join("psx/Game (USA).cue"), "and it launches from what was inside");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_arcade_set_stays_zipped() {
        let archive = zip_bytes(&[("rom.bin", b"set")]);
        let host = stub_server::start_bytes(vec![
            ("GET /api/roms/31/content/", 200, archive.clone()),
            ("GET /api/roms/31", 200, rom_detail(31, "arcade", &[(310, "pellet.zip", archive.len())])),
        ])
        .await;
        let root = Root::new("arcade");
        let installed = fetch(&RommClient::new().unwrap(), &connection(&host), &root.0, &item(31, "arcade", "Pellet Chase"), None, |_| {})
            .await
            .unwrap();
        assert_eq!(installed.files, ["pellet.zip"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_archive_it_cannot_read_is_kept_as_it_came() {
        let archive = b"PK\x03\x04 and then nothing a zip would have".to_vec();
        let host = stub_server::start_bytes(vec![
            ("GET /api/roms/32/content/", 200, archive.clone()),
            ("GET /api/roms/32", 200, rom_detail(32, "psx", &[(320, "Game.zip", archive.len())])),
        ])
        .await;
        let root = Root::new("unreadable");
        let installed = fetch(&RommClient::new().unwrap(), &connection(&host), &root.0, &item(32, "psx", "Game"), None, |_| {})
            .await
            .expect("the download stands, archived");
        assert_eq!(installed.files, ["Game.zip"]);
        assert_eq!(fs::read(root.0.join("psx/Game.zip")).unwrap(), archive, "as RomM sent it");
    }

    /// A game in a folder of its own, the way RomM keeps one with an update and extras: each file in
    /// the folder its category is named after. `md5` is RomM's hash of the rom, and of each file —
    /// None, as on a platform RomM doesn't hash.
    fn folder_game(id: i64, platform: &str, md5: Option<&str>, files: &[(i64, &str, &str, usize, Option<&str>)]) -> String {
        serde_json::json!({
            "id": id,
            "fs_name": "Game",
            "fs_path": format!("roms/{platform}"),
            "platform_slug": platform,
            "fs_size_bytes": files.iter().map(|f| f.3).sum::<usize>(),
            "md5_hash": md5,
            "files": files.iter().map(|(file, category, name, size, md5)| serde_json::json!({
                "id": file,
                "file_name": name,
                "file_size_bytes": size,
                "category": category,
                "md5_hash": md5,
                "file_path": if *category == "game" { format!("roms/{platform}/Game") } else { format!("roms/{platform}/Game/{category}") },
            })).collect::<Vec<_>>(),
        })
        .to_string()
    }

    /// The content requests a stub saw, by the file ids they asked for.
    fn fetched(requests: &stub_server::Requests) -> Vec<i64> {
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.contains("/content/"))
            .filter_map(|line| line.split("file_ids=").nth(1)?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok())
            .collect()
    }

    fn sorted(files: &[String]) -> Vec<&str> {
        let mut files: Vec<&str> = files.iter().map(String::as_str).collect();
        files.sort_unstable();
        files
    }

    #[tokio::test]
    async fn a_game_comes_with_its_update_and_dlc_and_leaves_its_extras_on_romm() {
        let detail = folder_game(50, "switch", None, &[
            (501, "game", "Game.xci", 7, None),
            (502, "update", "Game [v1].nsp", 3, None),
            (503, "dlc", "Game DLC.nsp", 4, None),
            (504, "manual", "Game.pdf", 5, None),
        ]);
        let (host, requests) = stub_server::start_recording(vec![
            ("GET file_ids=501", 200, "x".repeat(7)),
            ("GET file_ids=502", 200, "u".repeat(3)),
            ("GET file_ids=503", 200, "d".repeat(4)),
            ("GET /api/roms/50", 200, detail),
        ])
        .await;
        let root = Root::new("game-with-update");
        let installed = fetch(&RommClient::new().unwrap(), &connection(&host), &root.0, &item(50, "switch", "Game"), None, |_| {})
            .await
            .expect("the download succeeds");

        assert_eq!(fetched(&requests), [501, 502, 503], "the manual stays on RomM until it is asked for");
        assert_eq!(
            sorted(&installed.files),
            ["Game/Game.xci", "Game/dlc/Game DLC.nsp", "Game/dlc/noload.txt", "Game/update/Game [v1].nsp", "Game/update/noload.txt"]
        );
        // ES-DE skips a folder holding one, so the update is not listed as a game of its own.
        assert_eq!(fs::read(root.0.join("switch/Game/update/noload.txt")).unwrap(), b"");
        assert_eq!(installed.bytes, 7 + 3 + 4);
        assert_eq!(crate::emulators::target(&installed), root.0.join("switch/Game/Game.xci"), "the game is what starts, not its update");
        assert_eq!(installed.subset, None, "and it is the whole game");
    }

    /// [`folder_game`] downloaded whole, and its manual after it — what the update tests start from.
    async fn with_its_manual(root: &Root) -> (Installed, Installed) {
        let detail = folder_game(51, "switch", None, &[
            (511, "game", "Game.xci", 7, None),
            (512, "update", "Game [v1].nsp", 3, None),
            (514, "manual", "Game.pdf", 5, None),
        ]);
        let host = stub_server::start(vec![
            ("GET file_ids=511", 200, "x".repeat(7)),
            ("GET file_ids=512", 200, "u".repeat(3)),
            ("GET file_ids=514", 200, "m".repeat(5)),
            ("GET /api/roms/51", 200, detail),
        ])
        .await;
        let client = RommClient::new().unwrap();
        let game = fetch(&client, &connection(&host), &root.0, &item(51, "switch", "Game"), None, |_| {}).await.unwrap();
        let manual = QueueItem { files: Some(vec![514]), label: Some("Manual".into()), extra: true, ..item(51, "switch", "Game") };
        let with_manual = fetch(&client, &connection(&host), &root.0, &manual, Some(game.clone()), |_| {}).await.unwrap();
        (game, with_manual)
    }

    #[tokio::test]
    async fn an_extra_joins_the_game_as_it_is() {
        let root = Root::new("extra-joins");
        let (game, with_manual) = with_its_manual(&root).await;
        assert_eq!(
            sorted(&with_manual.files),
            ["Game/Game.xci", "Game/manual/Game.pdf", "Game/manual/noload.txt", "Game/update/Game [v1].nsp", "Game/update/noload.txt"]
        );
        assert_eq!(with_manual.subset, None, "still the whole game, not a part of it called Manual");
        assert_eq!(with_manual.fingerprint, game.fingerprint, "and as up to date as it was: the manual is no update of it");
        assert_eq!(with_manual.source_files, [511, 512, 514]);
    }

    #[tokio::test]
    async fn an_update_fetches_only_what_changed_and_keeps_the_extras_here() {
        let root = Root::new("update-changed");
        let (game, with_manual) = with_its_manual(&root).await;
        // RomM has a newer update in place of the old one; the game and the manual are as they were.
        let detail = folder_game(51, "switch", None, &[
            (511, "game", "Game.xci", 7, None),
            (515, "update", "Game [v2].nsp", 6, None),
            (514, "manual", "Game.pdf", 5, None),
        ]);
        let (host, requests) = stub_server::start_recording(vec![
            ("GET file_ids=511", 200, "x".repeat(7)),
            ("GET file_ids=515", 200, "v".repeat(6)),
            ("GET file_ids=514", 200, "m".repeat(5)),
            ("GET /api/roms/51", 200, detail),
        ])
        .await;
        let updated = fetch(&RommClient::new().unwrap(), &connection(&host), &root.0, &item(51, "switch", "Game"), Some(with_manual), |_| {})
            .await
            .unwrap();

        assert_eq!(fetched(&requests), [515], "the new update alone, not the game again");
        assert!(!root.0.join("switch/Game/update/Game [v1].nsp").exists(), "the update RomM no longer has goes");
        assert_eq!(
            sorted(&updated.files),
            ["Game/Game.xci", "Game/manual/Game.pdf", "Game/manual/noload.txt", "Game/update/Game [v2].nsp", "Game/update/noload.txt"],
            "and the manual fetched before it stays"
        );
        let mut ids = updated.source_files.clone();
        ids.sort_unstable();
        assert_eq!(ids, [511, 514, 515]);
        assert_ne!(updated.fingerprint, game.fingerprint, "it is RomM's version now");
    }

    #[tokio::test]
    async fn on_a_hashed_platform_an_update_fetches_again_a_file_whose_hash_changed_at_the_same_size() {
        let files = |b: &'static str| [(521, "game", "Game (Disc 1).chd", 4, Some("a1")), (522, "game", "Game (Disc 2).chd", 4, Some(b))];
        let routes = |detail: String| {
            vec![("GET file_ids=521", 200, "aaaa".to_string()), ("GET file_ids=522", 200, "bbbb".to_string()), ("GET /api/roms/52", 200, detail)]
        };
        let client = RommClient::new().unwrap();
        let root = Root::new("update-hashed");
        let host = stub_server::start(routes(folder_game(52, "psx", Some("r1"), &files("b1")))).await;
        let first = fetch(&client, &connection(&host), &root.0, &item(52, "psx", "Game"), None, |_| {}).await.unwrap();
        assert_eq!(first.sums.get("Game/Game (Disc 2).chd").map(String::as_str), Some("b1"));

        let (host, requests) = stub_server::start_recording(routes(folder_game(52, "psx", Some("r2"), &files("b2")))).await;
        let second = fetch(&client, &connection(&host), &root.0, &item(52, "psx", "Game"), Some(first), |_| {}).await.unwrap();
        assert_eq!(fetched(&requests), [522], "the disc RomM hashes differently, and not the one it hashes the same");
        assert_eq!(second.sums.get("Game/Game (Disc 2).chd").map(String::as_str), Some("b2"));

        // A record from before hashes were kept has nothing to tell an unchanged file by.
        let (host, requests) = stub_server::start_recording(routes(folder_game(52, "psx", Some("r3"), &files("b2")))).await;
        let unhashed = Installed { sums: BTreeMap::new(), ..second };
        fetch(&client, &connection(&host), &root.0, &item(52, "psx", "Game"), Some(unhashed), |_| {}).await.unwrap();
        assert_eq!(fetched(&requests), [521, 522]);
    }

    #[tokio::test]
    async fn taking_an_extra_off_leaves_the_game_and_its_folder_goes_with_it() {
        let root = Root::new("extra-off");
        let (game, with_manual) = with_its_manual(&root).await;
        let left = shed(&with_manual, &[514], &["Game/manual/Game.pdf".to_string()]);
        assert!(!root.0.join("switch/Game/manual").exists(), "the manual, its noload.txt and the folder they were in");
        assert_eq!(sorted(&left.files), sorted(&game.files));
        assert_eq!(left.source_files, [511, 512]);
        assert_eq!(left.bytes, game.bytes);
        assert!(root.0.join("switch/Game/Game.xci").exists());
    }

    #[tokio::test]
    async fn a_folder_of_nothing_but_extras_is_fetched_whole_and_is_what_starts() {
        let detail = folder_game(56, "psx", None, &[(561, "demo", "Game (Demo).iso", 3, None)]);
        let host = stub_server::start(vec![("GET file_ids=561", 200, "iso".into()), ("GET /api/roms/56", 200, detail)]).await;
        let root = Root::new("only-extras");
        let installed = fetch(&RommClient::new().unwrap(), &connection(&host), &root.0, &item(56, "psx", "Game"), None, |_| {})
            .await
            .expect("the download succeeds");
        assert_eq!(installed.files, ["Game/demo/Game (Demo).iso"], "and not hidden from ES-DE: it is all there is");
        assert_eq!(crate::emulators::target(&installed), root.0.join("psx/Game/demo/Game (Demo).iso"));
    }

    #[tokio::test]
    async fn one_disc_then_the_other_makes_the_whole_set_with_its_playlist() {
        let host = stub_server::start_bytes(vec![
            ("GET /api/roms/40/content/", 200, b"disc".to_vec()),
            ("GET /api/roms/40", 200, rom_detail(40, "psx", &[(401, "LL (Disc 1).chd", 4), (402, "LL (Disc 2).chd", 4)])),
        ])
        .await;
        let root = Root::new("discs");
        let client = RommClient::new().unwrap();
        let one = QueueItem { files: Some(vec![401]), label: Some("Disc 1".into()), ..item(40, "psx", "LL") };
        let first = fetch(&client, &connection(&host), &root.0, &one, None, |_| {}).await.unwrap();
        assert_eq!(first.files, ["LL (Disc 1).chd"], "only the disc picked, and no playlist for one disc");
        assert_eq!((first.subset.as_deref(), first.name()), (Some("Disc 1"), "LL — Disc 1".to_string()));

        let two = QueueItem { files: Some(vec![402]), label: Some("Disc 2".into()), ..item(40, "psx", "LL") };
        let both = fetch(&client, &connection(&host), &root.0, &two, Some(first), |_| {}).await.unwrap();
        assert_eq!(both.files, ["LL (Disc 1).chd", "LL (Disc 2).chd", "LL.m3u"], "the set, and its playlist over both");
        assert_eq!(both.subset, None, "the whole game is here now");
        assert_eq!(both.source_files, [401, 402]);
        assert_eq!(fs::read_to_string(root.0.join("psx/LL.m3u")).unwrap(), "LL (Disc 1).chd\nLL (Disc 2).chd\n");
    }

}
