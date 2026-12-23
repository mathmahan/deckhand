//! Pairing with RomM.

use super::*;

#[test]
fn the_login_screen_is_walked_and_typed_into_with_the_pad_alone() {
    use crate::input::gamepad::Pad;
    use crate::ui::login::Row;
    let (mut app, _) = App::new(Some(0));
    app.screen = Screen::Login(LoginState::new("https://".into()));
    let focus = |app: &App| match &app.screen {
        Screen::Login(state) => state.focus,
        _ => panic!("left the login screen"),
    };
    assert_eq!(focus(&app), Row::Server);

    // A on the address opens the on-screen keyboard; what it saves lands in the field, and the
    // cursor moves on to the QR button.
    let _ = app.update(Message::Pad(Pad::Confirm));
    assert!(app.entry.is_some());
    let _ = app.update(Message::KeyChar("romm.lan".into(), false));
    let _ = app.update(Message::Pad(Pad::Start));
    let Screen::Login(state) = &app.screen else { panic!() };
    assert_eq!(state.url, "https://romm.lan");
    assert_eq!(state.focus, Row::Qr);

    // The QR button asks RomM; a code shown waits on the phone, and B gives it up.
    assert!(app.update(Message::Pad(Pad::Confirm)).units() > 0, "asks RomM for a code");
    let generation = match &app.screen { Screen::Login(state) => state.qr_generation, _ => 0 };
    let pairing = crate::qr_pairing::start_for_test("https://romm.lan");
    assert!(app.update(Message::QrStarted(generation, Ok(pairing))).units() > 0, "and starts asking whether it is approved");
    let _ = app.view();
    let _ = app.update(Message::Pad(Pad::Back));
    let Screen::Login(state) = &app.screen else { panic!() };
    assert!(state.qr.is_none());
    let stale = state.qr_generation;
    assert_eq!(app.update(Message::QrPolled(stale - 1, crate::qr_pairing::Poll::Waiting)).units(), 0, "an answer to a request given up is dropped");

    // Down to the code, typed with the pad too.
    let _ = app.update(Message::Pad(Pad::Nav(Direction::Down)));
    assert_eq!(focus(&app), Row::Code);
    let _ = app.update(Message::Pad(Pad::Confirm));
    let _ = app.update(Message::KeyChar("abcdefgh".into(), false));
    let _ = app.update(Message::Pad(Pad::Start));
    let Screen::Login(state) = &app.screen else { panic!() };
    assert_eq!(state.code, "ABCDEFGH");
    assert_eq!(state.focus, Row::Connect);
    assert!(state.complete());
}

#[test]
fn an_approved_qr_code_pairs_with_the_device_it_was_approved_as() {
    let (mut app, _) = App::new(Some(0));
    app.writes_settings = false;
    app.screen = Screen::Login(LoginState::new("https://romm.lan".into()));
    let _ = app.update(Message::StartQr);
    let generation = match &app.screen { Screen::Login(state) => state.qr_generation, _ => 0 };
    let _ = app.update(Message::QrStarted(generation, Ok(crate::qr_pairing::start_for_test("https://romm.lan"))));
    let connection = Connection {
        host: "https://romm.lan".into(),
        token: "rmm_approved".into(),
        insecure: false,
        token_id: None,
        token_name: Some("Deckhand".into()),
        device_id: Some("dev-9".into()),
    };
    let _ = app.update(Message::QrPolled(generation, crate::qr_pairing::Poll::Approved(Box::new(connection))));
    assert!(matches!(app.screen, Screen::Loading { .. }), "on to loading the library");
    assert_eq!(app.settings.connection.as_ref().and_then(|c| c.device_id.as_deref()), Some("dev-9"));
}

#[test]
fn a_typed_pairing_code_is_capped_and_uppercased() {
    let (mut app, _) = App::new(Some(0));
    app.screen = Screen::Login(LoginState::new("https://romm.local".into()));
    let _ = app.update(Message::CodeChanged("abcd-efgh".into()));
    let Screen::Login(state) = &app.screen else { panic!("still on login") };
    assert_eq!(state.code, "ABCD-EFGH");
    assert!(state.complete(), "a grouped code of the right length is ready to send");

    // One character too many is refused rather than silently truncated mid-entry.
    let _ = app.update(Message::CodeChanged("ABCD-EFGHI".into()));
    let Screen::Login(state) = &app.screen else { panic!("still on login") };
    assert_eq!(state.code, "ABCD-EFGH", "the extra character is not accepted");
}
