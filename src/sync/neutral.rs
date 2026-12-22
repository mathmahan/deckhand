//! Whether a save unit may go up as `neutral` — RomM's own rule, applied here.
//!
//! A snapshot's save declares the form its bytes are in. `native` is the emulator's own file, as it
//! sits on disk; `neutral` is sigil's cross-emulator form, whose members carry canonical names so a
//! save written by one emulator restores into another. RomM refuses a unit labelled `neutral` whose
//! member names are not its platform's neutral names (`handler/snapshots/neutral.check_neutral_unit`),
//! with a 422 and no snapshot — so the table below is the specification, and the push has to be
//! right before it is sent.
//!
//! The declaration is not cosmetic. RomM reads it three times over:
//!
//! - a `native` `SINGLE` push on a card platform is split down to the game's own saves server side,
//!   and relabelled `neutral` (`handler/snapshots/shared_card.own_saves_only`). A unit sigil already
//!   collected holds only this game's saves, so saying `neutral` saves RomM that work;
//! - a save keeps its identity across a push only while the shape *and* format match
//!   (`write._same_save_identity`), so a device that declared the same bytes differently twice turns
//!   a clock tick into a new save;
//! - a channel whose current save is `neutral` does not adopt an older client's slot upload
//!   (`bridge.hold_legacy_upload`).
//!
//! **Where the answer comes from.** Sigil says it: a system it syncs is collected into its own form,
//! and one it only locates is packed under the emulator's own names ([`crate::sigil::Collected::located`]).
//! The two specifications agree exactly — of the platforms whose RomM form has no `single` spelling,
//! sigil has no sync for the NES family (`save.sram`) or the smaller handhelds (`save.raw`), whose
//! units are always native anyway, and it names an N64 or volume unit of one file for the save type
//! or device it is. That agreement is checked rather than assumed: a unit sigil
//! collected whose names this rule rejects is a disagreement between the two, and goes up native
//! with a note rather than being refused by the server.
//!
//! The table is keyed by **sigil's** platform slug, which is what [`crate::sigil::platform_of`]
//! gives and what the request carried, not RomM's. The two differ in places — RomM's `dc` is
//! sigil's `dreamcast`, its `sega32` is `32x` — and RomM's own slug is not always on hand here.
//! Only the platforms Deckhand can pass sigil are listed; the rest of RomM's table cannot be
//! reached from here, and a platform with no entry is accepted, as it is there.

use crate::romm::models::SaveShape;

/// The names a neutral unit's members may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Names {
    /// Exactly one of these.
    Exact(&'static [&'static str]),
    /// A Dreamcast VMU: `vmu_A1.bin` through `vmu_D2.bin`.
    Vmu,
}

impl Names {
    fn holds(&self, name: &str) -> bool {
        match self {
            Self::Exact(names) => names.contains(&name),
            // RomM's `vmu_[A-D][1-2]\.bin`, matched whole.
            Self::Vmu => {
                let bytes = name.as_bytes();
                name.len() == 10
                    && name.starts_with("vmu_")
                    && matches!(bytes[4], b'A'..=b'D')
                    && matches!(bytes[5], b'1' | b'2')
                    && name.ends_with(".bin")
            }
        }
    }
}

/// One platform's neutral form.
#[derive(Debug, Clone, Copy)]
struct Form {
    /// Every member must be one of these.
    allowed: Names,
    /// At least one present member must be one of these; `allowed` when None.
    required: Option<Names>,
    /// A `SINGLE` unit's one member may also be named after the content, `<stem>.srm`: sigil names
    /// a cart's single-file unit that way, the raw battery being the neutral form already.
    sigil_single: bool,
}

impl Form {
    fn primary(&self) -> Names {
        self.required.unwrap_or(self.allowed)
    }

    /// RomM's `_Form.single_name`.
    fn names_a_single(&self, name: &str, shape: SaveShape) -> bool {
        // `[^/]+\.srm`, matched whole: at least one character before the suffix, and no folder.
        shape == SaveShape::Single && self.sigil_single && name.len() > 4 && name.ends_with(".srm") && !name.contains('/')
    }
}

const BATTERY: Form = Form { allowed: Names::Exact(&["save.sram"]), required: None, sigil_single: false };
const GAME_BOY: Form = Form {
    allowed: Names::Exact(&["save.sram", "clock.rtc"]),
    required: Some(Names::Exact(&["save.sram"])),
    sigil_single: true,
};
/// A Mega Drive, 32X, Master System or Game Gear cartridge.
const SEGA_CART: Form = Form { allowed: Names::Exact(&["save.sram"]), required: None, sigil_single: true };
const DS: Form = Form { allowed: Names::Exact(&["save.raw"]), required: None, sigil_single: true };
const N64: Form = Form {
    allowed: Names::Exact(&["eeprom", "pak1", "pak2", "pak3", "pak4", "sram", "flash"]),
    required: None,
    sigil_single: false,
};
const BACKUP_RAM: Form = Form { allowed: Names::Exact(&["backup.ram", "cart.ram"]), required: None, sigil_single: false };
const DREAMCAST: Form = Form { allowed: Names::Vmu, required: None, sigil_single: false };

/// The neutral form of a sigil platform, where RomM defines one.
fn form_of(platform: &str) -> Option<Form> {
    Some(match platform {
        // RomM's `nes`, `famicom`, `snes` and `sfam`, of which only `snes` is a slug sigil takes.
        // Sigil has no sync for the family — RomM calls them native-save platforms itself — so a
        // unit here is the emulator's own `.srm` and never goes up neutral.
        "snes" => BATTERY,
        "gb" | "gbc" | "gba" => GAME_BOY,
        "nds" => DS,
        "genesis" | "32x" | "sms" | "gamegear" => SEGA_CART,
        "n64" => N64,
        "saturn" | "segacd" => BACKUP_RAM,
        "dreamcast" => DREAMCAST,
        _ => return None,
    })
}

/// Platforms RomM has no neutral form for at all, which it refuses outright rather than ignoring.
const NO_NEUTRAL_FORM: &[&str] = &["fds"];

/// Whether `name` says what a save *is* on `platform` rather than which game's it is: an N64 unit of
/// one save type is `eeprom`, a Sega CD game's volume `backup.ram`. RomM wants a unit of one file
/// under that name, and every game's is called the same.
pub fn names_no_game(platform: &str, name: &str) -> bool {
    form_of(platform).is_some_and(|form| form.allowed.holds(name))
}

/// Whether `members` are `platform`'s neutral names, for a unit of `shape`.
///
/// `members` are the zip's entry names, or the one file's name for a `SINGLE` unit — the same thing
/// RomM checks. The error is the reason, in RomM's own terms, for a note rather than a push.
pub fn accepts(platform: &str, shape: SaveShape, members: &[String]) -> Result<(), String> {
    if NO_NEUTRAL_FORM.contains(&platform) {
        return Err(format!("{platform} has no neutral form yet; it goes up as native"));
    }
    let Some(form) = form_of(platform) else { return Ok(()) };
    let mut strays: Vec<&str> = members
        .iter()
        .map(String::as_str)
        .filter(|name| !form.allowed.holds(name) && !form.names_a_single(name, shape))
        .collect();
    if !strays.is_empty() {
        strays.sort_unstable();
        return Err(format!("{} is not a neutral member name for {platform}", strays.join(", ")));
    }
    if !members.iter().any(|name| form.primary().holds(name) || form.names_a_single(name, shape)) {
        return Err(format!("the unit holds no save for {platform}"));
    }
    if shape == SaveShape::Single && members.len() != 1 {
        return Err("a SINGLE unit holds exactly one member".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(of: &[&str]) -> Vec<String> {
        of.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_platform_romm_has_no_form_for_takes_any_names() {
        // As RomM does: `NEUTRAL_FORMS.get` misses and the check returns.
        for platform in ["psx", "ps2", "gamecube", "switch", "psp", "wii", "3ds", "psvita", "ps3", "wiiu", "xbox"] {
            assert_eq!(accepts(platform, SaveShape::Multi, &names(&["anything.bin"])), Ok(()), "{platform}");
        }
    }

    #[test]
    fn a_platform_with_no_neutral_form_is_refused_rather_than_ignored() {
        let said = accepts("fds", SaveShape::Single, &names(&["save.sram"])).expect_err("refused");
        assert!(said.contains("no neutral form"), "{said}");
    }

    #[test]
    fn a_game_boy_cart_is_neutral_as_its_ram_alone_or_zipped_with_its_clock() {
        // What sigil collects: `<stem>.srm` raw without a clock, the canonical pair with one.
        assert_eq!(accepts("gb", SaveShape::Single, &names(&["Some Game.srm"])), Ok(()));
        assert_eq!(accepts("gbc", SaveShape::Multi, &names(&["save.sram", "clock.rtc"])), Ok(()));
        assert_eq!(accepts("gb", SaveShape::Multi, &names(&["save.sram"])), Ok(()));
        // A clock with no RAM beside it is not a save.
        assert!(accepts("gb", SaveShape::Multi, &names(&["clock.rtc"])).is_err());
        // The emulator's own pair is not the neutral pair.
        let said = accepts("gb", SaveShape::Multi, &names(&["Some Game.srm", "Some Game.rtc"])).expect_err("refused");
        assert!(said.starts_with("Some Game.rtc, Some Game.srm is not"), "sorted, as RomM lists them: {said}");
    }

    #[test]
    fn the_nes_familys_battery_has_no_single_spelling_so_its_own_file_is_never_neutral() {
        assert_eq!(accepts("snes", SaveShape::Single, &names(&["save.sram"])), Ok(()));
        // Which is what sigil would pack for it, since it has no sync for the family.
        assert!(accepts("snes", SaveShape::Single, &names(&["Some Game.srm"])).is_err());
    }

    #[test]
    fn an_n64_unit_is_neutral_by_the_save_types_it_holds() {
        assert_eq!(accepts("n64", SaveShape::Multi, &names(&["eeprom", "pak1", "sram", "flash"])), Ok(()));
        assert!(accepts("n64", SaveShape::Multi, &names(&["pak5"])).is_err());
        // One save type alone goes up as it is, under the name that says which.
        assert_eq!(accepts("n64", SaveShape::Single, &names(&["eeprom"])), Ok(()));
        // The core's own `.srm` holds every type at once, so it never travels so named.
        assert!(accepts("n64", SaveShape::Single, &names(&["Some Game.srm"])).is_err());
    }

    #[test]
    fn a_ds_or_sega_cartridge_is_neutral_under_its_contents_name() {
        for platform in ["nds", "genesis", "32x", "sms", "gamegear", "gba"] {
            assert_eq!(accepts(platform, SaveShape::Single, &names(&["Some Game.srm"])), Ok(()), "{platform}");
            assert!(accepts(platform, SaveShape::Multi, &names(&["Some Game.srm"])).is_err(), "{platform}");
        }
        assert_eq!(accepts("gba", SaveShape::Multi, &names(&["save.sram", "clock.rtc"])), Ok(()));
        assert!(accepts("genesis", SaveShape::Multi, &names(&["save.sram", "clock.rtc"])).is_err());
    }

    #[test]
    fn a_name_that_says_what_a_save_is_says_no_game() {
        for (platform, name) in [("n64", "eeprom"), ("n64", "pak2"), ("saturn", "backup.ram"), ("dreamcast", "vmu_B1.bin")] {
            assert!(names_no_game(platform, name), "{platform} {name}");
        }
        for (platform, name) in [("n64", "Some Game.zip"), ("gba", "Some Game.srm"), ("psx", "backup.ram")] {
            assert!(!names_no_game(platform, name), "{platform} {name}");
        }
    }

    #[test]
    fn a_sega_or_dreamcast_volume_is_neutral_under_its_device_name() {
        assert_eq!(accepts("segacd", SaveShape::Single, &names(&["backup.ram"])), Ok(()));
        assert_eq!(accepts("saturn", SaveShape::Multi, &names(&["backup.ram", "cart.ram"])), Ok(()));
        for vmu in ["vmu_A1.bin", "vmu_B2.bin", "vmu_D1.bin"] {
            assert_eq!(accepts("dreamcast", SaveShape::Single, &names(&[vmu])), Ok(()), "{vmu}");
        }
        for not in ["vmu_E1.bin", "vmu_A3.bin", "vmu_A1.BIN", "vmu_A1.bin.bin", "vmu_a1.bin"] {
            assert!(accepts("dreamcast", SaveShape::Single, &names(&[not])).is_err(), "{not}");
        }
    }

    #[test]
    fn a_single_unit_holds_exactly_one_member() {
        let said = accepts("saturn", SaveShape::Single, &names(&["backup.ram", "cart.ram"])).expect_err("refused");
        assert_eq!(said, "a SINGLE unit holds exactly one member");
    }

    #[test]
    fn a_contents_name_is_only_a_single_units_and_only_where_the_form_allows_it() {
        // The same name in a zip is a stray, since the form spells only the canonical pair.
        assert!(accepts("gb", SaveShape::Multi, &names(&["Some Game.srm"])).is_err());
        // And `.srm` alone is not a name: RomM's pattern wants a stem before it.
        assert!(accepts("gb", SaveShape::Single, &names(&[".srm"])).is_err());
        assert!(accepts("gb", SaveShape::Single, &names(&["folder/Some Game.srm"])).is_err());
    }
}
