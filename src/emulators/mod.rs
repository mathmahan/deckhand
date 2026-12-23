//! What a downloaded game is played with: the file an emulator is handed, the ES-DE system it is,
//! and the emulator that runs it — worked out together as a [`Plan`].
//!
//! Playing it is [`crate::launch`]'s, and its saves are [`crate::sync`]'s. Both start from what is
//! worked out here, and nothing here starts or syncs anything.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::Settings;
use crate::downloads::Installed;
use crate::downloads::layout::{PLAYABLE, extension};
use crate::library::Stamp;

mod command;
mod es_de;
pub mod retrodeck;

pub use command::{Access, core_id, core_path, join_command, preset, split_command, with_access};
pub use es_de::{RETRODECK, RetroDeck, retrodeck_roms};

use command::program_name;
use es_de::for_retrodeck;

/// Why a game cannot start on a device with neither RetroDECK nor an emulator of the player's own —
/// which the window answers by offering to install RetroDECK.
pub const NO_EMULATOR: &str = "no emulator is set up for it — install RetroDECK, or choose an emulator in Settings ▸ Playing";

/// The Switch emulator Deckhand installs where there is none, from Flathub.
pub const EDEN: &str = "dev.eden_emu.eden";

/// Ryubing's Flatpak, the other Switch emulator ES-DE knows.
const RYUBING: &str = "io.github.ryubing.Ryujinx";

/// Why a Switch game cannot start: there is no Switch emulator here, and RetroDECK has none — which
/// the window answers by offering to install Eden.
pub const NO_SWITCH_EMULATOR: &str = "there is no Switch emulator here — install Eden, or choose an emulator in Settings ▸ Playing";

/// The ES-DE system a RomM platform slug is, which is the name RetroDECK knows it by.
///
/// The two mostly agree; these are the ones that do not, from the Kotlin app's `romFolderFor`. It
/// matters for more than a folder name here — `-s ngc` is a system RetroDECK has no emulator for.
/// An unknown slug passes through unchanged, so a platform added to RomM still launches if ES-DE
/// happens to call it the same thing.
pub fn es_system(slug: &str) -> String {
    let slug = slug.trim().to_lowercase();
    match slug.as_str() {
        "famicom" | "fc" | "family-computer" => "nes",
        "sfc" | "super-famicom" | "superfamicom" | "super-nintendo-entertainment-system" | "super_nintendo" => "snes",
        "game-boy" | "gameboy" => "gb",
        "game-boy-color" | "gameboycolor" => "gbc",
        "game-boy-advance" | "gameboyadvance" => "gba",
        "nintendo-64" | "nintendo64" => "n64",
        "ngc" | "gamecube" | "nintendo-gamecube" => "gc",
        "wii-u" | "nintendo-wii-u" => "wiiu",
        "3ds" | "nintendo-3ds" | "new-nintendo-3ds" => "n3ds",
        "megadrive" | "md" | "sega-genesis" | "sega-mega-drive" | "genesis-slash-megadrive"
        | "sega-mega-drive-genesis" | "mega-drive" => "genesis",
        "sms" | "master-system" | "sega-master-system" => "mastersystem",
        "game-gear" | "sega-game-gear" => "gamegear",
        "dc" | "sega-dreamcast" => "dreamcast",
        "ps" | "ps1" | "playstation" => "psx",
        "playstation-2" | "playstation2" | "sony-playstation-2" => "ps2",
        "vita" | "playstation-vita" | "ps-vita" => "psvita",
        "jaguar" | "atari-jaguar" => "atarijaguar",
        _ => return slug,
    }
    .to_string()
}

/// The file an emulator should be handed for a downloaded game.
///
/// The `.m3u` when the download wrote one — a multi-disc set is played through its playlist, which
/// is what lets the emulator swap discs, and RetroArch names the save after it. Otherwise the one
/// file, or the one entry point (`.cue`, `.chd`…) among several — never a `.bin` track — or the one
/// file among notes, pictures and patches that can be the game (a cartridge rom). A folder of
/// files with no entry point (a PS3 game's tree) is the folder, which RPCS3 boots as it is;
/// RetroDECK is handed what is in it ([`for_retrodeck`]).
///
/// Never a file beside the game — its update, its DLC, an extra, each in a folder of its own below
/// the game's ([`crate::downloads::layout::beside_the_game`]): an update is not the game, and an
/// emulator handed one starts nothing, or the wrong thing.
pub fn target(installed: &Installed) -> PathBuf {
    let game: Vec<String> = installed.files.iter().filter(|f| !crate::downloads::layout::beside_the_game(f)).cloned().collect();
    // A folder of nothing but extras was fetched whole (see `downloads::fetch`): its files are the game.
    let files = if game.is_empty() { &installed.files } else { &game };
    let pick = files
        .iter()
        .find(|f| extension(f) == "m3u")
        .or_else(|| (files.len() == 1).then(|| &files[0]))
        .or_else(|| files.iter().find(|f| PLAYABLE.contains(&extension(f).as_str())))
        .or_else(|| {
            // A cartridge rom among notes, pictures or a patch: the one file that can be the game, at
            // the top or in the rom's own folder. Never that folder — RetroDECK would look in it for
            // a file named like the folder, and find none.
            let mut games = files.iter().filter(|f| f.matches('/').count() <= 1 && !crate::downloads::detect::not_a_game(f));
            games.next().filter(|_| games.next().is_none())
        });
    if let Some(file) = pick {
        return installed.dir.join(file);
    }
    // Every file under one folder of the rom's own: that folder is the game.
    let first = files.first().and_then(|f| f.split_once('/')).map(|(dir, _)| dir);
    match first {
        Some(dir) if files.iter().all(|f| f.starts_with(&format!("{dir}/"))) => installed.dir.join(dir),
        _ => installed.dir.join(files.first().map(String::as_str).unwrap_or_default()),
    }
}

/// What will run a game, as far as its saves are concerned.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Emulator {
    /// RetroArch, running this libretro core (`snes9x`, `swanstation`).
    Core(String),
    /// RetroArch, with no way to tell which core. Fine for a RetroArch that does not file saves by
    /// core; one that does gets its existing saves synced and no new one pulled.
    RetroArch,
    /// Something else, by the name ES-DE gives it. Its saves are not RetroArch's, so not synced.
    Other(String),
}

impl Emulator {
    /// Whether this build's save sync covers it, and with which core.
    pub fn syncs(&self) -> Option<Option<&str>> {
        match self {
            Emulator::Core(core) => Some(Some(core)),
            Emulator::RetroArch => Some(None),
            Emulator::Other(_) => None,
        }
    }
}

/// What starts games.
#[derive(Debug, Clone)]
pub enum Launcher {
    RetroDeck(RetroDeck),
    /// The player's own command (`launch_command`): argv words, with `{rom}` and `{system}` filled in.
    Custom(Vec<String>),
}

impl Launcher {
    /// What starts a game of ES-DE `system`: the player's command for that system, else their command
    /// for every game, else RetroDECK if it is installed.
    pub fn find(settings: &Settings, system: &str) -> Result<Self, String> {
        let own = settings.system_commands.get(system).into_iter().chain(&settings.launch_command);
        if let Some(command) = own.into_iter().find(|c| !c.is_empty()) {
            return Ok(Launcher::Custom(command.clone()));
        }
        if system == "switch" {
            return switch_emulator().map(Launcher::Custom).ok_or_else(|| NO_SWITCH_EMULATOR.to_string());
        }
        RetroDeck::detect().map(Launcher::RetroDeck).ok_or_else(|| NO_EMULATOR.to_string())
    }

    /// The argv that plays `rom` as `system`. RetroDECK chooses the command itself, unless it would
    /// choose one that cannot run the game ([`RetroDeck::instead`]): then it is handed the one that can.
    pub fn command(&self, system: &str, game: &Path) -> Vec<String> {
        let rom = game.to_string_lossy();
        match self {
            Launcher::RetroDeck(rd) => {
                let mut command = ["flatpak", "run", RETRODECK].map(String::from).to_vec();
                if let Some(text) = rd.instead(system, game) {
                    command.extend(["-e".into(), text]);
                }
                command.extend(["-s".into(), system.into(), for_retrodeck(game).to_string_lossy().into_owned()]);
                command
            }
            Launcher::Custom(words) => {
                let mut command: Vec<String> =
                    words.iter().map(|w| w.replace("{rom}", &rom).replace("{system}", system)).collect();
                // A command that never says where the game goes gets it last, which is where every
                // emulator's command line takes it.
                if !words.iter().any(|w| w.contains("{rom}")) {
                    command.push(rom.into_owned());
                }
                command
            }
        }
    }

    /// The argv that plays `rom` as `system` in RetroArch with `extra` on its command line: a state
    /// slot to boot into, a config to lay over its own. None when what runs it is not RetroArch,
    /// which has no such switches.
    ///
    /// RetroDECK passes nothing on to the emulator, but takes the command itself with `-e`, filling
    /// in its placeholders as it does for its own choice and running it through the shell: so the
    /// command it would choose, read from the same tables, goes with `extra` quoted on the end.
    pub fn retroarch_command(&self, system: &str, rom: &Path, extra: &[String]) -> Option<Vec<String>> {
        match self {
            Launcher::RetroDeck(rd) => {
                let text = rd.command_text(system, rom).filter(|t| t.contains("%EMULATOR_RETROARCH%"))?;
                let rom = rom.to_string_lossy().into_owned();
                let text = format!("{text} {}", join_command(extra));
                Some(["flatpak", "run", RETRODECK, "-e", &text, "-s", system, &rom].map(String::from).to_vec())
            }
            Launcher::Custom(_) => {
                // RetroArch, by a core or not — nothing else boots into a slot.
                self.emulator(system, rom).syncs()?;
                let mut command = self.command(system, rom);
                command.extend(extra.iter().cloned());
                Some(command)
            }
        }
    }

    /// Which emulator `command` will run `rom` with.
    pub fn emulator(&self, system: &str, rom: &Path) -> Emulator {
        match self {
            Launcher::RetroDeck(rd) => rd.emulator(system, rom),
            Launcher::Custom(_) => {
                // Read filled in, so a core named by `{system}` is the system's own.
                let words = self.command(system, rom);
                if let Some(core) = core_path(&words).as_deref().and_then(core_id) {
                    return Emulator::Core(core);
                }
                let program = program_name(&words);
                if program.to_lowercase().contains("retroarch") {
                    Emulator::RetroArch
                } else {
                    Emulator::Other(program)
                }
            }
        }
    }
}

/// The Switch emulator on this device, as the command a game starts in it with: Eden's Flatpak, an
/// Eden AppImage in `~/Applications`, or Ryubing's Flatpak, in that order. RetroDECK ships none, and
/// from inside its own Flatpak it can start neither another Flatpak nor an AppImage, though ES-DE's
/// table names both — so a Switch game starts in one of these directly, or not at all.
pub fn switch_emulator() -> Option<Vec<String>> {
    // Never the real ones from a test: the run's own folders, where a test can put one.
    #[cfg(test)]
    let (home, system) = (crate::config::test_root().join("home"), crate::config::test_root().join("flatpak"));
    #[cfg(not(test))]
    let (home, system) = (dirs::home_dir()?, PathBuf::from("/var/lib/flatpak"));
    switch_emulator_in(&home, &system)
}

/// [`switch_emulator`], with the home folder and the system's Flatpak installation at `home` and
/// `system`.
fn switch_emulator_in(home: &Path, system: &Path) -> Option<Vec<String>> {
    let exports = [home.join(".local/share/flatpak/exports/bin"), system.join("exports/bin")];
    let flatpak = |app: &str| exports.iter().map(|dir| dir.join(app)).find(|launcher| launcher.is_file());
    let appimage = || {
        let mut found: Vec<PathBuf> = fs::read_dir(home.join("Applications"))
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                name.starts_with("eden") && name.ends_with(".appimage")
            })
            .collect();
        // Of several, the last by name, which is the newest version as they are usually named.
        found.sort();
        found.pop()
    };
    flatpak(EDEN).or_else(appimage).or_else(|| flatpak(RYUBING)).map(|program| preset(&program))
}

/// One downloaded game, worked out for playing: the file, the system, what runs it.
#[derive(Debug, Clone)]
pub struct Plan {
    pub rom_id: i64,
    /// For a version RomM keeps inside a game's folder, that game — see [`Installed::inside`].
    pub inside: Option<i64>,
    pub title: String,
    pub rom: PathBuf,
    pub system: String,
    pub platform_id: Option<i64>,
    /// Why there is no launcher, when there is none. A download's save pull goes ahead without
    /// one, assuming RetroArch, since that is all this build can sync anyway.
    pub launcher: Result<Launcher, String>,
    pub emulator: Emulator,
    /// Which rom the record was downloaded from, and what its files are called — what a sync holds
    /// the id to before it moves the game's saves under it. See [`Installed::is`].
    pub stamp: Option<Stamp>,
    pub names: Vec<String>,
}

impl Plan {
    /// What syncing its saves needs, as a marker keeps it — see [`Game`].
    pub fn game(&self) -> Game {
        Game {
            title: self.title.clone(),
            rom: self.rom.clone(),
            system: self.system.clone(),
            emulator: self.emulator.clone(),
            stamp: self.stamp.clone(),
            inside: self.inside,
        }
    }

    /// The rom RomM knows this by — see [`Installed::rom`].
    pub fn rom(&self) -> i64 {
        self.inside.unwrap_or(self.rom_id)
    }

    /// Reads ES-DE's tables, so off the UI thread.
    pub fn new(settings: &Settings, installed: &Installed) -> Self {
        let rom = target(installed);
        let system = es_system(&installed.system_id);
        let launcher = Launcher::find(settings, &system);
        let emulator = match &launcher {
            Ok(launcher) => launcher.emulator(&system, &rom),
            Err(_) => Emulator::RetroArch,
        };
        Plan {
            rom_id: installed.rom_id,
            inside: installed.inside,
            title: installed.title.clone(),
            rom,
            system,
            platform_id: installed.platform_id,
            launcher,
            emulator,
            stamp: installed.stamp.clone(),
            names: installed.names(),
        }
    }

    /// Whether `now` — what RomM holds under the game's id — is the rom it was downloaded from.
    pub fn is(&self, now: &Stamp) -> bool {
        crate::downloads::holds(self.stamp.as_ref(), &self.names, now)
    }
}

/// What syncing a game's saves needs, as a launch worked it out: kept in its marker, so the sync can
/// be finished by a Deckhand that never saw the launch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Game {
    pub title: String,
    /// The file the emulator was handed.
    pub rom: PathBuf,
    /// ES-DE's system: `psx`, `gc`.
    pub system: String,
    pub emulator: Emulator,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Stamp>,
    /// For a version RomM keeps inside a game's folder, that game: whose time played it is — see
    /// [`crate::downloads::patched`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inside: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(files: &[&str]) -> Installed {
        Installed {
            host: String::new(),
            rom_id: 1,
            title: "Game".into(),
            system_id: "psx".into(),
            platform_id: None,
            dir: PathBuf::from("/g/psx"),
            files: files.iter().map(|f| f.to_string()).collect(),
            bytes: 0,
            ..Default::default()
        }
    }

    #[test]
    fn romm_slugs_become_the_systems_es_de_knows() {
        assert_eq!(es_system("ngc"), "gc");
        assert_eq!(es_system("PS"), "psx");
        assert_eq!(es_system("snes"), "snes");
        assert_eq!(es_system("some-new-thing"), "some-new-thing");
    }

    #[test]
    fn the_target_is_the_playlist_the_file_or_the_entry_point() {
        assert_eq!(target(&installed(&["a.cue", "a.bin", "b.cue", "b.bin", "Game.m3u"])), PathBuf::from("/g/psx/Game.m3u"));
        assert_eq!(target(&installed(&["Blockfall.gb"])), PathBuf::from("/g/psx/Blockfall.gb"));
        assert_eq!(target(&installed(&["G/track01.bin", "G/G.cue"])), PathBuf::from("/g/psx/G/G.cue"));
        assert_eq!(
            target(&installed(&["G/PS3_GAME/USRDIR/EBOOT.BIN", "G/PS3_GAME/PARAM.SFO"])),
            PathBuf::from("/g/psx/G"),
            "a tree with no entry point is its folder"
        );
        assert_eq!(
            target(&installed(&["Harbour/Harbour.sfc", "Harbour/readme.txt", "Harbour/Harbour.ips"])),
            PathBuf::from("/g/psx/Harbour/Harbour.sfc"),
            "a cartridge rom among notes is the rom, not its folder"
        );
        assert_eq!(target(&installed(&["Harbour.sfc", "cover.png"])), PathBuf::from("/g/psx/Harbour.sfc"));
    }

    #[test]
    fn a_system_s_own_command_comes_first_and_a_flatpak_is_known_by_its_app() {
        use crate::sync::standalone::Emulator as Standalone;
        let mut settings =
            Settings { launch_command: Some(split_command("retroarch -L /c/snes9x_libretro.so").unwrap()), ..Settings::default() };
        settings.system_commands.insert("ps2".into(), split_command("flatpak run net.pcsx2.PCSX2 -batch {rom}").unwrap());
        let rom = Path::new("/g/ps2/Game.chd");
        let ps2 = Launcher::find(&settings, "ps2").unwrap();
        assert_eq!(ps2.command("ps2", rom), ["flatpak", "run", "net.pcsx2.PCSX2", "-batch", "/g/ps2/Game.chd"]);
        assert_eq!(ps2.emulator("ps2", rom), Emulator::Other("net.pcsx2.PCSX2".into()));
        assert_eq!(Standalone::for_launch("ps2", "net.pcsx2.PCSX2"), Some(Standalone::Pcsx2), "so its saves sync");
        let snes = Launcher::find(&settings, "snes").unwrap();
        assert_eq!(snes.emulator("snes", rom), Emulator::Core("snes9x".into()), "the rest start the shared way");

        // Picked from Flatpak's exports, the launcher's name is the app's.
        let exported = Launcher::Custom(preset(Path::new("/var/lib/flatpak/exports/bin/net.pcsx2.PCSX2")));
        assert_eq!(exported.emulator("ps2", rom), Emulator::Other("net.pcsx2.PCSX2".into()));
        // A core named by `{system}` is read filled in.
        let by_system = Launcher::Custom(split_command("retroarch -L /cores/{system}_libretro.so {rom}").unwrap());
        assert_eq!(by_system.emulator("mgba", rom), Emulator::Core("mgba".into()));
    }

    #[test]
    fn the_readme_s_example_commands_read_as_it_says() {
        let launcher = |line: &str| Launcher::Custom(split_command(line).unwrap());
        let rom = Path::new("/g/snes/Game.sfc");
        let native = launcher("retroarch -L /usr/lib/libretro/snes9x_libretro.so {rom}");
        assert_eq!(native.emulator("snes", rom), Emulator::Core("snes9x".into()));
        let flatpak = launcher(
            "flatpak run org.libretro.RetroArch -L /home/deck/.var/app/org.libretro.RetroArch/config/retroarch/cores/mgba_libretro.so {rom}",
        );
        assert_eq!(flatpak.emulator("gba", rom), Emulator::Core("mgba".into()));
        let windows = split_command(r"'C:\RetroArch-Win64\retroarch.exe' -L 'C:\RetroArch-Win64\cores\snes9x_libretro.dll' {rom}").unwrap();
        assert_eq!(windows, [r"C:\RetroArch-Win64\retroarch.exe", "-L", r"C:\RetroArch-Win64\cores\snes9x_libretro.dll", "{rom}"]);

        // An emulator per system, as picking its file fills it in — and whose saves sync.
        use crate::sync::standalone::Emulator as Standalone;
        for (system, file, line, standalone) in [
            (
                "ps2",
                "/home/deck/Applications/pcsx2-v2.2.0-linux-appimage-x64-Qt.AppImage",
                "/home/deck/Applications/pcsx2-v2.2.0-linux-appimage-x64-Qt.AppImage -batch {rom}",
                Standalone::Pcsx2,
            ),
            (
                "gc",
                "/var/lib/flatpak/exports/bin/org.DolphinEmu.dolphin-emu",
                "/var/lib/flatpak/exports/bin/org.DolphinEmu.dolphin-emu -b -e {rom}",
                Standalone::Dolphin,
            ),
            (
                "switch",
                "/home/deck/Applications/Eden-Linux-v0.2.0-amd64.AppImage",
                "/home/deck/Applications/Eden-Linux-v0.2.0-amd64.AppImage -f -g {rom}",
                Standalone::Eden,
            ),
            (
                "switch",
                "/var/lib/flatpak/exports/bin/io.github.ryubing.Ryujinx",
                "/var/lib/flatpak/exports/bin/io.github.ryubing.Ryujinx {rom}",
                Standalone::Ryujinx,
            ),
        ] {
            assert_eq!(join_command(&preset(Path::new(file))), line);
            let Emulator::Other(name) = launcher(line).emulator(system, rom) else { panic!("{line}") };
            assert_eq!(Standalone::for_launch(system, &name), Some(standalone), "{line}");
        }
    }

    #[test]
    fn retrodeck_is_told_the_system_and_a_custom_command_is_filled_in() {
        let rom = Path::new("/g/gc/Game.rvz");
        let rd = Launcher::RetroDeck(RetroDeck { es_de: PathBuf::new(), systems: Vec::new() });
        assert_eq!(rd.command("gc", rom), ["flatpak", "run", RETRODECK, "-s", "gc", "/g/gc/Game.rvz"]);

        let custom = Launcher::Custom(vec!["retroarch".into(), "-L".into(), "/c/{system}_libretro.so".into(), "{rom}".into()]);
        assert_eq!(custom.command("gc", rom), ["retroarch", "-L", "/c/gc_libretro.so", "/g/gc/Game.rvz"]);
        let bare = Launcher::Custom(vec!["dolphin-emu".into(), "-b".into()]);
        assert_eq!(bare.command("gc", rom), ["dolphin-emu", "-b", "/g/gc/Game.rvz"], "the game goes last");
        assert_eq!(bare.emulator("gc", rom), Emulator::Other("dolphin-emu".into()));
        let ra = Launcher::Custom(vec!["retroarch".into(), "-L".into(), "/c/mgba_libretro.so".into()]);
        assert_eq!(ra.emulator("gba", rom), Emulator::Core("mgba".into()));
    }

    /// RetroDECK has no Switch emulator and cannot start one: a Switch game starts in the one here,
    /// Eden first, or says there is none.
    #[test]
    fn a_switch_game_starts_in_the_switch_emulator_here_and_never_in_retrodeck() {
        use crate::sync::standalone::Emulator as Standalone;
        let root = std::env::temp_dir().join(format!("deckhand-launch-switch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (home, system) = (root.join("home"), root.join("flatpak"));
        let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let put = |path: PathBuf| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "").unwrap();
            path.display().to_string()
        };
        assert_eq!(switch_emulator_in(&home, &system), None);
        let ryubing = put(system.join("exports/bin").join(RYUBING));
        assert_eq!(switch_emulator_in(&home, &system), Some(words(&[&ryubing, "{rom}"])));
        put(home.join("Applications/Eden-Linux-v0.2.0-amd64.AppImage"));
        let appimage = put(home.join("Applications/Eden-Linux-v0.2.1-amd64.AppImage"));
        assert_eq!(switch_emulator_in(&home, &system), Some(words(&[&appimage, "-f", "-g", "{rom}"])), "Eden before Ryubing, the newest");
        let eden = put(system.join("exports/bin").join(EDEN));
        assert_eq!(switch_emulator_in(&home, &system), Some(words(&[&eden, "-f", "-g", "{rom}"])), "its Flatpak before an AppImage");
        let own = put(home.join(".local/share/flatpak/exports/bin").join(EDEN));
        assert_eq!(switch_emulator_in(&home, &system).unwrap()[0], own, "this user's installation first");

        // Found, it is Eden whose saves sync.
        let Emulator::Other(name) = Launcher::Custom(preset(Path::new(&eden))).emulator("switch", Path::new("/g/switch/Game.nsp")) else {
            panic!("a program")
        };
        assert_eq!(Standalone::for_launch("switch", &name), Some(Standalone::Eden));

        // None here: never RetroDECK, but the reason the window offers Eden for. A command of the
        // player's own comes first.
        let mut settings = Settings::default();
        assert_eq!(Launcher::find(&settings, "switch").unwrap_err(), NO_SWITCH_EMULATOR);
        settings.system_commands.insert("switch".into(), words(&["eden", "{rom}"]));
        assert!(matches!(Launcher::find(&settings, "switch"), Ok(Launcher::Custom(command)) if command[0] == "eden"));
        let _ = fs::remove_dir_all(&root);
    }
}
