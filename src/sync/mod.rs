//! Two-way save sync with RomM. Every game downloaded here has its saves found, packed and put back
//! by argosy-sigil, whatever runs it — see [`units`]; RetroArch's other `.srm` files, of games
//! played here that were not downloaded through this app, sync as the files they are.
//!
//! A game's saves are a **playthrough**: a channel on RomM whose newest snapshot is the save, with
//! that moment's save states beside it as its bank. Every save this app sends goes through one, and
//! the engine that works out what a sync owes is [`channels`]. The rules it keeps:
//!
//! - **What changed is decided by content.** The agreement remembers, for each save, the hash of
//!   the content both sides last held and the snapshot that content was. A local file whose hash
//!   differs has changed here; a channel whose current is another snapshot has moved there. An
//!   mtime says when a file was written, not whether it holds anything new — a core rewriting
//!   unchanged SRAM on exit moves it — and clocks drift between devices.
//! - **A conflict is both sides changing**, and only that reaches a decision. A device that is
//!   merely behind the playthrough is not one: what is here is a moment the channel already holds,
//!   so it takes the newer save without being asked. A real conflict is settled newest-first, the
//!   one place a clock is read, and neither side is lost — RomM keeps the other as a branch of the
//!   playthrough, and a local copy that loses is copied aside before it is overwritten.
//! - **RomM 5.5 or later.** There is no second engine behind this one: a server with no save
//!   channels fails each sync, saying so, and nothing on this device is touched.
//! - **A sweep creates nothing.** [`run`] refreshes or pushes only saves already on this device: a
//!   game with a save on RomM and none here is left alone, because a sweep cannot tell whether that
//!   game is on this device at all. [`sync_game`] can — it is handed the game's content file — so it
//!   is the one that brings a save down to a device that has never had one.
//!
//! Where saves are and which core wrote them comes from [`retroarch`]; which game a save belongs to
//! comes from the library's file stems, so matching costs no request — see [`builds::Matcher`]. The two
//! entry points are the Settings page's sweep and [`crate::cli`]'s launch wrapper.
//!
//! A game's save states go up inside its snapshot, as that moment's bank: a save and the states
//! that belonged with it are one moment, so they travel together and are never half-sent. Every
//! game a sweep syncs whose core it knows is banked, not only the ones a launch brackets, and a
//! state written while the window sat open therefore counts as its game changing — see [`sweep`].
//! A standalone emulator's states are not a bank: they are files of the emulator's own naming
//! rather than slots, and go up beside the save through [`states`].
//!
//! A version of a game RomM keeps inside its folder — a hack, a translation — has playthroughs of its
//! own, by its file ([`crate::downloads::patched`]). Where its emulator would keep its save in the same
//! place as the game's, the two take turns there: see [`places`].
//!
//! A conflict is put to a [`Resolver`] when one is in scope — the window's chooser, around a launch
//! ([`with_resolver`]) — and otherwise keeps the newer side.

mod builds;
mod channel_keys;
mod conflict;
mod file_run;
pub mod game_saves;
mod index;
pub mod leftovers;
pub(crate) mod names;
pub mod channels;
pub mod neutral;
pub mod device;
pub mod hash;
pub mod places;
pub mod progress;
mod one_game;
mod report;
mod sweep;
pub mod threads;
pub mod standalone;
pub mod states;
pub mod units;
pub mod watch;
#[cfg(test)]
mod scenarios;
#[cfg(test)]
mod tests;
pub mod retroarch;

pub use builds::{Build, builds, find_rom, game_of, stamp_of};
pub use channel_keys::NEEDS_5_5;
pub use conflict::{Choice, Conflict, Resolver, take_romms, with_resolver};
pub use one_game::{away, restore_snapshot, start_playthrough, still_holds, sync_game, sync_rom, take_place};
#[cfg(test)]
pub use report::NO_GAME;
pub use report::{Event, Happened, Report, describe};
pub use sweep::{games_here, run, sync_retroarch};

use channel_keys::save_route;
use conflict::choose;
use file_run::Run;

use std::fs;
use std::path::Path;
use std::time::SystemTime;

use md5::{Digest, Md5};

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn md5_hex(bytes: &[u8]) -> String {
    Md5::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

