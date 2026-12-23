//! Starting a game from its newest save state, or keeping RetroArch from doing so by itself.

use std::path::{Path, PathBuf};

use super::Context;
use crate::emulators::Plan;
use crate::sync;

/// Where a resumed game starts: in RetroArch's state slot N, or in the auto slot's state, which
/// RetroArch loads by itself on start when its Auto Load State is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Resume {
    Slot(u32),
    Auto,
}

/// A game RetroArch runs, as far as starting it in a state goes.
pub(super) struct Here {
    /// Its newest save state on this device that RetroArch can start in: any numbered slot
    /// `--entryslot` takes, or the auto slot.
    pub(super) newest: Option<Resume>,
    /// It has a state in the auto slot, which RetroArch's Auto Load State would start it in.
    pub(super) auto: bool,
    /// RetroArch as the game sees it, its overrides laid over.
    pub(super) install: sync::retroarch::Install,
}

/// The game's save states on this device, if RetroArch runs it and they can be found.
pub(super) fn states_here(ctx: &Context, plan: &Plan) -> Option<Here> {
    let core = plan.emulator.syncs()?;
    let install = sync::retroarch::locate(ctx.retroarch_config.as_deref()).ok()?.for_game(&plan.rom, core);
    let dir = install.game_states_dir(&plan.rom, core).ok()?;
    let stem = plan.rom.file_stem()?.to_string_lossy().into_owned();
    let mut states = sync::states::on_disk(&dir, &stem);
    states.sort_by_key(|(_, written)| std::cmp::Reverse(*written));
    let auto = states.iter().any(|(slot, _)| *slot == sync::states::Slot::Auto);
    let newest = states.into_iter().find_map(|(slot, _)| match slot {
        // `--entryslot` takes 0 to 999.
        sync::states::Slot::Number(n) => (n <= 999).then_some(Resume::Slot(n)),
        sync::states::Slot::Auto => Some(Resume::Auto),
    });
    Some(Here { newest, auto, install })
}

/// How RetroArch is started: in a numbered state slot, and with its own Auto Load State laid over
/// for this launch alone — None leaves it as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Start {
    pub(super) slot: Option<u32>,
    pub(super) auto_load: Option<bool>,
}

/// How a game RetroArch runs starts, so that *Resume from the newest state* (`resume`) decides
/// whether it resumes — not RetroArch's own Auto Load State (`loads_auto`), which on its own loads
/// the auto slot's state (`auto`) at every start, whatever Deckhand asked.
///
/// Resuming, a numbered slot is named, which RetroArch loads instead of the auto slot's state; the
/// auto slot's state, when it is the newest (`newest`), needs RetroArch's Auto Load State on. Not
/// resuming, it needs it off where there is an auto state to load. Either is laid over RetroArch's
/// own only where it differs, so a launch where nothing would load is left as it always was. Only
/// into a state that is there: RetroArch refuses to start at all over a missing one.
pub(super) fn start_in(resume: bool, newest: Option<Resume>, auto: bool, loads_auto: bool) -> Start {
    match (resume, newest) {
        (true, Some(Resume::Slot(slot))) => Start { slot: Some(slot), auto_load: None },
        (true, Some(Resume::Auto)) => Start { slot: None, auto_load: (!loads_auto).then_some(true) },
        (false, _) if auto && loads_auto => Start { slot: None, auto_load: Some(false) },
        _ => Start::default(),
    }
}

/// The config a launch lays over RetroArch's own: its Auto Load State, one line.
pub(super) fn auto_load_file(store: &Path) -> PathBuf {
    store.join("retroarch-auto-load.cfg")
}

/// RetroArch's own Auto Load State in `config`, which a launch laid `set` over for itself
/// (`--appendconfig`), `was` before — put back once the game has closed. RetroArch, saving its
/// settings as it quits, writes what was laid over them into its own config; a launch's marker
/// carries this, so it is put back even when Deckhand did not see the game close.
///
/// A core's or a game's own override that sets it goes over what a launch lays, and RetroArch then
/// saves nothing as it quits: such a game starts the way its override says.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AutoLoad {
    config: PathBuf,
    was: bool,
    set: bool,
}

impl AutoLoad {
    /// Write the config that turns RetroArch's Auto Load State `set` for a launch. None when it
    /// cannot be written: the launch then leaves RetroArch's setting as it is.
    pub(super) fn lay(store: &Path, config: &Path, set: bool) -> Option<AutoLoad> {
        let line = format!("{} = \"{set}\"\n", sync::retroarch::AUTO_LOAD);
        crate::files::write_atomic(&auto_load_file(store), line.as_bytes()).ok()?;
        let was = sync::retroarch::setting(config, sync::retroarch::AUTO_LOAD).is_some_and(|v| v.eq_ignore_ascii_case("true"));
        Some(AutoLoad { config: config.to_path_buf(), was, set })
    }

    /// Put RetroArch's own setting back where it is what the launch laid over it. Anything else there
    /// is the player's doing since, and stays.
    pub fn put_back(&self) {
        let key = sync::retroarch::AUTO_LOAD;
        let now = sync::retroarch::setting(&self.config, key).map(|v| v.eq_ignore_ascii_case("true"));
        if self.was != self.set && now == Some(self.set) {
            let _ = sync::retroarch::set_setting(&self.config, key, if self.was { "true" } else { "false" });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_resume_setting_decides_whether_a_game_resumes_whatever_retroarch_s_own_says() {
        let (slot, auto) = (Some(Resume::Slot(3)), Some(Resume::Auto));
        let start = |slot: Option<u32>, auto_load: Option<bool>| Start { slot, auto_load };
        // Resuming: a numbered slot is named, which RetroArch loads instead of the auto state.
        assert_eq!(start_in(true, slot, true, true), start(Some(3), None));
        assert_eq!(start_in(true, slot, false, false), start(Some(3), None));
        // The auto state, by RetroArch's own Auto Load State — turned on for this launch if it is off.
        assert_eq!(start_in(true, auto, true, true), start(None, None));
        assert_eq!(start_in(true, auto, true, false), start(None, Some(true)));
        assert_eq!(start_in(true, None, false, false), start(None, None), "nothing to resume from");
        // Not resuming: RetroArch's Auto Load State is turned off where it would load something.
        assert_eq!(start_in(false, auto, true, true), start(None, Some(false)));
        assert_eq!(start_in(false, slot, true, true), start(None, Some(false)), "the auto state, older or not");
        assert_eq!(start_in(false, slot, false, true), start(None, None), "no auto state to load");
        assert_eq!(start_in(false, auto, true, false), start(None, None), "RetroArch would not load it anyway");
    }
}
