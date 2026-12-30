//! New versions of Deckhand.

use super::*;

#[test]
fn new_versions_are_looked_for_with_no_token_and_the_updates_row_asks_again() {
    use crate::release::Status;
    let (mut app, _) = App::new(Some(0));
    assert_eq!(app.updates.status, Status::Unasked);
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.view();
    assert_eq!(app.update(Message::CheckRelease).units(), 1, "asked");
    assert_eq!(app.updates.status, Status::Checking);

    // The Updates row asks again after a failed ask, and before any.
    let _ = app.update(Message::ReleaseChecked(Err("could not reach api.github.com".into())));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::Updates)));
    assert!(app.entry.is_none());
    assert_eq!(app.updates.status, Status::Checking);
    app.updates.status = Status::Unasked;
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::Updates)));
    assert_eq!(app.updates.status, Status::Checking);
    let _ = app.view();
}

#[test]
fn a_new_version_is_announced_once_and_stays_offered_through_a_failed_ask() {
    use crate::release::Status;
    let (mut app, _) = App::new(Some(0));
    app.banner = None;

    let _ = app.update(Message::ReleaseChecked(Ok(release("99.0.0"))));
    assert!(matches!(&app.updates.status, Status::Out(r) if r.version == "99.0.0"));
    let banner = app.banner.take().expect("announced");
    assert!(banner.contains("99.0.0") && banner.contains("/releases"), "not an AppImage, so where to get it: {banner}");

    // Six hours on: still offered while it is asked again, not announced a second time, and
    // still offered when the asking fails.
    let _ = app.update(Message::CheckRelease);
    assert!(matches!(app.updates.status, Status::Out(_)));
    let _ = app.update(Message::ReleaseChecked(Ok(release("99.0.0"))));
    let _ = app.update(Message::ReleaseChecked(Err("could not reach repo.example".into())));
    assert!(matches!(&app.updates.status, Status::Out(r) if r.version == "99.0.0"));
    assert_eq!(app.banner, None);

    // Not an AppImage, so pressing the row says where to get it rather than installing.
    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::Updates)));
    assert!(matches!(app.updates.status, Status::Out(_)));
    assert!(app.banner.as_deref().unwrap().contains("updated by hand"), "{:?}", app.banner);
    let _ = app.view();

    let _ = app.update(Message::ReleaseChecked(Ok(release("0.0.1"))));
    assert_eq!(app.updates.status, Status::Current, "an older release is no news");
}

#[test]
fn an_install_reports_its_progress_and_a_restart_waits_for_the_game_being_played() {
    use crate::release::{Event, Status};
    let (mut app, _) = App::new(Some(60));
    app.banner = None;
    app.updates.appimage = Some("/nowhere/Deckhand.AppImage".into());
    let _ = app.update(Message::ReleaseChecked(Ok(release("99.0.0"))));
    assert!(app.banner.as_deref().unwrap().contains("Settings ▸ About ▸ Updates installs it"), "{:?}", app.banner);

    let _ = app.update(Message::TabSelected(Tab::Settings));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::Updates)));
    assert!(matches!(app.updates.status, Status::Installing(_, f) if f == 0.0));
    let _ = app.update(Message::ReleaseChecked(Ok(release("99.0.0"))));
    assert!(matches!(app.updates.status, Status::Installing(..)), "an answer in flight does not undo it");
    let _ = app.update(Message::ReleaseEvent(Event::Progress(0.5)));
    assert!(matches!(app.updates.status, Status::Installing(_, f) if f == 0.5));
    let _ = app.view();

    let _ = app.update(Message::ReleaseEvent(Event::Done(Err("the download answered 404".into()))));
    assert!(matches!(&app.updates.status, Status::Failed(why, Some(_)) if why.contains("404")));
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::Updates)));
    assert!(matches!(app.updates.status, Status::Installing(..)), "a retry installs again");
    let _ = app.update(Message::ReleaseEvent(Event::Done(Ok(()))));
    assert!(matches!(&app.updates.status, Status::Installed(r) if r.version == "99.0.0"));
    assert!(app.banner.as_deref().unwrap().contains("in place"), "{:?}", app.banner);

    // A game being played would lose its save sync to a restart.
    let rom_id = app.library.all_games()[0].rom_id;
    app.playback.rom_id = Some(rom_id);
    let _ = app.update(Message::SettingsClicked(settings_row(SettingRow::Updates)));
    assert!(app.banner.as_deref().unwrap().contains("still running"), "{:?}", app.banner);
    assert!(matches!(app.updates.status, Status::Installed(_)));
}
