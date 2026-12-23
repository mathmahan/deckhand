//! RetroDECK, and the ES-DE files that say which emulator it will run a game with.
//!
//! A launch names only RetroDECK, so which emulator — and which core — will actually run is read
//! back out of ES-DE's own files the same way RetroDECK reads them ([`RetroDeck::emulator`]). Save
//! sync needs that answer: RetroArch may file saves by core, and a standalone emulator keeps saves
//! of its own.

use std::fs;
use std::path::{Path, PathBuf};

use super::Emulator;
use crate::downloads::layout::extension;

/// RetroDECK's Flatpak id.
pub const RETRODECK: &str = "net.retrodeck.retrodeck";

/// A folder RetroDECK's own config, `retrodeck.json`, names under `paths` — where its storage is.
fn retrodeck_path(key: &str) -> Option<PathBuf> {
    let config = dirs::home_dir()?.join(".var/app").join(RETRODECK).join("config/retrodeck/retrodeck.json");
    let json: serde_json::Value = serde_json::from_str(&fs::read_to_string(config).ok()?).ok()?;
    json.pointer(&format!("/paths/{key}")).and_then(|v| v.as_str()).filter(|p| !p.is_empty()).map(PathBuf::from)
}

/// RetroDECK's roms folder, the one ES-DE scans: where downloads go by default when RetroDECK is here.
pub fn retrodeck_roms() -> Option<PathBuf> {
    retrodeck_path("roms_path").or_else(|| retrodeck_path("rd_home_path").map(|home| home.join("roms")))
}

/// A RetroDECK install, as far as choosing an emulator goes: ES-DE's data folder, holding the
/// gamelists that carry per-game and per-system choices, and the `es_systems.xml` tables that turn a
/// choice into a command, most specific first.
#[derive(Debug, Clone)]
pub struct RetroDeck {
    pub(super) es_de: PathBuf,
    pub(super) systems: Vec<PathBuf>,
}

impl RetroDeck {
    /// ES-DE's data folder: gamelists, custom systems, scripts.
    pub fn es_de(&self) -> &Path {
        &self.es_de
    }

    /// RetroDECK on this machine, found by the config it writes — `retrodeck.json`, which also says
    /// where its storage is.
    pub fn detect() -> Option<Self> {
        let home = dirs::home_dir()?;
        let rd_home = retrodeck_path("rd_home_path")?;
        let es_de = rd_home.join("ES-DE");
        // The user's own table, then the one RetroDECK ships, which is readable from outside the
        // Flatpak. System-wide first, since that is how a Deck has it; a per-user install is legal.
        let bundled = ["/var/lib/flatpak/app".into(), home.join(".local/share/flatpak/app")]
            .into_iter()
            .map(|root: PathBuf| {
                root.join(RETRODECK)
                    .join("current/active/files/retrodeck/components/es-de/share/es-de/resources/systems/linux/es_systems.xml")
            });
        let systems = std::iter::once(es_de.join("custom_systems/es_systems.xml")).chain(bundled).collect();
        Some(Self { es_de, systems })
    }

    /// The emulator RetroDECK will pick for `rom` as `system`, decided the way its `run_game.sh`
    /// decides it: the game's own `<altemulator>` in ES-DE's gamelist, else the system's
    /// `<alternativeEmulator>`, else the system's first command — or, where that one cannot run the
    /// game, the one that can, which RetroDECK is then told ([`in_place_of_first`]). The label picks
    /// a `<command>` out of the first table that defines the system at all — tables are searched per
    /// system rather than first-file-wins, because RetroDECK ships a custom table that is all
    /// comments.
    pub fn emulator(&self, system: &str, rom: &Path) -> Emulator {
        let Chosen { command, label, .. } = self.chosen(system, rom);
        match (command, label) {
            (Some((label, text)), _) => from_command(&label, &text),
            // No table could be read. ES-DE calls every standalone command "<Name> (Standalone)" and
            // none of its RetroArch ones that, so the label alone is a fair answer; no label at all
            // is the system's default, which is a core for most systems.
            (None, Some(label)) if label.to_lowercase().contains("(standalone)") => Emulator::Other(label),
            (None, _) => Emulator::RetroArch,
        }
    }

    /// The ES-DE command RetroDECK will run `rom` with, as written in its table —
    /// `%EMULATOR_RETROARCH% -L %CORE_RETROARCH%/snes9x_libretro.so %ROM%` — chosen as [`Self::emulator`]
    /// chooses it. What RetroDECK's `-e` takes, filled in by RetroDECK itself.
    pub fn command_text(&self, system: &str, rom: &Path) -> Option<String> {
        self.chosen(system, rom).command.map(|(_, text)| text)
    }

    /// The command to hand RetroDECK with `-e` for `rom`, where it would take another itself — see
    /// [`in_place_of_first`]. None where its own choice stands.
    pub fn instead(&self, system: &str, rom: &Path) -> Option<String> {
        let chosen = self.chosen(system, rom);
        chosen.replaced.then_some(chosen.command).flatten().map(|(_, text)| text)
    }

    /// The command chosen for `rom`, and the label asked for.
    fn chosen(&self, system: &str, rom: &Path) -> Chosen {
        let gamelist = fs::read_to_string(self.es_de.join("gamelists").join(system).join("gamelist.xml")).unwrap_or_default();
        let gamelist = strip_comments(&gamelist);
        let name = rom.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let label = game_label(&gamelist, &name).or_else(|| system_label(&gamelist));

        let commands = self
            .systems
            .iter()
            .filter_map(|file| fs::read_to_string(file).ok())
            .map(|xml| commands_for(&xml, system))
            .find(|commands| !commands.is_empty())
            .unwrap_or_default();
        let instead = label.is_none().then(|| in_place_of_first(&commands, rom)).flatten();
        let command = match &label {
            Some(label) => commands.iter().find(|(l, _)| l == label),
            None => instead.or(commands.first()),
        };
        Chosen { command: command.cloned(), label, replaced: instead.is_some() }
    }
}

/// A command out of ES-DE's tables, as [`RetroDeck::chosen`] chooses it.
struct Chosen {
    /// Its label and its text.
    command: Option<(String, String)>,
    /// The label ES-DE's gamelist asks for, if it asks for one.
    label: Option<String>,
    /// Chosen in place of the one RetroDECK would take itself — see [`in_place_of_first`].
    replaced: bool,
}

/// Where a PS3 game's tree keeps the program RPCS3 boots.
const EBOOT: &str = "PS3_GAME/USRDIR/EBOOT.BIN";

/// The command to run `rom` with in place of its system's first, where that one would run it as a
/// script and it is none. RetroDECK lists *RPCS3 Shortcut*, `%EMULATOR_OS-SHELL% %ROM%`, first for
/// PS3, for the `.desktop` files RPCS3 writes, and with no emulator chosen in ES-DE it hands that
/// command a disc image all the same, which then runs as `/bin/sh <game>.iso`. The one whose label
/// names what `rom` is goes instead: *RPCS3 ISO* for an `.iso`, *RPCS3 Directory* for a game's
/// folder or its `EBOOT.BIN`. None where the first is fine, or no label says.
fn in_place_of_first<'a>(commands: &'a [(String, String)], rom: &Path) -> Option<&'a (String, String)> {
    let (_, first) = commands.first()?;
    let kind = if rom.is_dir() || rom.ends_with(EBOOT) { "directory".to_string() } else { extension(&rom.to_string_lossy()) };
    if !first.contains("%EMULATOR_OS-SHELL%") || ["desktop", "sh", "appimage"].contains(&kind.as_str()) {
        return None;
    }
    commands.iter().find(|(label, _)| label.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|word| word == kind))
}

/// The file RetroDECK is handed for `rom`. A PS3 game's folder goes as its `EBOOT.BIN`, which RPCS3
/// boots: RetroDECK takes any folder for an ES-DE "directory as a file" and looks inside it for a
/// file named like the folder, which a PS3 game's tree does not have.
pub(super) fn for_retrodeck(rom: &Path) -> PathBuf {
    let eboot = rom.join(EBOOT);
    if eboot.is_file() { eboot } else { rom.to_path_buf() }
}

/// An ES-DE command read for what it runs: `%EMULATOR_RETROARCH% -L %CORE_RETROARCH%/snes9x_libretro.so
/// %ROM%` is RetroArch with `snes9x`.
fn from_command(label: &str, text: &str) -> Emulator {
    if !text.contains("%EMULATOR_RETROARCH%") {
        return Emulator::Other(label.to_string());
    }
    let core = text.split_once("%CORE_RETROARCH%/").and_then(|(_, rest)| rest.split_once("_libretro")).map(|(core, _)| core);
    match core {
        Some(core) if !core.is_empty() => Emulator::Core(core.to_lowercase()),
        _ => Emulator::RetroArch,
    }
}

/// Every `<command label="…">` of `system` in one `es_systems.xml`, in ES-DE's order.
fn commands_for(xml: &str, system: &str) -> Vec<(String, String)> {
    let xml = strip_comments(xml);
    blocks(&xml, "system")
        .find(|block| element(block, "name").as_deref() == Some(system))
        .map(|block| {
            let mut out = Vec::new();
            let mut rest = block;
            while let Some(start) = rest.find("<command") {
                rest = &rest[start..];
                let Some(open_end) = rest.find('>') else { break };
                let open = &rest[..open_end];
                let Some(close) = rest.find("</command>") else { break };
                let label = attribute(open, "label").unwrap_or_default();
                out.push((label, unescape(rest[open_end + 1..close].trim())));
                rest = &rest[close..];
            }
            out
        })
        .unwrap_or_default()
}

/// The `<altemulator>` of the gamelist entry whose path is `./<name>`.
fn game_label(gamelist: &str, name: &str) -> Option<String> {
    blocks(gamelist, "game")
        .find(|game| element(game, "path").is_some_and(|p| p.rsplit('/').next() == Some(name)))
        .and_then(|game| element(game, "altemulator"))
        .filter(|l| !l.is_empty())
}

/// The `<label>` inside a gamelist's `<alternativeEmulator>` header.
fn system_label(gamelist: &str) -> Option<String> {
    blocks(gamelist, "alternativeEmulator").next().and_then(|header| element(header, "label")).filter(|l| !l.is_empty())
}

// ES-DE's files are read with a few string scans rather than an XML parser. They are small and
// regular, and a gamelist with an emulator override is not well-formed XML anyway — it has two
// top-level elements, which a strict parser rejects outright.

/// The insides of every `<tag>…</tag>`, in order.
fn blocks<'a>(xml: &'a str, tag: &str) -> impl Iterator<Item = &'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut rest = xml;
    std::iter::from_fn(move || {
        let start = rest.find(&open)? + open.len();
        let end = rest[start..].find(&close)? + start;
        let block = &rest[start..end];
        rest = &rest[end + close.len()..];
        Some(block)
    })
}

/// The text of the first `<tag>…</tag>` in `xml`, trimmed and unescaped.
fn element(xml: &str, tag: &str) -> Option<String> {
    blocks(xml, tag).next().map(|t| unescape(t.trim()))
}

/// `name="value"` from an opening tag.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let start = tag.find(&format!("{name}=\""))? + name.len() + 2;
    let end = tag[start..].find('"')? + start;
    Some(unescape(&tag[start..end]))
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

fn strip_comments(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start..].find("-->") {
            Some(end) => rest = &rest[start + end + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emulators::Launcher;

    const SYSTEMS: &str = r#"<?xml version="1.0"?>
<systemList>
  <system>
    <name>snes</name>
    <command label="Snes9x - Current">%EMULATOR_RETROARCH% -L %CORE_RETROARCH%/snes9x_libretro.so %ROM%</command>
    <command label="bsnes">%EMULATOR_RETROARCH% -L %CORE_RETROARCH%/bsnes_libretro.so %ROM%</command>
  </system>
  <system>
    <name>gc</name>
    <command label="Dolphin (Standalone)">%EMULATOR_DOLPHIN% -b -e %ROM%</command>
  </system>
  <system>
    <name>ps3</name>
    <command label="RPCS3 Shortcut (Standalone)">%ENABLESHORTCUTS% %EMULATOR_OS-SHELL% %ROM%</command>
    <command label="RPCS3 Game Serial (Standalone)">%EMULATOR_RPCS3% --no-gui %RPCS3_GAMEID%:%INJECT%=%BASENAME%.ps3</command>
    <command label="RPCS3 Directory (Standalone)">%EMULATOR_RPCS3% --no-gui %ROM%</command>
    <command label="RPCS3 ISO (Standalone)">%EMULATOR_RPCS3% --no-gui %ROM%</command>
  </system>
</systemList>"#;

    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("deckhand-launch-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("ES-DE/custom_systems")).unwrap();
            fs::write(root.join("bundled.xml"), SYSTEMS).unwrap();
            // RetroDECK's shipped custom table: every entry commented out.
            fs::write(
                root.join("ES-DE/custom_systems/es_systems.xml"),
                "<systemList><!-- <system><name>snes</name><command label=\"x\">nope</command></system> --></systemList>",
            )
            .unwrap();
            Self(root)
        }

        fn retrodeck(&self) -> RetroDeck {
            RetroDeck {
                es_de: self.0.join("ES-DE"),
                systems: vec![self.0.join("ES-DE/custom_systems/es_systems.xml"), self.0.join("bundled.xml")],
            }
        }

        fn gamelist(&self, system: &str, xml: &str) {
            let dir = self.0.join("ES-DE/gamelists").join(system);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("gamelist.xml"), xml).unwrap();
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_emulator_is_es_des_choice_game_then_system_then_default() {
        let tree = Tree::new("choice");
        let rd = tree.retrodeck();
        let rom = Path::new("/g/snes/Golden Tactics (USA).sfc");
        assert_eq!(rd.emulator("snes", rom), Emulator::Core("snes9x".into()), "the first command is the default");
        assert_eq!(rd.emulator("gc", Path::new("/g/gc/x.rvz")), Emulator::Other("Dolphin (Standalone)".into()));

        // A system-wide choice, in the two-root shape ES-DE writes.
        tree.gamelist("snes", "<alternativeEmulator><label>bsnes</label></alternativeEmulator>\n<gameList></gameList>");
        assert_eq!(rd.emulator("snes", rom), Emulator::Core("bsnes".into()));

        // A per-game one wins over it, matched by file name wherever the game lives.
        tree.gamelist(
            "snes",
            "<alternativeEmulator><label>bsnes</label></alternativeEmulator>\n<gameList><game><path>./Golden Tactics (USA).sfc</path>\
             <altemulator>Snes9x - Current</altemulator></game></gameList>",
        );
        assert_eq!(rd.emulator("snes", rom), Emulator::Core("snes9x".into()));
        assert_eq!(rd.emulator("snes", Path::new("/g/snes/Other.sfc")), Emulator::Core("bsnes".into()));
    }

    #[test]
    fn with_no_table_to_read_the_label_decides() {
        let tree = Tree::new("label");
        let rd = RetroDeck { es_de: tree.0.join("ES-DE"), systems: Vec::new() };
        let rom = Path::new("/g/gc/x.rvz");
        assert_eq!(rd.emulator("gc", rom), Emulator::RetroArch);
        tree.gamelist("gc", "<alternativeEmulator><label>Dolphin (Standalone)</label></alternativeEmulator>");
        assert_eq!(rd.emulator("gc", rom), Emulator::Other("Dolphin (Standalone)".into()));
    }

    #[test]
    fn resuming_hands_retroarch_the_newest_slot_through_retrodeck_or_a_command_of_one_s_own() {
        let tree = Tree::new("resume");
        let rd = Launcher::RetroDeck(tree.retrodeck());
        let rom = Path::new("/g/snes/Golden.sfc");
        let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(
            rd.retroarch_command("snes", rom, &words(&["--entryslot", "0"])).unwrap(),
            [
                "flatpak",
                "run",
                RETRODECK,
                "-e",
                "%EMULATOR_RETROARCH% -L %CORE_RETROARCH%/snes9x_libretro.so %ROM% --entryslot 0",
                "-s",
                "snes",
                "/g/snes/Golden.sfc"
            ],
            "the command RetroDECK would choose, as RetroDECK's -e takes one"
        );
        // RetroDECK runs that through the shell: a path goes quoted.
        let laid = rd.retroarch_command("snes", rom, &words(&["--appendconfig", "/home/me/My Store/ra.cfg"])).unwrap();
        assert!(laid[4].ends_with("%ROM% --appendconfig '/home/me/My Store/ra.cfg'"), "{laid:?}");
        assert_eq!(rd.retroarch_command("gc", Path::new("/g/gc/Game.rvz"), &words(&["--entryslot", "0"])), None, "Dolphin has no state slots to boot into");

        let ra = Launcher::Custom(vec!["retroarch".into(), "-L".into(), "/c/snes9x_libretro.so".into()]);
        assert_eq!(
            ra.retroarch_command("snes", rom, &words(&["--entryslot", "7"])).unwrap(),
            ["retroarch", "-L", "/c/snes9x_libretro.so", "/g/snes/Golden.sfc", "--entryslot", "7"]
        );
        let other = Launcher::Custom(vec!["dolphin-emu".into(), "-b".into()]);
        assert_eq!(other.retroarch_command("gc", rom, &words(&["--entryslot", "0"])), None);
    }

    /// RetroDECK's PS3 table starts with the command for RPCS3's `.desktop` shortcuts, which runs the
    /// game as a script: what Deckhand downloads is handed the command for what it is instead.
    #[test]
    fn a_ps3_game_is_started_with_the_command_for_what_it_is() {
        let tree = Tree::new("ps3");
        let rd = Launcher::RetroDeck(tree.retrodeck());
        let rpcs3 = "%EMULATOR_RPCS3% --no-gui %ROM%";
        let label = |rom: &Path| match rd.emulator("ps3", rom) {
            Emulator::Other(label) => label,
            other => panic!("{other:?}"),
        };

        let iso = tree.0.join("roms/ps3/Game/Game.dec.iso");
        assert_eq!(label(&iso), "RPCS3 ISO (Standalone)");
        assert_eq!(rd.command("ps3", &iso), ["flatpak", "run", RETRODECK, "-e", rpcs3, "-s", "ps3", &iso.to_string_lossy()]);

        // A game's tree goes as its EBOOT.BIN: RetroDECK would look for Game/Game in the folder.
        let folder = tree.0.join("roms/ps3/Game");
        fs::create_dir_all(folder.join("PS3_GAME/USRDIR")).unwrap();
        fs::write(folder.join(EBOOT), "elf").unwrap();
        assert_eq!(label(&folder), "RPCS3 Directory (Standalone)");
        let eboot = folder.join(EBOOT);
        assert_eq!(rd.command("ps3", &folder), ["flatpak", "run", RETRODECK, "-e", rpcs3, "-s", "ps3", &eboot.to_string_lossy()]);

        // A shortcut is what the first command is for, and RetroDECK chooses it itself.
        let shortcut = tree.0.join("roms/ps3/Game.desktop");
        assert_eq!(label(&shortcut), "RPCS3 Shortcut (Standalone)");
        assert_eq!(rd.command("ps3", &shortcut), ["flatpak", "run", RETRODECK, "-s", "ps3", &shortcut.to_string_lossy()]);

        // A choice made in ES-DE stands, and RetroDECK reads it itself.
        tree.gamelist("ps3", "<alternativeEmulator><label>RPCS3 Shortcut (Standalone)</label></alternativeEmulator>");
        assert_eq!(label(&iso), "RPCS3 Shortcut (Standalone)");
        assert_eq!(rd.command("ps3", &iso), ["flatpak", "run", RETRODECK, "-s", "ps3", &iso.to_string_lossy()]);

        // A system whose first command is not a script is left to RetroDECK, as ever.
        let snes = Path::new("/g/snes/Game.sfc");
        assert_eq!(rd.command("snes", snes), ["flatpak", "run", RETRODECK, "-s", "snes", "/g/snes/Game.sfc"]);
    }
}
