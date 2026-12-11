//! Serde models for the RomM HTTP API — a port of `net/Models.kt`, trimmed to what the Home view
//! and pairing actually read.
//!
//! Every field is `Option`/`#[serde(default)]` for the same reason the Kotlin models are: RomM's
//! field names vary across server versions, and a library fetch that fails to decode one rom
//! should lose that rom, not the page.

use serde::{Deserialize, Serialize};

use crate::library::Stamp;

/// `GET /api/users/me` — fetched right after pairing to prove the token works, and by the detail
/// page for which achievements this user has earned.
#[derive(Debug, Clone, Deserialize)]
pub struct UserInfo {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub username: Option<String>,
    /// The RetroAchievements account linked to this RomM user, if any.
    #[serde(default)]
    pub ra_username: Option<String>,
    /// That account's progress, per game, as RomM last fetched it from RetroAchievements.
    #[serde(default)]
    pub ra_progression: Option<RaProgression>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RaProgression {
    #[serde(default, deserialize_with = "null_as_empty")]
    pub results: Vec<RaGameProgress>,
}

/// One game's RetroAchievements progress for this user.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RaGameProgress {
    /// The game's RetroAchievements id — [`Rom::ra_id`].
    #[serde(default)]
    pub rom_ra_id: Option<i64>,
    /// How many of the game's achievements this user has — RetroAchievements' own count, which is
    /// exact where matching the list below by badge is not.
    #[serde(default)]
    pub num_awarded: Option<i64>,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub earned_achievements: Vec<EarnedAchievement>,
}

/// An achievement this user has, named by its badge — RomM's key for it here.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct EarnedAchievement {
    /// The achievement's badge id: [`Achievement::badge_id`].
    pub id: String,
    /// When, as RetroAchievements gives it: `2026-08-06 19:19:21`.
    #[serde(default)]
    pub date: Option<String>,
    /// When in hardcore mode, if it was.
    #[serde(default)]
    pub date_hardcore: Option<String>,
}

/// RomM's answer to a device asking to be approved (`POST /api/auth/device/init`).
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceAuthStart {
    /// The secret this device polls with.
    pub device_code: String,
    /// The short code the approving page shows, and the QR carries.
    pub user_code: String,
    /// The web page that approves it, with the code filled in — relative to the server.
    #[serde(default)]
    pub verification_path_complete: Option<String>,
    #[serde(default)]
    pub verification_path: Option<String>,
    /// How long the code lives, and how often to ask, in seconds.
    #[serde(default)]
    pub expires_in: Option<u64>,
    #[serde(default)]
    pub interval: Option<u64>,
}

/// The token, once the device has been approved (`POST /api/auth/device/token`).
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceAuthToken {
    pub access_token: String,
    /// The RomM device the token is bound to — what save sync sends as this install.
    #[serde(default)]
    pub device_id: Option<String>,
}

/// The pairing response (`ClientTokenCreateSchema`): the secret plus the identity RomM gave it,
/// which is what makes it revocable.
#[derive(Debug, Clone, Deserialize)]
pub struct PairedToken {
    /// RomM sends the secret as `raw_token`; [`crate::romm::client`] falls back to other spellings.
    #[serde(default)]
    pub raw_token: Option<String>,
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Platform {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub fs_slug: Option<String>,
    #[serde(default)]
    pub rom_count: i64,
}

impl Platform {
    pub fn display_name(&self) -> String {
        self.name
            .clone()
            .or_else(|| self.slug.clone())
            .or_else(|| self.fs_slug.clone())
            .unwrap_or_else(|| format!("Platform #{}", self.id))
    }
}

/// Per-user data RomM keeps for a game (`rom_user`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RomUser {
    #[serde(default)]
    pub last_played: Option<String>,
    #[serde(default)]
    pub now_playing: bool,
    /// Hidden by this user in RomM: left out of the library here too.
    #[serde(default)]
    pub hidden: bool,
    /// On this user's backlog — one of Home's shelves.
    #[serde(default)]
    pub backlogged: bool,
    /// Where this user stands with it: `incomplete`, `finished`, `completed_100`, `retired`,
    /// `never_playing`, or nothing set.
    #[serde(default)]
    pub status: Option<String>,
}

/// Other builds of the same game, collapsed under one tile by `group_by_meta_id`.
#[derive(Debug, Clone, Deserialize)]
pub struct SiblingRom {
    pub id: i64,
    /// The build's file name without its extension — what an emulator names its save after, and
    /// so how a save made with a regional build finds that build rather than the tile's.
    #[serde(default)]
    pub fs_name_no_ext: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct RomMetadata {
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub companies: Vec<String>,
    /// How many can play, as a display range ("1-2"). RomM sends a string, not a number.
    #[serde(default)]
    pub player_count: Option<String>,
    /// RomM sends this in **milliseconds**, where IGDB's own field is seconds — verified against a
    /// live server (Legend of Mana is `931996800000`, i.e. 1999-07-15). Anything reading it must
    /// check the magnitude rather than trusting either: taken as seconds regardless, every game
    /// renders as year 31501.
    #[serde(default)]
    pub first_release_date: Option<i64>,
    #[serde(default)]
    pub average_rating: Option<f64>,
}

impl RomMetadata {
    /// Anything past this can only be a millisecond value: as seconds it would land ~29,000 years
    /// from now. RomM sends milliseconds here where IGDB's own field is seconds, so this reads the
    /// magnitude rather than trusting either — taking it as seconds regardless rendered every game
    /// as year 31501.
    const MILLIS_THRESHOLD: i64 = 100_000_000_000;

    pub fn release_year(&self) -> Option<i32> {
        let raw = self.first_release_date?;
        let seconds = if raw.abs() >= Self::MILLIS_THRESHOLD { raw / 1000 } else { raw };
        // 1970 + whole years. Good enough for a year label and avoids a date dependency.
        Some(1970 + (seconds as f64 / 31_556_952.0).floor() as i32)
    }

    /// IGDB's 0-100 aggregate remapped to 0-5 stars, or None when unrated.
    pub fn rating_out_of_five(&self) -> Option<f32> {
        self.average_rating
            .filter(|r| *r > 0.0)
            .map(|r| (r / 20.0) as f32)
    }
}

/// ScreenScraper artwork paths. See [`RomSsMetadata::resource_url_path`] for why the prefix matters.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RomSsMetadata {
    /// Transparent title-art wordmark.
    #[serde(default)]
    pub logo_path: Option<String>,
    /// A 1024x512 banner: the platform in a sidebar down the left quarter, then the game's wordmark
    /// centred over a dark textured field. Not an arcade marquee despite the name.
    #[serde(default)]
    pub marquee_path: Option<String>,
    /// A 745x745 composite on transparency: box art, a gameplay screenshot and the physical media.
    /// Note it carries the wordmark too — anything drawing this beside `logo_path` shows the same
    /// lettering twice.
    #[serde(default)]
    pub miximage_v2_path: Option<String>,
}

impl RomSsMetadata {
    /// `ss_metadata`'s paths are stored **relative to RomM's resource root**
    /// (`roms/9/891/logo/logo.png`), unlike `path_cover_large`, which arrives already absolute.
    /// Requesting the bare path returns RomM's SPA shell — HTTP 200 with an HTML body — so a
    /// consumer that skipped this prefix would not error, it would just silently render its
    /// fallback forever.
    pub const RESOURCE_ROOT: &'static str = "/assets/romm/resources/";

    fn resource_url_path(path: &Option<String>) -> Option<String> {
        let p = path.as_deref().map(str::trim).filter(|p| !p.is_empty())?;
        if p.starts_with("http://") || p.starts_with("https://") || p.starts_with('/') {
            Some(p.to_string())
        } else {
            Some(format!("{}{p}", Self::RESOURCE_ROOT))
        }
    }

    pub fn logo_url_path(&self) -> Option<String> {
        Self::resource_url_path(&self.logo_path)
    }
    pub fn marquee_url_path(&self) -> Option<String> {
        Self::resource_url_path(&self.marquee_path)
    }
    pub fn miximage_url_path(&self) -> Option<String> {
        Self::resource_url_path(&self.miximage_v2_path)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Rom {
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub fs_name: Option<String>,
    #[serde(default)]
    pub fs_name_no_ext: Option<String>,
    #[serde(default)]
    pub fs_extension: Option<String>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub platform_id: Option<i64>,
    #[serde(default)]
    pub platform_slug: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    // RomM field names vary across versions; accept the long and short variants.
    #[serde(default)]
    pub path_cover_small: Option<String>,
    #[serde(default)]
    pub path_cover_s: Option<String>,
    #[serde(default)]
    pub path_cover_large: Option<String>,
    #[serde(default)]
    pub path_cover_l: Option<String>,
    #[serde(default)]
    pub rom_user: Option<RomUser>,
    /// The list endpoint carries this too, so the library knows each game's rating without a
    /// per-game detail fetch.
    #[serde(default)]
    pub metadatum: Option<RomMetadata>,
    /// When RomM added this rom — drives Home's "Recently added" shelf.
    #[serde(default)]
    pub created_at: Option<String>,
    /// When RomM last changed the rom — a rescrape or a rename moves it as much as an edit does.
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub sibling_roms: Vec<SiblingRom>,
    #[serde(default)]
    pub ss_metadata: Option<RomSsMetadata>,
    /// On-disk size of the rom on the server, for the detail page's SIZE stat.
    #[serde(default)]
    pub fs_size_bytes: Option<i64>,
    /// Screenshot paths, already absolute (`/assets/romm/resources/…`) unlike `ss_metadata`'s.
    /// Carried on the *list* response, so the detail page needs no per-game fetch.
    #[serde(default)]
    pub merged_screenshots: Vec<String>,
    /// RomM's hash over the rom's content. With [`Rom::fs_size_bytes`] it is what tells a game
    /// downloaded here from the one RomM holds now — see [`crate::downloads`]'s update check. The
    /// list carries it where it carries no per-file detail at all.
    #[serde(default)]
    pub md5_hash: Option<String>,
    /// More than one file: a multi-disc set, or a game kept as a folder of files.
    #[serde(default)]
    pub has_multiple_files: bool,
    /// HowLongToBeat's figures, when RomM has matched the game there.
    #[serde(default)]
    pub hltb_metadata: Option<HltbMetadata>,
    /// The game's RetroAchievements id, which keys this user's progress on it.
    #[serde(default)]
    pub ra_id: Option<i64>,
    /// The file has gone from RomM's own disk since it was scanned: there is nothing to download.
    #[serde(default)]
    pub missing_from_fs: bool,
    /// False for a game RomM knows of but holds no file for. Absent on an older RomM, which is read
    /// as having one.
    #[serde(default)]
    pub has_file_on_disk: Option<bool>,
    /// What RomM read out of the file name's tags: `["USA"]`, a revision of `"1"`, and whatever
    /// else was tagged (`Beta`, `Proto`).
    #[serde(default, deserialize_with = "null_as_empty")]
    pub regions: Vec<String>,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub tags: Vec<String>,
    /// Other titles the game is known by — an abbreviation, the Japanese release's name.
    #[serde(default, deserialize_with = "null_as_empty")]
    pub alternative_names: Vec<String>,
    /// RetroAchievements' list for the game. Counted here and not kept: the whole list runs to
    /// dozens of entries a game, and the detail page fetches it for the one game it shows.
    #[serde(default)]
    pub merged_ra_metadata: Option<RaCount>,
}

/// RetroAchievements' list for a game, counted without being kept.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RaCount {
    #[serde(default, deserialize_with = "null_as_empty")]
    pub achievements: Vec<serde::de::IgnoredAny>,
}

/// RetroAchievements' list for a game, whole — what the detail page shows.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RaMetadata {
    #[serde(default, deserialize_with = "null_as_empty")]
    pub achievements: Vec<Achievement>,
}

/// A list RomM may send as `null` rather than leave out, read as empty: one game's odd field must
/// not cost the whole page of games it arrived in.
fn null_as_empty<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

/// One RetroAchievements achievement, as RomM carries it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Achievement {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub points: Option<i64>,
    /// How many RetroAchievements players have unlocked it — its rarity.
    #[serde(default)]
    pub num_awarded: Option<i64>,
    /// The badge's id, which is how RomM names an achievement this user has earned.
    #[serde(default)]
    pub badge_id: Option<String>,
    /// The badge, kept on RomM's own disk (`/assets/romm/resources/…`).
    #[serde(default)]
    pub badge_path: Option<String>,
    /// The same badge on RetroAchievements' site, for a RomM that has not stored it.
    #[serde(default)]
    pub badge_url: Option<String>,
    /// The greyed-out badge for one not yet earned, on RomM's disk and on RetroAchievements'.
    #[serde(default)]
    pub badge_path_lock: Option<String>,
    #[serde(default)]
    pub badge_url_lock: Option<String>,
    #[serde(default)]
    pub display_order: Option<i64>,
    /// `progression`, `win_condition`, `missable` — or nothing.
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
}

/// HowLongToBeat's averages for a game, in seconds, as RomM keeps them. Each is absent when nobody
/// has logged that kind of playthrough.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HltbMetadata {
    /// The main story alone — HowLongToBeat's headline figure.
    #[serde(default)]
    pub main_story: Option<i64>,
    #[serde(default)]
    pub main_plus_extra: Option<i64>,
    #[serde(default)]
    pub completionist: Option<i64>,
}

impl Rom {
    /// Hidden by this user in RomM.
    pub fn hidden(&self) -> bool {
        self.rom_user.as_ref().is_some_and(|u| u.hidden)
    }

    /// RomM's name for this build, from the tags it read out of the file name: `USA · Rev 1`.
    /// None when it read none.
    pub fn build_label(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if !self.regions.is_empty() {
            parts.push(self.regions.join(", "));
        }
        if let Some(revision) = self.revision.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
            parts.push(format!("Rev {revision}"));
        }
        parts.extend(self.tags.iter().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()));
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// The rom's file name without its extension, which is what RetroArch names a battery save
    /// after: `Chrono Trigger (USA).sfc` saves as `Chrono Trigger (USA).srm`.
    pub fn file_stem(&self) -> Option<String> {
        file_stem(self.fs_name_no_ext.as_deref(), self.fs_name.as_deref(), self.fs_extension.as_deref())
    }

    /// Which rom this is, as everything that keeps its id keeps it — see [`Stamp`].
    pub fn stamp(&self) -> Option<Stamp> {
        Some(Stamp { stem: self.file_stem()?, born: self.created_at.clone() })
    }

    pub fn display_name(&self) -> String {
        self.name
            .clone()
            .or_else(|| self.fs_name.clone())
            .or_else(|| self.file_name.clone())
            .unwrap_or_else(|| format!("Game #{}", self.id))
    }

    /// Resolve a usable cover URL against `host` from RomM's *own* stored assets, largest first.
    ///
    /// The remote `url_cover` (IGDB/ScreenScraper) is deliberately not a fallback: RomM is the
    /// single source of truth for art, so a game RomM hasn't stored a cover for shows the designed
    /// placeholder rather than reaching out to a third-party CDN.
    pub fn cover_url(&self, host: &str) -> Option<String> {
        let candidate = [
            &self.path_cover_large,
            &self.path_cover_l,
            &self.path_cover_small,
            &self.path_cover_s,
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .find(|c| !c.trim().is_empty())?;

        let host = host.trim_end_matches('/');
        Some(if candidate.starts_with("http://") || candidate.starts_with("https://") {
            candidate.to_string()
        } else if candidate.starts_with('/') {
            format!("{host}{candidate}")
        } else {
            format!("{host}/{candidate}")
        })
    }
}

/// One file of a rom (`GET /api/roms/{id}`'s `files`) — the unit a download actually fetches.
///
/// A plain rom has one; a multi-disc game has one per disc; a folder-structured rom (RomM calls it
/// Structure A — a PS3 title, say) has a whole tree of them.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RomFile {
    pub id: i64,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub file_size_bytes: i64,
    /// The directory holding this file, **from RomM's library root** — `roms/psx` for a rom that
    /// sits directly in the platform folder, `roms/psx/Driver 2 (USA)` for one with its own
    /// directory. It is *not* a subpath within the rom's own folder; see
    /// [`crate::downloads::layout`] for how the two are told apart, and what reading it the other
    /// way cost.
    #[serde(default)]
    pub file_path: String,
    /// RomM's `RomFileCategory` — "game", "update", "dlc", "patch", "manual", … — or None on a
    /// server too old to categorise files, which is treated the same as "game". RomM takes it from
    /// the first folder below the game's own, so only a game with a folder of its own has any but
    /// "game" — see [`crate::downloads::layout::beside_the_game`].
    #[serde(default)]
    pub category: Option<String>,
    /// RomM's hashes of the file. None on a platform it doesn't hash (Switch, PS3), and on one where
    /// hashing is turned off.
    #[serde(default)]
    pub md5_hash: Option<String>,
    #[serde(default)]
    pub sha1_hash: Option<String>,
    /// Whether RomM's last scan found this file gone from disk. One that is keys no channel — see
    /// [`RomDetail::channel_file`].
    #[serde(default)]
    pub missing_from_fs: bool,
}

/// What a file of a game is to it, by RomM's category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The game itself: its file, or its discs.
    Game,
    /// What completes the game, and so comes with it: an update, DLC.
    AddOn,
    /// Everything else — a hack, a translation, a manual, a soundtrack, and any category RomM adds
    /// later — fetched only when asked for.
    Extra,
}

impl RomFile {
    /// Whether this file is the game itself rather than something shipped alongside it. An
    /// uncategorised file counts: only a server new enough to label them says anything here, and
    /// on an older one every file is the game.
    pub fn is_game(&self) -> bool {
        self.category.as_deref().is_none_or(|c| c == "game")
    }

    pub fn part(&self) -> Part {
        match self.category.as_deref() {
            None | Some("game") => Part::Game,
            Some("update" | "dlc") => Part::AddOn,
            Some(_) => Part::Extra,
        }
    }

    /// Whether downloading the game brings this file: the game's own files, its update and its DLC.
    pub fn comes_with_game(&self) -> bool {
        self.part() != Part::Extra
    }

    /// Whether a save channel may key to this file — RomM's `channel_files`: one of the game's own
    /// files, still on disk.
    pub fn keys_a_channel(&self) -> bool {
        self.is_game() && !self.missing_from_fs
    }

    /// Whether this is the descriptor an emulator loads for a multi-file disc set, which RomM's
    /// `sync_file` takes ahead of the tracks it points at. `m3u` is deliberately not one of them:
    /// RomM's `LOADER_EXTENSIONS` leaves it out, so a playlist does not win a game's channel.
    fn is_loader(&self) -> bool {
        // RomM reads the extension as `file_name.rsplit(".", 1)[-1]`, which for a name with no dot
        // is the whole name, so a file called `cue` would count. Mirrored rather than corrected:
        // the two have to agree on the same file or Deckhand keys to a channel RomM does not.
        let name = &self.file_name;
        let ext = name.rsplit_once('.').map_or(name.as_str(), |(_, ext)| ext).to_ascii_lowercase();
        matches!(ext.as_str(), "cue" | "gdi" | "ccd" | "mds" | "toc")
    }

    /// How the file's category reads on a page: "Update", "DLC", "Manual".
    pub fn category_label(&self) -> String {
        match self.category.as_deref() {
            None | Some("game") => "Game".into(),
            Some("dlc") => "DLC".into(),
            Some(other) => {
                let mut chars = other.chars();
                chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
            }
        }
    }

    /// RomM's hash of the file — MD5, else SHA-1 — or None where it made none.
    pub fn sum(&self) -> Option<String> {
        [&self.md5_hash, &self.sha1_hash]
            .into_iter()
            .flatten()
            .map(|hash| hash.trim().to_lowercase())
            .find(|hash| !hash.is_empty())
    }

    pub fn size(&self) -> u64 {
        self.file_size_bytes.max(0) as u64
    }
}

/// `GET /api/roms/{id}` — the one per-game fetch this build makes: to download a game, and on the
/// page of one downloaded in a folder of its own, for the extras RomM keeps beside it.
///
/// Browsing deliberately needs none of this: the list response carries everything the grid and the
/// detail page draw. What is only here is `files` — the list sends none — which is what a download
/// has to be told.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RomDetail {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    /// The rom's own entry inside its platform directory: a file name for a plain rom, a folder
    /// name for one that has its own directory.
    #[serde(default)]
    pub fs_name: Option<String>,
    /// The **platform's** directory on RomM's filesystem, from the library root (`roms/psx`) — the
    /// same for every rom on that platform, and never blank.
    #[serde(default)]
    pub fs_path: Option<String>,
    #[serde(default)]
    pub platform_id: Option<i64>,
    #[serde(default)]
    pub platform_slug: Option<String>,
    #[serde(default)]
    pub files: Vec<RomFile>,
    /// A game the user logged without files of their own — a cartridge or disc on a shelf. Its save
    /// channels key by its rom id, there being no file to key to.
    #[serde(default)]
    pub is_physical: bool,
    /// See [`Rom::fs_size_bytes`] and [`Rom::md5_hash`]: what a download records as the version it
    /// took.
    #[serde(default)]
    pub fs_size_bytes: Option<i64>,
    #[serde(default)]
    pub md5_hash: Option<String>,
    /// The other builds of this game RomM knows — regions, revisions, hacks.
    #[serde(default)]
    pub sibling_roms: Vec<SiblingRom>,
    /// RetroAchievements' list, whole — the detail page's Achievements section.
    #[serde(default)]
    pub merged_ra_metadata: Option<RaMetadata>,
    /// See [`Rom::file_stem`] and [`Rom::created_at`]: what a download records as the rom it took.
    #[serde(default)]
    pub fs_name_no_ext: Option<String>,
    #[serde(default)]
    pub fs_extension: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
}

impl RomDetail {
    /// Which rom this is — see [`Stamp`].
    pub fn stamp(&self) -> Option<Stamp> {
        let stem = file_stem(self.fs_name_no_ext.as_deref(), self.fs_name.as_deref(), self.fs_extension.as_deref())?;
        Some(Stamp { stem, born: self.created_at.clone() })
    }
}

/// A rom's file name without its extension: RomM's own `fs_name_no_ext`, or `fs_name` with
/// `fs_extension` taken off for a server that does not send it. A rom kept as a folder has no
/// extension, and its name is already the stem.
fn file_stem(no_ext: Option<&str>, name: Option<&str>, extension: Option<&str>) -> Option<String> {
    if let Some(stem) = no_ext.filter(|s| !s.trim().is_empty()) {
        return Some(stem.to_string());
    }
    let name = name.filter(|s| !s.trim().is_empty())?;
    let stem = match extension.filter(|e| !e.is_empty()) {
        Some(ext) => name.strip_suffix(ext).and_then(|s| s.strip_suffix('.')).unwrap_or(name),
        None => name,
    };
    Some(stem.to_string())
}

/// A BIOS or firmware file RomM holds for a platform (`GET /api/firmware?platform_id=`).
///
/// `file_name` is already the name the emulators look for — `scph5501.bin`, `dc_boot.bin` — because
/// RomM validates uploads against the known-BIOS tables, so a file lands in the BIOS folder as it is.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Firmware {
    pub id: i64,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub file_size_bytes: i64,
    /// RomM's MD5 of the file — what says it has changed since it was last put somewhere.
    #[serde(default)]
    pub md5_hash: Option<String>,
}

/// A RomM collection. Home appends one shelf per manual collection, in server order.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Collection {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub rom_count: i64,
    #[serde(default)]
    pub rom_ids: Vec<i64>,
    #[serde(default)]
    pub is_favorite: bool,
    #[serde(default)]
    pub is_virtual: bool,
    #[serde(default)]
    pub is_smart: bool,
}

impl Collection {
    pub fn display_name(&self) -> String {
        self.name.clone().unwrap_or_else(|| format!("Collection #{}", self.id))
    }
}

/// One of the collections RomM builds itself from its metadata (`GET /api/collections/virtual`): a
/// genre, a franchise, a series, a company, a game mode. Its id is a string, its own namespace.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct VirtualCollection {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    /// `genre`, `franchise`, `collection` (IGDB's series), `company`, `mode`, …
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub rom_ids: Vec<i64>,
}

/// One save in RomM — a row of `GET /api/saves`, and what an upload answers with.
///
/// `file_name` is what RomM stored, which for an upload into a history slot is the uploaded name
/// with RomM's own timestamp tag added — see [`crate::sync`] for why that tag is stripped before a
/// save is compared with anything on disk.
#[derive(Debug, Clone, Deserialize)]
pub struct SaveAsset {
    pub id: i64,
    #[serde(default)]
    pub rom_id: Option<i64>,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub emulator: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    /// Where the bytes are, host-relative. Present on every RomM that has saves at all, unlike the
    /// newer `/api/saves/{id}/content`.
    #[serde(default)]
    pub download_path: Option<String>,
    /// A state's thumbnail, when one was uploaded with it.
    #[serde(default)]
    pub screenshot: Option<Screenshot>,
    /// The libretro core that wrote a state, which RomM 5.4 records for the states its own game
    /// streams capture and for no others.
    #[serde(default)]
    pub core: Option<String>,
    #[serde(default)]
    pub file_size_bytes: Option<i64>,
    /// The save channel RomM filed this save under, where it has one. RomM's 5.5 migration tagged
    /// every legacy save with a channel but put none of them in a snapshot, so a tagged save with
    /// no snapshot is the progress a channel starts from — see [`crate::sync::channels`].
    #[serde(default)]
    pub channel_id: Option<String>,
    /// A save's slot on RomM — `autosave` for the history this app and the Kotlin app write, unless
    /// another client went on in a slot of its own. States carry none; their slot is in their name.
    #[serde(default)]
    pub slot: Option<String>,
    /// What RomM hashed the upload to — see [`crate::sync::hash`]. RomM 5 and up.
    #[serde(default)]
    pub content_hash: Option<String>,
    /// Which devices hold this save, and whether what they hold is still its current version.
    /// Listed when the request names a device (`?device_id=`), the asking device first.
    #[serde(default)]
    pub device_syncs: Vec<DeviceSync>,
}

/// One device's record of one save, as RomM keeps it.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceSync {
    pub device_id: String,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub last_synced_at: Option<String>,
    /// The player told RomM to stop syncing this save on that device.
    #[serde(default)]
    pub is_untracked: bool,
    /// That device holds the save's current version.
    #[serde(default)]
    pub is_current: bool,
}

/// One save as a device holds it, as it is put to RomM's sync negotiation (`ClientSaveState`).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ClientSave {
    pub rom_id: i64,
    pub file_name: String,
    /// What pairs it with RomM's copy: the same slot on every device that syncs the game.
    pub slot: Option<String>,
    pub emulator: Option<String>,
    pub content_hash: Option<String>,
    pub updated_at: String,
    pub file_size_bytes: u64,
}

/// What RomM's negotiation answers: a session, and one operation per save either side has.
#[derive(Debug, Clone, Deserialize)]
pub struct Negotiation {
    pub session_id: i64,
    #[serde(default)]
    pub operations: Vec<SyncOperation>,
}

/// One thing RomM's negotiation says to do about one save (`SyncOperationSchema`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct SyncOperation {
    /// `upload`, `download`, `conflict` or `no_op` — and `delete` on servers newer than 5.3.
    pub action: String,
    pub rom_id: i64,
    /// RomM's current save in the slot, when it has one.
    #[serde(default)]
    pub save_id: Option<i64>,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub slot: Option<String>,
    #[serde(default)]
    pub emulator: Option<String>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub server_updated_at: Option<String>,
    #[serde(default)]
    pub server_content_hash: Option<String>,
}

/// One play session, as RomM ingests it — on its own (`/api/play-sessions`) or with the sync
/// session that follows it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlaySession {
    pub rom_id: Option<i64>,
    pub save_slot: Option<String>,
    pub start_time: String,
    pub end_time: String,
    pub duration_ms: u64,
}

/// The thumbnail RomM keeps beside a save state.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Screenshot {
    #[serde(default)]
    pub download_path: Option<String>,
}

/// One page of `GET /api/roms`.
#[derive(Debug, Clone, Default)]
pub struct RomPage {
    pub items: Vec<Rom>,
    pub total: usize,
}

/// One install RomM's web app asked of this device (`/api/devices/{id}/installs`).
#[derive(Debug, Clone, Deserialize)]
pub struct InstallRequest {
    pub id: String,
    pub rom_id: i64,
}

// ---- Save channels and snapshots (RomM 5.5) -----------------------------------------------------
//
// RomM 5.5 replaced save slots with channels and snapshots. A *channel* is one playthrough of one
// rom **file**; a *snapshot* is that channel at one moment — an optional save plus a bank of states
// by core and slot — and is never changed once written. See
// <https://github.com/rommapp/romm/issues/5175> for the design.
//
// The receive side keeps RomM's enum-valued fields as plain strings with an accessor, the way
// [`RomFile::category`] does: a value added by a later server then reads as unknown rather than
// failing the whole decode. Only what Deckhand *sends* is a Rust enum, since those values are ours.

/// How a save unit travels, as sigil packs it — RomM's `SaveShape`. Sent with a save a push names
/// by hash; `shape` and `format` are both required there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SaveShape {
    #[serde(rename = "SINGLE")]
    Single,
    #[serde(rename = "MULTI")]
    Multi,
    #[serde(rename = "FOLDER")]
    Folder,
}

impl SaveShape {
    /// What RomM sends it as, which is also what a manifest names it by.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "SINGLE",
            Self::Multi => "MULTI",
            Self::Folder => "FOLDER",
        }
    }

    /// The shape RomM named, or None for one a later server added — see [`SnapshotSave::shape`].
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "SINGLE" => Some(Self::Single),
            "MULTI" => Some(Self::Multi),
            "FOLDER" => Some(Self::Folder),
            _ => None,
        }
    }
}

/// Whether a save is sigil's neutral form or the emulator's own — RomM's `SaveFormat`.
///
/// `Neutral` is refused for a platform with no neutral form (RomM's `NO_NEUTRAL_FORM`: the FDS and
/// arcade), and for a unit whose members are not that platform's neutral names. Those go up
/// `Native`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SaveFormat {
    Neutral,
    Native,
}

impl SaveFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Neutral => "neutral",
            Self::Native => "native",
        }
    }

    /// The format RomM named, or None for one a later server added.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "neutral" => Some(Self::Neutral),
            "native" => Some(Self::Native),
            _ => None,
        }
    }
}

/// What a snapshot is to its channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotKind {
    /// On the channel's line of history.
    Channel,
    /// Kept outside the line, as a backup.
    Archival,
    /// A push the channel had moved on from, kept aside — see [`SnapshotConflict`].
    Branch,
    /// A kind this build does not know, from a later server.
    Other,
}

/// Why a push was kept as a branch instead of becoming the channel's current.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictReason {
    /// The push built on the current it expected, which another write replaced.
    Moved,
    /// The push built on a snapshot older than the current it expected, which moved too.
    MovedFromOlder,
    /// A reason this build does not know, from a later server.
    Other,
}

/// The device holding a snapshot, as RomM reports it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HeldBy {
    /// Whose device it is. Another user's arrives with every field null but `is_own`, so a holder
    /// that is not this user's reads as a holder without an id rather than as nobody.
    #[serde(default)]
    pub device: Option<DeviceRef>,
    #[serde(default)]
    pub synced_at: Option<String>,
}

/// The device that authored a snapshot.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DeviceRef {
    /// None for another user's device: RomM never identifies one outside its owner.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    /// The client that registered it — `deckhand` for this one.
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub is_own: bool,
}

/// The save a snapshot carries. `hash` is what a later push names to reuse these bytes without
/// sending them again.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SnapshotSave {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub file_size_bytes: Option<i64>,
    /// The hash of the bytes: what a [`Manifest`] names content by, and the test for whether this
    /// device already holds what the snapshot holds.
    #[serde(default)]
    pub content_hash: Option<String>,
    /// The hash of which save this is rather than of what it holds, by which RomM recognises the
    /// same save packed two ways.
    #[serde(default)]
    pub identity_hash: Option<String>,
    /// RomM's `SaveShape` — `SINGLE`, `MULTI` or `FOLDER`.
    #[serde(default)]
    pub shape: Option<String>,
    /// RomM's `SaveFormat` — `neutral` or `native`.
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub emulator: Option<String>,
    #[serde(default)]
    pub emulator_version: Option<String>,
    #[serde(default)]
    pub core: Option<String>,
    #[serde(default)]
    pub core_version: Option<String>,
    /// Where to fetch the bytes. A snapshot has no download route of its own: its save and states
    /// are fetched as the assets they are.
    #[serde(default)]
    pub download_path: Option<String>,
    #[serde(default)]
    pub screenshot: Option<ScreenshotRef>,
}

/// One state in a snapshot's bank, under its core and slot.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SnapshotState {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub file_size_bytes: Option<i64>,
    #[serde(default)]
    pub content_hash: Option<String>,
    #[serde(default)]
    pub emulator_version: Option<String>,
    #[serde(default)]
    pub core_version: Option<String>,
    /// Where to fetch the bytes — see [`SnapshotSave::download_path`].
    #[serde(default)]
    pub download_path: Option<String>,
    #[serde(default)]
    pub screenshot: Option<ScreenshotRef>,
}

/// A thumbnail RomM found for a snapshot: the save's screenshot, else the `auto` state's.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ScreenshotRef {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub download_path: Option<String>,
}

/// One snapshot — `GET /api/snapshots/{id}`, and what a push answers with.
///
/// `digest` is what a sync compares: two snapshots with the same digest hold the same save and the
/// same bank, whoever wrote them. `held_by` says which devices play from it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Snapshot {
    #[serde(default)]
    pub id: i64,
    /// The hash of everything the snapshot holds — the sync's equality test.
    #[serde(default)]
    pub digest: String,
    /// RomM's `SnapshotKind`; read it through [`Snapshot::kind`].
    #[serde(default, rename = "kind")]
    pub kind_raw: Option<String>,
    #[serde(default)]
    pub parent_snapshot_id: Option<i64>,
    /// None for a snapshot outside any channel — a legacy save RomM bridged, or an archival one.
    #[serde(default)]
    pub channel_id: Option<String>,
    #[serde(default)]
    pub author_user_id: Option<i64>,
    #[serde(default)]
    pub device: Option<DeviceRef>,
    #[serde(default)]
    pub emulator: Option<String>,
    #[serde(default)]
    pub rom_id: Option<i64>,
    #[serde(default)]
    pub rom_sha1: Option<String>,
    #[serde(default)]
    pub save_target: Option<String>,
    #[serde(default)]
    pub is_hardcore: bool,
    /// Whether *this* user pinned it; `pin_count` counts every user's.
    #[serde(default)]
    pub is_pinned: bool,
    #[serde(default)]
    pub pin_count: i64,
    #[serde(default)]
    pub is_public: bool,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub held_by: Vec<HeldBy>,
    #[serde(default)]
    pub save: Option<SnapshotSave>,
    /// The state bank: core → slot → state.
    #[serde(default)]
    pub states: std::collections::BTreeMap<String, std::collections::BTreeMap<String, SnapshotState>>,
    #[serde(default)]
    pub thumbnail: Option<ScreenshotRef>,
}

impl Snapshot {
    /// What this snapshot is to its channel. An unrecognised kind, from a later server, reads as
    /// [`SnapshotKind::Other`] rather than failing the decode.
    pub fn kind(&self) -> SnapshotKind {
        match self.kind_raw.as_deref() {
            Some("channel") => SnapshotKind::Channel,
            Some("archival") => SnapshotKind::Archival,
            Some("branch") => SnapshotKind::Branch,
            _ => SnapshotKind::Other,
        }
    }

    /// Whether `device_id` is recorded as holding this snapshot — the sync's "what is on this
    /// device" test.
    pub fn held_by_device(&self, device_id: &str) -> bool {
        self.held_by.iter().any(|h| h.device.as_ref().and_then(|d| d.id.as_deref()) == Some(device_id))
    }

    /// Every core and slot the bank names, as a push has to list them again to carry them forward:
    /// a core a manifest names replaces all of that core's slots from the parent, and a slot left
    /// out is dropped from the new snapshot.
    pub fn state_hashes(&self) -> Vec<(String, String, String)> {
        self.states
            .iter()
            .flat_map(|(core, slots)| {
                slots.iter().filter_map(move |(slot, state)| {
                    Some((core.clone(), slot.clone(), state.content_hash.clone()?))
                })
            })
            .collect()
    }
}

/// One channel — a row of `GET /api/channels`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Channel {
    /// RomM's UUID for the channel, kept as the string it arrives as.
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub is_public: bool,
    #[serde(default)]
    pub is_hardcore: bool,
    /// Whether this user owns it. A channel of someone else's is read-only here.
    #[serde(default)]
    pub is_own: bool,
    #[serde(default)]
    pub owner_username: String,
    #[serde(default)]
    pub current_snapshot_id: Option<i64>,
    #[serde(default)]
    pub rom_id: Option<i64>,
    /// The rom file the channel is keyed to, while the library still holds it.
    #[serde(default)]
    pub rom_file_id: Option<i64>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    /// None while the channel is empty.
    #[serde(default)]
    pub current: Option<Snapshot>,
    #[serde(default)]
    pub snapshot_count: i64,
}

/// What a push was refused with when the channel had moved on (409): the channel's current now,
/// and the push itself, which RomM kept as a branch.
///
/// Keeping yours is a second push expecting `current`; no bytes travel again, since the server
/// already holds the branch's content.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SnapshotConflict {
    #[serde(default)]
    pub current: Option<Snapshot>,
    /// The pushed snapshot, stored as a branch.
    #[serde(default)]
    pub branch: Option<Snapshot>,
    #[serde(default, rename = "reason")]
    pub reason_raw: Option<String>,
}

impl SnapshotConflict {
    pub fn reason(&self) -> ConflictReason {
        match self.reason_raw.as_deref() {
            Some("moved") => ConflictReason::Moved,
            Some("moved_from_older") => ConflictReason::MovedFromOlder,
            _ => ConflictReason::Other,
        }
    }
}

/// The save a manifest names: either `hash`, with the shape and format it is in, or `copy_of` — the
/// id of a save of this user's that the server copies in. Exactly one of the two.
#[derive(Debug, Clone, Serialize)]
pub struct SaveEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<SaveShape>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<SaveFormat>,
}

impl SaveEntry {
    /// A save by its content hash, which a push must also declare the shape and format of.
    pub fn by_hash(hash: impl Into<String>, shape: SaveShape, format: SaveFormat) -> Self {
        Self { hash: Some(hash.into()), copy_of: None, shape: Some(shape), format: Some(format) }
    }

    /// A save of this user's that RomM copies into the snapshot, by its id.
    pub fn copied_from(save_id: i64) -> Self {
        Self { hash: None, copy_of: Some(save_id), shape: None, format: None }
    }
}

/// The manifest of a push — `POST /api/snapshots`'s `manifest` part.
///
/// Two fields carry meaning by their absence, so both are skipped when unset rather than sent null:
///
/// * Leaving `save` out carries the parent's save forward; sending it as null clears it. That is why
///   it is a double option — `None` means "say nothing", `Some(None)` means "no save".
/// * Leaving `expected_current_id` out has the server use the newest current this device has seen,
///   through a feed, a push or a download, which is what Deckhand wants on a first sync.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Manifest {
    /// The channel key: exactly one of these two. `rom_id` is for a physical game, which has no
    /// files; every other game is named by one of its files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rom_file_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rom_id: Option<i64>,
    /// The channel to push into. Left out, RomM takes the key's channel, creating `default` where
    /// there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Another double option, for the same reason as `save`: RomM reads a *null*
    /// `expected_current_id` as "this push expects the channel to be empty", and the field being
    /// *absent* as "use the newest current this device has seen". `None` says nothing, `Some(None)`
    /// says the channel should be empty, `Some(Some(id))` names the snapshot expected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_current_id: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_snapshot_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub save: Option<Option<SaveEntry>>,
    /// The state bank as core → slot → content hash.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub states: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_hardcore: bool,
    /// Deckhand never sets this: replacing a hardcore save is the user's call, not a sync's.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub approve_hardcore_downgrade: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emulator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emulator_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core_version: Option<String>,
}

impl Manifest {
    /// A manifest keyed to the rom file a launch hands the emulator.
    pub fn for_rom_file(rom_file_id: i64) -> Self {
        Self { rom_file_id: Some(rom_file_id), ..Default::default() }
    }

    /// A manifest keyed to a physical game, which has no files.
    pub fn for_physical_game(rom_id: i64) -> Self {
        Self { rom_id: Some(rom_id), ..Default::default() }
    }

    /// Carry no save: the snapshot has none, whatever the parent held.
    pub fn without_save(mut self) -> Self {
        self.save = Some(None);
        self
    }

    pub fn with_save(mut self, save: SaveEntry) -> Self {
        self.save = Some(Some(save));
        self
    }

    /// Every content hash the manifest names — what a 400 answers about, and what the second leg of
    /// a push has to carry.
    pub fn content_hashes(&self) -> Vec<String> {
        let save = self.save.as_ref().and_then(|s| s.as_ref()).and_then(|s| s.hash.clone());
        save.into_iter().chain(self.states.values().flat_map(|slots| slots.values().cloned())).collect()
    }
}

/// Which game a channel belongs to. RomM takes exactly one of the two: a physical game has no files
/// and is named by its rom id, and every other game by one of its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKey {
    RomFile(i64),
    PhysicalGame(i64),
}

impl RomDetail {
    /// The one file this game's save channels key to — RomM's `sync_file`.
    ///
    /// Of the files a channel may key to, the descriptor an emulator loads, else the first by
    /// lower-cased name. Every disc of a multi-disc set therefore keys to the same channel: the save
    /// is one playthrough across them, and sigil already builds one unit spanning them, so keying to
    /// whichever disc a launch happened to open would split one playthrough across channels.
    ///
    /// None for a game with no file a channel can key to, which is a physical game or one whose
    /// files RomM's last scan found missing.
    pub fn channel_file(&self) -> Option<&RomFile> {
        let mut eligible: Vec<&RomFile> = self.files.iter().filter(|f| f.keys_a_channel()).collect();
        // Sorted first, so "first by name" and "the first loader" are both read off one order, as
        // RomM's own does it.
        eligible.sort_by_key(|f| f.file_name.to_lowercase());
        eligible.iter().copied().find(|f| f.is_loader()).or_else(|| eligible.first().copied())
    }

    /// How a channel of this game is keyed: its [`RomDetail::channel_file`], else the game itself
    /// when it is a physical one. None when neither — a game whose files are all missing, which
    /// RomM would refuse a channel for either way.
    pub fn channel_key(&self) -> Option<ChannelKey> {
        match self.channel_file() {
            Some(file) => Some(ChannelKey::RomFile(file.id)),
            None if self.is_physical => Some(ChannelKey::PhysicalGame(self.id)),
            None => None,
        }
    }
}

/// What RomM's save sync can do, from the heartbeat's `SAVE_SYNC`.
///
/// The block itself is the signal: RomM 5.5 reports it and nothing before does, and the design's
/// planned `SNAPSHOTS: true` flag was not what shipped. Both numbers are the server's own limits,
/// worth showing rather than assuming.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub struct SaveSync {
    /// How many snapshots a channel keeps beyond its current and pinned ones.
    #[serde(default)]
    pub snapshot_retention: Option<i64>,
    /// How long a branch lives before RomM prunes it.
    #[serde(default)]
    pub snapshot_branch_lifetime_days: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(category: Option<&str>) -> RomFile {
        RomFile { category: category.map(str::to_string), ..Default::default() }
    }

    #[test]
    fn an_update_and_dlc_come_with_the_game_and_every_other_category_waits_to_be_asked_for() {
        assert_eq!(file(None).part(), Part::Game, "a server too old to say");
        assert_eq!(file(Some("game")).part(), Part::Game);
        assert_eq!(file(Some("update")).part(), Part::AddOn);
        assert_eq!(file(Some("dlc")).part(), Part::AddOn);
        for extra in ["patch", "hack", "mod", "translation", "demo", "prototype", "manual", "soundtrack", "a-category-from-later"] {
            assert_eq!(file(Some(extra)).part(), Part::Extra, "{extra}");
            assert!(!file(Some(extra)).comes_with_game());
        }
        assert_eq!(file(Some("dlc")).category_label(), "DLC");
        assert_eq!(file(Some("walkthrough")).category_label(), "Walkthrough");
    }

    #[test]
    fn a_file_s_hash_is_romm_s_md5_else_its_sha1_and_none_for_a_platform_it_does_not_hash() {
        let hashed = |md5: Option<&str>, sha1: Option<&str>| RomFile {
            md5_hash: md5.map(str::to_string),
            sha1_hash: sha1.map(str::to_string),
            ..Default::default()
        };
        assert_eq!(hashed(Some("ABC"), Some("def")).sum().as_deref(), Some("abc"));
        assert_eq!(hashed(Some(""), Some("def")).sum().as_deref(), Some("def"), "a blank one is none");
        assert_eq!(hashed(Some(""), None).sum(), None);
    }

    fn rom_file(id: i64, name: &str) -> RomFile {
        RomFile { id, file_name: name.into(), category: Some("game".into()), ..Default::default() }
    }

    fn detail(files: Vec<RomFile>) -> RomDetail {
        RomDetail { id: 1, files, ..Default::default() }
    }

    #[test]
    fn a_multi_disc_games_channel_keys_to_its_first_disc_as_romms_sync_file_does() {
        // A four-disc set with no descriptor among its files, the shape a RomM 5.5 migration keys to
        // disc 1: one channel for the whole playthrough, not one per disc.
        let discs = |ids: [i64; 4]| {
            detail(ids.iter().enumerate().map(|(i, id)| rom_file(*id, &format!("A Game (Disc {}).chd", i + 1))).collect())
        };
        let set = discs([11, 12, 13, 14]);
        assert_eq!(set.channel_file().map(|f| f.id), Some(11));
        assert_eq!(set.channel_key(), Some(ChannelKey::RomFile(11)));

        // Whatever order the files arrive in: the key is the game's, not the response's.
        let shuffled = detail(vec![
            rom_file(13, "A Game (Disc 3).chd"),
            rom_file(11, "A Game (Disc 1).chd"),
            rom_file(14, "A Game (Disc 4).chd"),
        ]);
        assert_eq!(shuffled.channel_file().map(|f| f.id), Some(11));
    }

    #[test]
    fn a_disc_sets_descriptor_wins_its_channel_ahead_of_the_tracks_it_points_at() {
        let game = detail(vec![
            rom_file(1, "A Game (Track 01).bin"),
            rom_file(2, "A Game.cue"),
            rom_file(3, "A Game (Track 02).bin"),
        ]);
        assert_eq!(game.channel_file().map(|f| f.id), Some(2), "the cue sheet, not the first track by name");

        for (ext, id) in [("gdi", 11), ("ccd", 12), ("mds", 13), ("toc", 14)] {
            let set = detail(vec![rom_file(10, "aaa (Track 01).bin"), rom_file(id, &format!("zzz.{ext}"))]);
            assert_eq!(set.channel_file().map(|f| f.id), Some(id), "{ext} loads the set");
        }

        // A playlist is deliberately not a loader: RomM's LOADER_EXTENSIONS leaves m3u out, so it
        // must not take the channel from disc 1.
        let playlist = detail(vec![rom_file(20, "Game (Disc 1).chd"), rom_file(21, "Game.m3u")]);
        assert_eq!(playlist.channel_file().map(|f| f.id), Some(20), "an m3u does not win the channel");
    }

    #[test]
    fn only_the_games_own_files_still_on_disk_can_key_a_channel() {
        let gone = RomFile { missing_from_fs: true, ..rom_file(1, "Game (Disc 1).chd") };
        let here = rom_file(2, "Game (Disc 2).chd");
        assert_eq!(detail(vec![gone, here]).channel_file().map(|f| f.id), Some(2), "a file RomM lost keys nothing");

        let update = RomFile { category: Some("update".into()), ..rom_file(3, "aaa patch.nsp") };
        let dlc = RomFile { category: Some("dlc".into()), ..rom_file(4, "aab extra.nsp") };
        let base = rom_file(5, "zzz base.nsp");
        assert_eq!(
            detail(vec![update, dlc, base]).channel_file().map(|f| f.id),
            Some(5),
            "an update or DLC sorts first by name but is not the game"
        );

        let uncategorised = RomFile { category: None, ..rom_file(6, "Game.sfc") };
        assert_eq!(detail(vec![uncategorised]).channel_file().map(|f| f.id), Some(6), "a server too old to say");
    }

    #[test]
    fn a_physical_game_keys_by_its_rom_and_a_game_with_nothing_on_disk_keys_by_nothing() {
        let physical = RomDetail { id: 55, files: Vec::new(), is_physical: true, ..Default::default() };
        assert!(physical.channel_file().is_none(), "there are no files to key to");
        assert_eq!(physical.channel_key(), Some(ChannelKey::PhysicalGame(55)));

        let lost = RomDetail {
            id: 56,
            files: vec![RomFile { missing_from_fs: true, ..rom_file(1, "Game.chd") }],
            ..Default::default()
        };
        assert_eq!(lost.channel_key(), None, "not physical and nothing on disk: RomM would refuse either key");
    }

    #[test]
    fn the_first_file_by_name_is_chosen_without_regard_to_case() {
        let mixed = detail(vec![rom_file(1, "beta.chd"), rom_file(2, "Alpha.chd")]);
        assert_eq!(mixed.channel_file().map(|f| f.id), Some(2), "Alpha before beta, as lower-cased names sort");
    }

    #[test]
    fn a_manifest_says_nothing_about_a_save_it_carries_forward_and_null_for_one_it_clears() {
        let base = Manifest::for_rom_file(7);
        let carried = serde_json::to_value(&base).unwrap();
        assert_eq!(carried["rom_file_id"], 7);
        assert!(carried.get("save").is_none(), "left out, the parent's save carries forward");
        assert!(carried.get("rom_id").is_none(), "a key names exactly one of the two");
        assert!(carried.get("states").is_none(), "an empty bank is not sent");
        assert!(carried.get("is_hardcore").is_none(), "nor a false flag");

        let cleared = serde_json::to_value(base.clone().without_save()).unwrap();
        assert_eq!(cleared["save"], serde_json::Value::Null, "null clears it");

        let set = serde_json::to_value(
            base.with_save(SaveEntry::by_hash("abc", SaveShape::Multi, SaveFormat::Neutral)),
        )
        .unwrap();
        assert_eq!(set["save"]["hash"], "abc");
        assert_eq!(set["save"]["shape"], "MULTI", "RomM spells the shape in capitals");
        assert_eq!(set["save"]["format"], "neutral", "and the format in lowercase");
        assert!(set["save"].get("copy_of").is_none(), "a save names one source, not both");
    }

    #[test]
    fn a_physical_games_manifest_is_keyed_by_its_rom_and_a_copied_save_names_no_shape() {
        let physical = serde_json::to_value(Manifest::for_physical_game(3)).unwrap();
        assert_eq!(physical["rom_id"], 3);
        assert!(physical.get("rom_file_id").is_none());

        let copied = serde_json::to_value(SaveEntry::copied_from(42)).unwrap();
        assert_eq!(copied["copy_of"], 42);
        assert!(copied.get("hash").is_none());
        assert!(copied.get("shape").is_none(), "only a save by hash declares its shape");
    }

    #[test]
    fn a_manifests_content_hashes_are_its_save_and_every_slot_in_its_bank() {
        let mut manifest = Manifest::for_rom_file(1)
            .with_save(SaveEntry::by_hash("save-hash", SaveShape::Single, SaveFormat::Native));
        manifest.states.entry("snes9x".into()).or_default().insert("auto".into(), "auto-hash".into());
        manifest.states.entry("snes9x".into()).or_default().insert("3".into(), "slot3-hash".into());
        manifest.states.entry("bsnes".into()).or_default().insert("1".into(), "bsnes-hash".into());

        let mut hashes = manifest.content_hashes();
        hashes.sort();
        assert_eq!(hashes, ["auto-hash", "bsnes-hash", "save-hash", "slot3-hash"]);

        let sent = serde_json::to_value(&manifest).unwrap();
        assert_eq!(sent["states"]["snes9x"]["auto"], "auto-hash", "the bank is core then slot");
        assert_eq!(manifest.clone().without_save().content_hashes().len(), 3, "no save, no save hash");
    }

    #[test]
    fn a_snapshot_reads_its_kind_its_holders_and_its_bank_and_survives_a_kind_from_later() {
        let snapshot: Snapshot = serde_json::from_str(
            r#"{
                "id": 12,
                "digest": "d1",
                "kind": "channel",
                "channel_id": "a-uuid",
                "is_pinned": true,
                "pin_count": 2,
                "held_by": [
                    {"device": {"id": "deck", "name": "A Deck", "client": "deckhand", "is_own": true}, "synced_at": "2026-12-01T10:00:00+00:00"},
                    {"device": {"id": null, "name": null, "client": null, "is_own": false}, "synced_at": "2026-12-02T10:00:00+00:00"}
                ],
                "save": {"id": 5, "file_name": "s.srm", "file_size_bytes": 8, "content_hash": "h", "identity_hash": "i", "shape": "MULTI", "format": "neutral", "download_path": "/api/saves/5/content/s.srm"},
                "states": {"snes9x": {"auto": {"id": 9, "file_name": "s.state", "file_size_bytes": 4, "content_hash": "sh", "download_path": "/api/states/9/content/s.state"}}}
            }"#,
        )
        .unwrap();
        assert_eq!(snapshot.id, 12);
        assert_eq!(snapshot.digest, "d1");
        assert_eq!(snapshot.kind(), SnapshotKind::Channel);
        assert!(snapshot.held_by_device("deck"));
        assert!(!snapshot.held_by_device("someone-else"), "another user's holder names no device, so it holds nothing here");
        assert_eq!(snapshot.state_hashes(), [("snes9x".to_string(), "auto".to_string(), "sh".to_string())]);
        let save = snapshot.save.as_ref().expect("a save");
        assert_eq!(save.content_hash.as_deref(), Some("h"));
        assert_eq!(save.download_path.as_deref(), Some("/api/saves/5/content/s.srm"), "the bytes come from the asset route");

        let later: Snapshot = serde_json::from_str(r#"{"id": 1, "kind": "a-kind-from-later"}"#).unwrap();
        assert_eq!(later.kind(), SnapshotKind::Other, "an unknown kind loses the kind, not the snapshot");
        assert!(later.held_by.is_empty());
    }

    #[test]
    fn a_conflict_names_why_the_push_branched_and_an_unknown_reason_still_decodes() {
        let conflict: SnapshotConflict = serde_json::from_str(
            r#"{"current": {"id": 9, "digest": "d9"}, "branch": {"id": 10, "digest": "d10"}, "reason": "moved"}"#,
        )
        .unwrap();
        assert_eq!(conflict.reason(), ConflictReason::Moved);
        assert_eq!(conflict.current.as_ref().map(|s| s.id), Some(9));
        assert_eq!(conflict.branch.as_ref().map(|s| s.id), Some(10));

        let older: SnapshotConflict = serde_json::from_str(r#"{"reason": "moved_from_older"}"#).unwrap();
        assert_eq!(older.reason(), ConflictReason::MovedFromOlder);
        let unknown: SnapshotConflict = serde_json::from_str(r#"{"reason": "something-new"}"#).unwrap();
        assert_eq!(unknown.reason(), ConflictReason::Other);
    }

    #[test]
    fn the_heartbeats_save_sync_block_decodes_from_romms_shouting_keys() {
        let sync: SaveSync =
            serde_json::from_str(r#"{"SNAPSHOT_RETENTION": 10, "SNAPSHOT_BRANCH_LIFETIME_DAYS": 30}"#).unwrap();
        assert_eq!(sync.snapshot_retention, Some(10));
        assert_eq!(sync.snapshot_branch_lifetime_days, Some(30));

        let empty: SaveSync = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.snapshot_retention, None, "a block without the numbers is still a yes");
    }

    #[test]
    fn a_channel_carries_its_current_snapshot_and_an_empty_one_carries_none() {
        let channel: Channel = serde_json::from_str(
            r#"{
                "id": "c-uuid",
                "label": "default",
                "is_own": true,
                "owner_username": "mats",
                "current_snapshot_id": 4,
                "rom_file_id": 88,
                "snapshot_count": 3,
                "current": {"id": 4, "digest": "d4", "kind": "channel"}
            }"#,
        )
        .unwrap();
        assert_eq!(channel.id, "c-uuid");
        assert_eq!(channel.label, "default");
        assert_eq!(channel.rom_file_id, Some(88));
        assert_eq!(channel.current.as_ref().map(|s| s.id), Some(4));
        assert_eq!(channel.snapshot_count, 3);

        let empty: Channel = serde_json::from_str(r#"{"id": "e", "label": "new", "snapshot_count": 0}"#).unwrap();
        assert!(empty.current.is_none(), "null while the channel is empty");
        assert_eq!(empty.current_snapshot_id, None);
    }
}
