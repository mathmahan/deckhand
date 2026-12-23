//! Emulators' command lines: read and written the way a shell would, granted the folders a Flatpak
//! needs, and read back for what they run.

use std::fs;
use std::path::{Path, PathBuf};

/// A command line as the words a program is started with — split at spaces, except inside quotes,
/// and with a backslash taking the next character as it is: what the Settings field holds, written
/// the way a shell would take it.
pub fn split_command(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"') | None, '\\') => {
                let next = chars.next().ok_or("the command ends with a lone backslash")?;
                word.get_or_insert_default().push(next);
            }
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err("a quote in the command is never closed".into());
    }
    words.extend(word);
    Ok(words)
}

/// Words back into a line [`split_command`] reads the same: quoted where they have to be.
pub fn join_command(words: &[String]) -> String {
    words
        .iter()
        .map(|w| {
            if !w.is_empty() && !w.chars().any(|c| c.is_whitespace() || "\"'\\".contains(c)) {
                w.clone()
            } else {
                format!("'{}'", w.replace('\'', "'\"'\"'"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a command runs, by name: its program's file name — or, for `flatpak run`, the app it runs
/// (`net.pcsx2.PCSX2`), since `flatpak` says nothing about which emulator it is.
pub(super) fn program_name(words: &[String]) -> String {
    let file_name = |word: &str| Path::new(word).file_name().map_or_else(|| word.to_string(), |n| n.to_string_lossy().into_owned());
    let program = words.first().map(String::as_str).unwrap_or_default();
    if file_name(program) == "flatpak"
        && let Some(run) = words.iter().position(|w| w == "run")
        && let Some(app) = words[run + 1..].iter().find(|w| !w.starts_with('-'))
    {
        return app.clone();
    }
    file_name(program)
}

/// What a Flatpak is granted of a path for one launch — see [`with_access`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    /// The game's folder: an emulator may keep its save beside the game, and one the Flatpak already
    /// writes to must not turn read-only for the launch, which a narrower grant would make it.
    ReadWrite,
}

/// `command` with `paths` granted, when what it runs is a Flatpak.
///
/// A Flatpak sees only what its manifest grants, and some grant nothing of the host at all: handed a
/// game on another drive, such an emulator cannot open it, and says so as a format it does not
/// support. So the launch runs it through `flatpak run --filesystem=<path>`, for this launch alone.
/// A Flatpak's exported launcher (`…/flatpak/exports/bin/<app id>`, what *Emulator for each system*
/// fills in) is a script of one `flatpak run` line, which is read out of it and run instead, its
/// branch and architecture kept. Anything else runs as it is, as does a launcher that cannot be read.
pub fn with_access(command: Vec<String>, paths: &[(PathBuf, Access)]) -> Vec<String> {
    let Some(program) = command.first() else { return command };
    // `flatpak run`, then what follows it: the app, the options it runs with and the game's.
    let (run, rest): (Vec<String>, Vec<String>) = if is_flatpak(program) && command.get(1).is_some_and(|w| w == "run") {
        (command[..2].to_vec(), command[2..].to_vec())
    } else if Path::new(program).parent().is_some_and(|dir| dir.ends_with("flatpak/exports/bin")) {
        let Some(mut run) = exported(program) else { return command };
        let rest = run.split_off(2).into_iter().chain(command[1..].iter().cloned()).collect();
        (run, rest)
    } else {
        return command;
    };
    let grant = |(path, access): &(PathBuf, Access)| {
        format!("--filesystem={}:{}", path.display(), if *access == Access::Read { "ro" } else { "rw" })
    };
    run.into_iter().chain(paths.iter().map(grant)).chain(rest).collect()
}

fn is_flatpak(word: &str) -> bool {
    Path::new(word).file_name().is_some_and(|n| n == "flatpak")
}

/// The `flatpak run` line a Flatpak's exported launcher runs, up to where the launcher's own
/// arguments go: `/usr/bin/flatpak run --branch=stable --arch=x86_64 <app id>`.
fn exported(launcher: &str) -> Option<Vec<String>> {
    let script = fs::read_to_string(launcher).ok()?;
    let line = script.lines().filter_map(|l| split_command(l).ok()).find(|words| words.iter().any(|w| is_flatpak(w)))?;
    let run: Vec<String> = line.into_iter().skip_while(|w| !is_flatpak(w)).take_while(|w| w != "$@" && !w.starts_with("@@")).collect();
    (run.len() > 2 && run[1] == "run").then_some(run)
}

/// A command for an emulator picked by its file — a program, an AppImage, or a Flatpak's launcher
/// in `exports/bin`: the options ES-DE starts it with, for those Deckhand knows, and `{rom}` last.
/// RetroArch's needs a core as well, which is the player's to add.
pub fn preset(program: &Path) -> Vec<String> {
    let name = program.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    // ES-DE's own options for each, from its `es_systems.xml`.
    const OPTIONS: &[(&str, &[&str])] = &[
        ("pcsx2", &["-batch"]),
        ("duckstation", &["-batch"]),
        ("primehack", &["-b", "-e"]),
        ("dolphin", &["-b", "-e"]),
        ("rpcs3", &["--no-gui"]),
        ("cemu", &["-g"]),
        ("melonds", &["-f"]),
        ("gopher64", &["-f"]),
        ("rosalie", &["--nogui", "-q"]),
        ("mupen64plus", &["--nogui"]),
        ("simple64", &["--nogui"]),
        ("bsnes", &["--fullscreen"]),
        ("xemu", &["-dvd_path"]),
        ("eden", &["-f", "-g"]),
    ];
    let options = OPTIONS.iter().find(|(key, _)| name.contains(key)).map_or(&[][..], |(_, options)| *options);
    std::iter::once(program.to_string_lossy().into_owned())
        .chain(options.iter().map(|o| o.to_string()))
        .chain(["{rom}".to_string()])
        .collect()
}

/// The path after RetroArch's `-L` / `--libretro`, in either spelling.
pub fn core_path(tokens: &[String]) -> Option<String> {
    tokens.iter().enumerate().find_map(|(i, token)| match token.as_str() {
        "-L" | "--libretro" => tokens.get(i + 1).cloned(),
        _ => token.strip_prefix("--libretro=").map(str::to_string),
    })
}

/// A core's id from its file: `…/cores/snes9x_libretro.so` is `snes9x`.
pub fn core_id(path: &str) -> Option<String> {
    let stem = Path::new(path).file_stem()?.to_str()?;
    let id = stem.strip_suffix("_libretro").unwrap_or(stem).to_lowercase();
    (!id.is_empty()).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_splits_as_a_shell_would_and_joins_back_the_same() {
        let words = split_command(r#"retroarch -L "/my cores/{system}.so" --config='a b.cfg' it\'s {rom}"#).unwrap();
        assert_eq!(words, ["retroarch", "-L", "/my cores/{system}.so", "--config=a b.cfg", "it's", "{rom}"]);
        assert_eq!(split_command(&join_command(&words)).unwrap(), words);
        assert_eq!(split_command("  ").unwrap(), Vec::<String>::new());
        assert_eq!(split_command("a '' b").unwrap(), ["a", "", "b"], "an empty word is still a word");
        assert!(split_command("retroarch 'open").is_err());
        assert!(split_command("retroarch \\").is_err());
        assert_eq!(join_command(&["flatpak".into(), "run".into(), "x".into()]), "flatpak run x", "nothing quoted that need not be");
    }

    #[test]
    fn a_picked_emulator_gets_the_options_es_de_starts_it_with() {
        let appimage = "/home/deck/Applications/pcsx2-v2.2.0-linux-appimage-x64-Qt.AppImage";
        assert_eq!(preset(Path::new(appimage)), [appimage, "-batch", "{rom}"]);
        let dolphin = "/var/lib/flatpak/exports/bin/org.DolphinEmu.dolphin-emu";
        assert_eq!(preset(Path::new(dolphin)), [dolphin, "-b", "-e", "{rom}"]);
        assert_eq!(preset(Path::new("/usr/bin/rpcs3")), ["/usr/bin/rpcs3", "--no-gui", "{rom}"]);
        assert_eq!(preset(Path::new("/usr/bin/PPSSPPSDL")), ["/usr/bin/PPSSPPSDL", "{rom}"], "nothing to add");
        let eden = "/home/deck/Applications/Eden-Linux-v0.2.0-amd64.AppImage";
        assert_eq!(preset(Path::new(eden)), [eden, "-f", "-g", "{rom}"]);
        let ryubing = "/var/lib/flatpak/exports/bin/io.github.ryubing.Ryujinx";
        assert_eq!(preset(Path::new(ryubing)), [ryubing, "{rom}"]);
    }

    #[test]
    fn a_flatpak_is_run_with_the_game_s_folder_granted_for_the_launch() {
        let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let game = PathBuf::from("/run/media/sd/roms/switch/Game");
        let paths = [(game.clone(), Access::ReadWrite), (PathBuf::from("/home/me/.config/deckhand-rust/ra.cfg"), Access::Read)];

        let own = words(&["/opt/eden.AppImage", "-f", "-g", "/run/media/sd/roms/switch/Game/x.xci"]);
        assert_eq!(with_access(own.clone(), &paths), own, "not a Flatpak: as it is");

        let run = words(&["flatpak", "run", "--command=dolphin-emu", "org.DolphinEmu.dolphin-emu", "-b", "/g/x.rvz"]);
        assert_eq!(
            with_access(run, &paths[..1]),
            words(&["flatpak", "run", "--filesystem=/run/media/sd/roms/switch/Game:rw", "--command=dolphin-emu", "org.DolphinEmu.dolphin-emu", "-b", "/g/x.rvz"]),
            "granted before the app, the options it runs with kept"
        );

        // An exported launcher: the line it runs, its branch and architecture kept.
        let root = std::env::temp_dir().join(format!("deckhand-launch-flatpak-{}", std::process::id()));
        let bin = root.join("flatpak/exports/bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("dev.eden_emu.eden"), "#!/bin/sh\nexec /usr/bin/flatpak run --branch=stable --arch=x86_64 dev.eden_emu.eden \"$@\"\n").unwrap();
        let launcher = bin.join("dev.eden_emu.eden").to_string_lossy().into_owned();
        let granted = with_access(words(&[&launcher, "-f", "-g", "/g/x.xci"]), &paths);
        assert_eq!(
            granted,
            words(&[
                "/usr/bin/flatpak",
                "run",
                "--filesystem=/run/media/sd/roms/switch/Game:rw",
                "--filesystem=/home/me/.config/deckhand-rust/ra.cfg:ro",
                "--branch=stable",
                "--arch=x86_64",
                "dev.eden_emu.eden",
                "-f",
                "-g",
                "/g/x.xci"
            ])
        );
        assert_eq!(program_name(&granted), "dev.eden_emu.eden", "still the same emulator");

        let gone = words(&[&bin.join("org.gone.App").to_string_lossy(), "/g/x"]);
        assert_eq!(with_access(gone.clone(), &paths), gone, "a launcher that cannot be read runs as it is");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_core_id_is_its_file_name_without_the_libretro_tail() {
        assert_eq!(core_id("/app/lib/libretro/snes9x_libretro.so").as_deref(), Some("snes9x"));
        assert_eq!(core_id("cores/Genesis_Plus_GX_libretro.dll").as_deref(), Some("genesis_plus_gx"));
        assert_eq!(core_path(&["retroarch".into(), "--libretro=/cores/mgba_libretro.so".into()]).as_deref(), Some("/cores/mgba_libretro.so"));
    }
}
