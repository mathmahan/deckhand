//! RetroDECK, Eden and RetroArch's state pictures, offered and set up.

use super::*;

fn retrodeck_look(presence: crate::emulators::retrodeck::Presence, scope: Option<crate::emulators::retrodeck::Scope>) -> crate::emulators::retrodeck::Look {
    crate::emulators::retrodeck::Look { presence, scope, free: Some(40_000_000_000) }
}

#[test]
fn retrodeck_is_only_offered_once_paired() {
    use crate::emulators::retrodeck::{Presence, Scope};
    // Signed out: nothing is offered, wherever it is asked.
    let (mut app, _) = App::new(Some(12));
    assert!(app.settings.connection.is_none());
    let _ = app.update(Message::RetroDeckLooked(Offering::Pairing, retrodeck_look(Presence::Missing, Some(Scope::System))));
    let _ = app.update(Message::RetroDeckLooked(Offering::NoEmulator, retrodeck_look(Presence::Missing, Some(Scope::System))));
    assert!(app.pick.is_none(), "no RomM, nothing for RetroDECK to play");
    let _ = app.pick_launcher();
    assert_eq!(app.pick.as_ref().unwrap().picker.rows.len(), 2, "and Default emulator has no install");

    // Paired: an install to say yes to, and what it costs.
    let mut app = paired_fixtures(12);
    let _ = app.update(Message::RetroDeckLooked(Offering::Pairing, retrodeck_look(Presence::Missing, Some(Scope::System))));
    let pick = app.pick.as_ref().expect("the offer");
    assert_eq!(pick.picker.title, "Install RetroDECK?");
    let download = format!("{} to download", downloads::human_bytes(crate::emulators::retrodeck::DOWNLOAD_BYTES));
    assert!(pick.picker.note.contains(&download), "{}", pick.picker.note);
    assert_eq!(pick.picker.rows[0].label, "Install RetroDECK");
    assert!(matches!(pick.then, Then::RetroDeck(Some(Scope::System))));

    // Installed but never set up: its setup is what is offered.
    app.pick = None;
    let _ = app.update(Message::RetroDeckLooked(Offering::Asked, retrodeck_look(Presence::NotSetUp, None)));
    assert_eq!(app.pick.as_ref().unwrap().picker.title, "Set up RetroDECK?");
    assert!(matches!(app.pick.as_ref().unwrap().then, Then::RetroDeck(None)));

    // Nowhere to install it from: quiet after a pairing, said when asked.
    app.pick = None;
    app.banner = None;
    let _ = app.update(Message::RetroDeckLooked(Offering::Pairing, retrodeck_look(Presence::Missing, None)));
    assert!(app.pick.is_none() && app.banner.is_none(), "{:?}", app.banner);
    let _ = app.update(Message::RetroDeckLooked(Offering::Asked, retrodeck_look(Presence::Missing, None)));
    assert!(app.banner.as_deref().is_some_and(|b| b.contains("Flatpak")), "{:?}", app.banner);

    // And Default emulator offers it.
    let _ = app.pick_launcher();
    let rows = &app.pick.as_ref().unwrap().picker.rows;
    assert_eq!(rows.last().map(|r| r.label.as_str()), Some("Install RetroDECK…"));
}

#[test]
fn a_switch_game_with_no_emulator_offers_eden_and_starts_once_it_is_in() {
    use crate::emulators::retrodeck::{Progress, Scope, Stop};
    let mut app = paired_fixtures(12);
    let game = app.library.all_games()[0].clone();
    let _ = app.update(Message::DownloadEvent(crate::downloads::Event::Finished(
        game.rom_id,
        Ok(Box::new(installed(game.rom_id, &game.title, 1 << 20))),
    )));

    // It could not start for want of a Switch emulator: Eden is offered, to start it once it is in.
    app.playback.rom_id = Some(game.rom_id);
    let _ = app.update(Message::LaunchEvent(crate::launch::Event::Ended(game.rom_id, Err(crate::emulators::NO_SWITCH_EMULATOR.into()))));
    let pick = app.pick.as_ref().expect("the offer");
    assert_eq!(pick.picker.title, "Install Eden?");
    assert!(pick.picker.note.contains("starts once it's in"), "{}", pick.picker.note);
    assert_eq!(pick.picker.rows[0].label, "Install Eden");
    assert!(matches!(pick.then, Then::Eden { scope: Scope::User, play: Some(id) } if id == game.rom_id));
    let _ = app.view();
    let _ = app.update(Message::Picked(1));
    assert!(app.pick.is_none() && app.eden_install.is_none(), "not now");

    // Installing: its progress in the banner. In: said, and the game started.
    app.eden_install = Some(EdenInstall { play: Some(game.rom_id) });
    let _ = app.update(Message::EdenEvent(EdenEvent::Progress(Progress { step: 2, of: 2, percent: 45 })));
    assert_eq!(app.banner.as_deref(), Some("Installing Eden · 2 of 2 · 45%"));
    let _ = app.update(Message::EdenEvent(EdenEvent::Done(Ok(()))));
    assert!(app.eden_install.is_none());
    assert_eq!(app.playback.rom_id, Some(game.rom_id), "the game that asked for it");
    app.playback.rom_id = None;
    app.playback.handover = None;

    // With a command of the player's own for Switch, that one still starts them, and says so.
    app.settings.system_commands.insert("switch".into(), vec!["eden".into()]);
    app.eden_install = Some(EdenInstall { play: Some(game.rom_id) });
    let _ = app.update(Message::EdenEvent(EdenEvent::Done(Ok(()))));
    assert!(app.banner.as_deref().is_some_and(|b| b.contains("your own command")), "{:?}", app.banner);
    assert_eq!(app.playback.rom_id, None);

    // Failed: why.
    app.eden_install = Some(EdenInstall { play: None });
    let _ = app.update(Message::EdenEvent(EdenEvent::Done(Err(Stop::Failed("No remote refs found".into())))));
    assert_eq!(app.banner.as_deref(), Some("Eden could not be installed: No remote refs found"));

    // No Flatpak to put it in: said, with where to choose one instead.
    let _ = app.update(Message::EdenLooked(None, None));
    assert!(app.banner.as_deref().is_some_and(|b| b.contains("Flatpak")), "{:?}", app.banner);
}

#[test]
fn switch_s_emulator_in_settings_is_the_one_here_or_eden_to_install() {
    let mut app = paired_fixtures(12);
    // No Switch emulator in the test's home: RetroDECK is not offered for it, Eden is.
    let _ = app.pick_emulator_for("switch".into());
    let pick = app.pick.as_ref().unwrap();
    assert!(!pick.picker.rows.iter().any(|r| r.label.contains("RetroDeck")), "RetroDECK can't play Switch games");
    let Then::SystemEmulator { choices, .. } = &pick.then else { panic!("its emulator") };
    let install = choices.iter().position(|c| *c == EmulatorChoice::InstallEden).expect("Eden, to install");
    assert_eq!(pick.picker.rows[install].label, "Install Eden");
    let _ = app.update(Message::Picked(install));
    let pick = app.pick.as_ref().expect("the offer");
    assert!(matches!(pick.then, Then::Eden { play: None, .. }));
    assert!(!pick.picker.note.contains("starts once"), "no game asked");
    app.pick = None;

    // The list of systems says the same.
    assert_eq!(app.uses_shared("switch", "Uses the default emulator: RetroDECK"), "No Switch emulator yet: Eden can be installed");
    assert_eq!(app.uses_shared("psx", "Uses the default emulator: RetroDECK"), "Uses the default emulator: RetroDECK");
}

#[test]
fn pairing_offers_retrodeck_once_the_library_is_in() {
    let (mut app, _) = App::new(Some(12));
    let connection = Connection { host: "http://127.0.0.1:1".into(), token: "rmm_test".into(), insecure: false, token_id: None, token_name: None, device_id: None };
    let _ = app.update(Message::Paired(Ok(Box::new(connection))));
    assert!(app.offer_retrodeck, "to be offered once the library is in");
}

#[test]
fn retrodeck_s_install_shows_in_settings_and_its_setup_has_the_pad() {
    use crate::input::gamepad::Pad;
    use crate::emulators::retrodeck::{Event, Presence, Progress, Stop};
    let mut app = paired_fixtures(12);
    app.screen = Screen::Browsing(Route::Settings);
    app.retrodeck_setup = RetroDeckSetup::Installing(None);
    let _ = app.update(Message::RetroDeckEvent(Event::Progress(Progress { step: 2, of: 2, percent: 45 })));
    assert_eq!(app.retrodeck_progress().as_deref(), Some("RetroDECK · installing 2 of 2 · 45%"));
    let _ = app.view();

    // Its row stops it — asked first, since a press there is easily one too many.
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::Launcher)));
    assert_eq!(app.pick.as_ref().unwrap().picker.title, "Stop installing RetroDECK?");
    app.pick = None;

    // Open for its setup: the pad is RetroDECK's.
    let _ = app.update(Message::RetroDeckEvent(Event::SettingUp));
    let _ = app.update(Message::Pad(Pad::Select));
    assert!(matches!(app.screen, Screen::Browsing(Route::Settings)), "Select would have opened Downloads");

    // Set up: games start through it, and ES-DE's hooks are offered next.
    let _ = app.update(Message::RetroDeckEvent(Event::Done(Ok(Presence::Ready))));
    assert!(app.retrodeck);
    assert_eq!(app.retrodeck_setup, RetroDeckSetup::Idle);
    assert!(matches!(app.pick.as_ref().map(|p| &p.then), Some(Then::EsDeHooks)));
    app.pick = None;

    // Stopped part way: said, and back to where it was.
    app.retrodeck_setup = RetroDeckSetup::Installing(None);
    let _ = app.update(Message::RetroDeckEvent(Event::Done(Err(Stop::Cancelled))));
    assert_eq!(app.retrodeck_setup, RetroDeckSetup::Idle);
    assert!(app.banner.as_deref().is_some_and(|b| b.contains("stopped")), "{:?}", app.banner);
}

#[test]
fn state_pictures_are_offered_once_and_a_no_is_remembered() {
    use crate::sync::retroarch::StatePictures;
    let off = || Ok(StatePictures { on: false, off_in: Vec::new() });
    let mut app = paired_fixtures(12);

    // A game's sync sent a state up without a picture: offered, once this session.
    let session = crate::launch::Session {
        exit: crate::launch::Exit { success: true, code: Some(0), last_line: None },
        played_at: None,
        notes: Vec::new(),
        report: Some(Box::new(crate::sync::Report { pictureless: 1, ..Default::default() })),
    };
    let game = app.library.all_games()[0].rom_id;
    app.playback.rom_id = Some(game);
    let _ = app.update(Message::LaunchEvent(crate::launch::Event::Ended(game, Ok(session))));
    assert!(app.settings_page.state_pictures_offered, "a sync without a picture asks where they stand");
    let _ = app.update(Message::StatePicturesFound(off()));
    let pick = app.pick.as_ref().expect("the offer");
    assert_eq!(pick.picker.title, "Keep a picture with each save state?");
    assert!(pick.picker.note.contains("next time they're saved"), "{}", pick.picker.note);

    // No: remembered, and not asked again — the Settings row still turns them on.
    let _ = app.update(Message::Picked(1));
    assert!(app.settings.state_pictures_declined);
    app.settings_page.state_pictures_offered = false;
    let _ = app.offer_state_pictures();
    assert!(!app.settings_page.state_pictures_offered, "declined for good");

    // Already on: nothing to offer.
    let mut app = paired_fixtures(12);
    let _ = app.update(Message::StatePicturesFound(Ok(StatePictures { on: true, off_in: Vec::new() })));
    assert!(app.pick.is_none());
}

#[test]
fn the_state_pictures_row_turns_them_on_or_names_the_override_that_turns_them_off() {
    use crate::sync::retroarch::StatePictures;
    let mut app = paired_fixtures(12);
    app.screen = Screen::Browsing(Route::Settings);
    app.settings_page.state_pictures = Some(Ok(StatePictures { on: false, off_in: Vec::new() }));
    let _ = app.view();
    assert!(app.update(Message::SettingsClicked(settings_row(SettingRow::StatePictures))).units() > 0, "turning them on is under way");

    let override_file = std::path::PathBuf::from("/ra/config/Snes9x/Golden Tactics (USA).cfg");
    let _ = app.update(Message::StatePicturesChanged(Ok(()), Ok(StatePictures { on: true, off_in: vec![override_file.clone()] })));
    assert!(app.banner.as_deref().is_some_and(|b| b.contains("Golden Tactics (USA).cfg")), "{:?}", app.banner);
    let _ = app.view();

    // Refused while RetroArch runs: said, and still off.
    let _ = app.update(Message::StatePicturesChanged(Err("RetroArch is running".into()), Ok(StatePictures { on: false, off_in: Vec::new() })));
    assert!(app.banner.as_deref().is_some_and(|b| b.contains("left off: RetroArch is running")), "{:?}", app.banner);
}
