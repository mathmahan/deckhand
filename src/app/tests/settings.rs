//! The Settings page, its fields and its pickers.

use super::*;

#[test]
fn the_settings_page_builds_whatever_it_has_to_report() {
    let (mut app, _) = App::new(Some(60));
    let _ = app.update(Message::TabSelected(Tab::Settings));
    assert!(matches!(app.screen, Screen::Browsing(Route::Settings)));

    // Unpaired, untested, still measuring — the page as it first opens in fixture mode.
    app.settings.connection = None;
    let _ = app.view();

    // Paired over plaintext, with every connection-test outcome and a measured cache.
    app.settings.connection = Some(Connection {
        host: "http://romm.lan".into(),
        token: "rmm_test".into(),
        insecure: false,
        token_id: Some(7),
        token_name: Some("Steam Deck".into()),
        device_id: None,
    });
    app.settings_page.image_cache_bytes = Some(412 * 1024 * 1024);
    for check in [
        Check::Testing,
        Check::Reachable("mattias".into()),
        Check::Failed("Could not reach the server.".into()),
    ] {
        app.settings_page.connection_check = check;
        let _ = app.view();
    }

    // Every state the Saves section can be in, including a run that failed on one save.
    for (config, folder) in [
        (Some("/home/deck/retrodeck/retroarch.cfg".into()), Ok("/home/deck/retrodeck/saves".into())),
        (None, Err("No RetroArch install found.".into())),
    ] {
        app.settings_page.retroarch_found = Some(config);
        app.settings_page.save_folder = Some(folder);
        let _ = app.view();
    }
    let report = crate::sync::Report {
        in_sync: 4,
        failed: vec!["Golden Tactics (USA).srm: RomM refused it (HTTP 404)".into()],
        ..Default::default()
    };
    for state in [
        SaveSync::Running,
        SaveSync::Done(Box::new(report)),
        SaveSync::Done(Default::default()),
        SaveSync::Failed("Could not read the saves on RomM.".into()),
    ] {
        app.sync.status = state;
        let _ = app.view();
    }
}

#[test]
fn settings_shows_a_section_at_a_time_walked_with_the_triggers() {
    use crate::ui::settings::{Row, Section};
    let (mut app, _) = App::new(Some(60));
    app.banner = None;
    let _ = app.update(Message::TabSelected(Tab::Settings));
    assert_eq!(app.settings_page.focus.section(), Section::Server);
    let _ = app.view();

    // Down stops at the section's last row: the next section is the triggers'.
    for _ in 0..10 {
        let _ = app.update(Message::Nav(Direction::Down));
    }
    assert_eq!(app.settings_page.focus.row(), Row::SignOut);
    let _ = app.update(Message::CycleSystem(1));
    assert_eq!((app.settings_page.focus.section(), app.settings_page.focus.row()), (Section::Playing, Row::Launcher), "R2: the next section, at its top");
    let _ = app.update(Message::CycleSystem(-1));
    assert_eq!(app.settings_page.focus.row(), Row::ServerAddress);

    // A click on the strip shows a section too; Up off its first row is Up into the bar.
    let _ = app.update(Message::SettingsSection(Section::Storage));
    assert_eq!(app.settings_page.focus.row(), Row::RomsFolder);
    let _ = app.view();
    let _ = app.update(Message::Nav(Direction::Up));
    assert_eq!(app.chrome, Some(Chrome::Tabs));
}

#[test]
fn a_field_takes_keys_the_pad_and_a_paste_and_is_cancelled_or_saved() {
    use crate::input::gamepad::Pad;
    let (mut app, _) = App::new(Some(0));
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.type_launch_command();
    assert_eq!(app.entry.as_ref().unwrap().entry.text, "", "RetroDECK, so empty");

    // A keyboard types, the pad presses keys, and neither reaches the page underneath.
    let _ = app.update(Message::KeyChar("ab[".into(), false));
    let _ = app.update(Message::KeyChar(crate::pages::search::BACKSPACE.to_string(), false));
    let _ = app.update(Message::CycleTab(1));
    assert!(matches!(app.screen, Screen::Browsing(Route::Settings)), "Tab does not leave the field");
    let _ = app.update(Message::Pad(Pad::Nav(Direction::Up)));
    let _ = app.update(Message::Pad(Pad::Confirm));
    assert_eq!(app.entry.as_ref().unwrap().entry.text, "ab/", "the key above Save");
    let _ = app.update(Message::Pad(Pad::Erase));
    let _ = app.update(Message::Pasted(Some(" cd\n".into())));
    let _ = app.view();
    let _ = app.update(Message::Activate);
    assert!(app.entry.is_none());
    assert_eq!(app.settings.launch_command, Some(vec!["abcd".to_string()]));

    // Cancelled, nothing changes; saved empty, the setting goes.
    let _ = app.type_launch_command();
    assert_eq!(app.entry.as_ref().unwrap().entry.text, "abcd", "opens on what is set");
    let _ = app.update(Message::KeyChar("zz".into(), false));
    let _ = app.update(Message::Pad(Pad::Back));
    assert_eq!(app.settings.launch_command, Some(vec!["abcd".to_string()]));
    let _ = app.type_launch_command();
    for _ in 0..4 {
        let _ = app.update(Message::Pad(Pad::Erase));
    }
    let _ = app.update(Message::Pad(Pad::Start));
    assert_eq!(app.settings.launch_command, None);
}

#[test]
fn a_launch_command_is_typed_in_and_a_broken_one_stays_open_saying_why() {
    let (mut app, _) = App::new(Some(0));
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::Launcher)));
    assert_eq!(app.pick.as_ref().unwrap().picker.cursor, 0, "on RetroDECK, the one in use");
    let _ = app.update(Message::Picked(1));
    assert!(app.entry.is_some(), "a command of one's own is typed");

    let _ = app.update(Message::KeyChar("retroarch -L '/my cores/snes9x.so".into(), false));
    let _ = app.update(Message::Activate);
    let open = &app.entry.as_ref().expect("still open").entry;
    assert!(open.error.as_deref().unwrap().contains("never closed"), "{:?}", open.error);
    let _ = app.update(Message::KeyChar("' {rom}".into(), false));
    let _ = app.update(Message::Activate);
    assert!(app.entry.is_none());
    let words = ["retroarch", "-L", "/my cores/snes9x.so", "{rom}"].map(String::from).to_vec();
    assert_eq!(app.settings.launch_command.as_ref(), Some(&words));
    let _ = app.view();

    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::Launcher)));
    assert_eq!(app.pick.as_ref().unwrap().picker.cursor, 1, "on the command in use");
    let _ = app.update(Message::Picked(0));
    assert_eq!(app.settings.launch_command, None, "back to RetroDECK");
}

#[test]
fn a_system_gets_an_emulator_of_its_own_walked_to_typed_or_given_back() {
    let (mut app, _) = App::new(Some(60));
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::SystemEmulators)));
    let Some(PendingPick { then: Then::SystemEmulators { systems }, .. }) = &app.pick else { panic!("the systems") };
    let psx = systems.iter().position(|s| s == "psx").expect("the library's PlayStation");
    assert_eq!(app.pick.as_ref().unwrap().picker.rows[psx].label, "PlayStation");
    let _ = app.update(Message::Picked(psx));
    let Some(PendingPick { then: Then::SystemEmulator { system, choices }, .. }) = &app.pick else { panic!("its emulator") };
    assert_eq!(system, "psx");
    assert!(matches!(choices[0], EmulatorChoice::Pick(_)), "walking to the file comes first");

    // Walked to: the options ES-DE starts it with, offered to check, then kept.
    let dir = crate::config::test_root().join("emulators");
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join(if cfg!(windows) { "duckstation-qt.exe" } else { "duckstation-qt" });
    std::fs::write(&program, "").unwrap();
    // Written as any download is, unable to run until it is made so.
    folders::make_runnable(&program).unwrap();
    app.pick = None;
    let _ = app.browse(Browsing::Emulator("psx".into()), dir, None);
    let at = app.pick.as_ref().unwrap().picker.rows.iter().position(|r| r.label.starts_with("duckstation-qt")).expect("a program to pick");
    let _ = app.update(Message::Picked(at));
    let words = vec![program.display().to_string(), "-batch".into(), "{rom}".into()];
    assert_eq!(app.entry.as_ref().expect("the command, to check").entry.text, crate::emulators::join_command(&words));
    let _ = app.update(Message::Activate);
    assert_eq!(app.settings.system_commands.get("psx"), Some(&words));
    assert!(app.banner.as_deref().unwrap().starts_with("PlayStation games now start with:"));
    let _ = app.view();

    // Typed instead, and given back.
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::SystemEmulators)));
    let _ = app.update(Message::Picked(psx));
    let choices = match &app.pick.as_ref().unwrap().then {
        Then::SystemEmulator { choices, .. } => choices.clone(),
        _ => panic!(),
    };
    let typed = choices.iter().position(|c| *c == EmulatorChoice::Type).unwrap();
    let _ = app.update(Message::Picked(typed));
    assert_eq!(app.entry.as_ref().unwrap().entry.text, crate::emulators::join_command(&words), "starts from the one in use");
    let shared = choices.iter().position(|c| *c == EmulatorChoice::Shared).unwrap();
    app.entry = None;
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::SystemEmulators)));
    let _ = app.update(Message::Picked(psx));
    let _ = app.update(Message::Picked(shared));
    assert!(app.settings.system_commands.is_empty(), "back to the default emulator");
}

#[test]
fn downloads_can_go_to_any_folder_walked_to() {
    let root = std::env::temp_dir().join(format!("deckhand-walk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("games/roms")).unwrap();
    let (mut app, _) = App::new(Some(0));
    app.settings.roms_dir = Some(root.join("games"));
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::RomsFolder)));
    let rows = &app.pick.as_ref().unwrap().picker.rows;
    assert_eq!(rows.last().unwrap().label, "Another folder…");
    let _ = app.update(Message::Picked(rows.len() - 1));

    let labels = |app: &App| app.pick.as_ref().unwrap().picker.rows.iter().map(|r| r.label.clone()).collect::<Vec<_>>();
    assert_eq!(labels(&app), ["Use this folder", "Up", "roms/"], "starting in the folder in use");
    let _ = app.update(Message::Picked(2));
    assert_eq!(labels(&app), ["Use this folder", "Up"]);
    let _ = app.update(Message::Picked(1));
    assert_eq!(app.pick.as_ref().unwrap().picker.cursor, 2, "Up lands on the folder it came out of");
    let _ = app.update(Message::Picked(2));
    let _ = app.update(Message::Picked(0));
    assert!(app.pick.is_none());
    // What making the folder answers.
    let _ = app.update(Message::LocationSet(Ok(root.join("games/roms"))));
    assert_eq!(app.settings.roms_dir, Some(root.join("games/roms")));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_retroarch_config_is_walked_to_and_read_before_it_is_kept() {
    let root = std::env::temp_dir().join(format!("deckhand-ra-walk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("ra")).unwrap();
    std::fs::write(root.join("ra/retroarch.cfg"), format!("savefile_directory = \"{}\"\n", root.join("saves").display())).unwrap();
    std::fs::write(root.join("ra/binary.cfg"), [0xffu8, 0xfe, 0x00]).unwrap();
    let (mut app, _) = App::new(Some(0));
    app.settings.retroarch_config = Some(root.join("ra/missing.cfg"));
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::RetroArchConfig)));
    let rows = &app.pick.as_ref().unwrap().picker.rows;
    assert_eq!(rows[0].label, "Find it automatically");
    assert_eq!(rows.last().unwrap().label, "Another file…");
    assert!(rows.iter().any(|r| r.mark.is_some() && r.detail.ends_with("missing.cfg")), "the one set now is offered, marked");

    // Walked to from the folder the one set now is in.
    let _ = app.update(Message::Picked(rows.len() - 1));
    let labels: Vec<String> = app.pick.as_ref().unwrap().picker.rows.iter().map(|r| r.label.clone()).collect();
    assert_eq!(labels, ["Up", "binary.cfg", "retroarch.cfg"]);
    let _ = app.update(Message::Picked(1));
    assert!(app.banner.as_deref().unwrap().contains("can't be used"), "{:?}", app.banner);
    assert_eq!(app.settings.retroarch_config, Some(root.join("ra/missing.cfg")), "not kept");

    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::RetroArchConfig)));
    let last = app.pick.as_ref().unwrap().picker.rows.len() - 1;
    let _ = app.update(Message::Picked(last));
    let _ = app.update(Message::Picked(2));
    assert_eq!(app.settings.retroarch_config, Some(root.join("ra/retroarch.cfg")));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::RetroArchConfig)));
    let _ = app.update(Message::Picked(0));
    assert_eq!(app.settings.retroarch_config, None, "back to finding it");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn arrows_walk_the_settings_rows_and_step_the_one_under_the_cursor() {
    let (mut app, _) = App::new(Some(60));
    app.settings.grid_density = 0;
    let _ = app.update(Message::TabSelected(Tab::Settings));
    assert_eq!(app.settings_page.focus.row(), SettingRow::ServerAddress, "opens on the first row");

    // `]` jumps a section at a time — past Server, Playing and Saves — to Display; Down lands on
    // grid density.
    for _ in 0..3 {
        let _ = app.update(Message::CycleSystem(1));
    }
    let _ = app.update(Message::Nav(Direction::Down));
    assert_eq!(app.settings_page.focus.row(), SettingRow::GridDensity);

    let _ = app.update(Message::Nav(Direction::Right));
    assert_eq!(app.settings.grid_density, 1, "Right steps to More");
    for _ in 0..5 {
        let _ = app.update(Message::Nav(Direction::Right));
    }
    assert_eq!(app.settings.grid_density, 2, "and stops at Most rather than wrapping");
    let _ = app.update(Message::Activate);
    assert_eq!(app.settings.grid_density, -1, "Confirm cycles, so it does wrap");
    let _ = app.view();

    // Left/Right on a row with nothing to step is a no-op, not a cursor move.
    let _ = app.update(Message::CycleSystem(1));
    assert_eq!(app.settings_page.focus.row(), SettingRow::RomsFolder, "the first row of Storage");
    let _ = app.update(Message::Nav(Direction::Left));
    assert_eq!(app.settings_page.focus.row(), SettingRow::RomsFolder);
}
