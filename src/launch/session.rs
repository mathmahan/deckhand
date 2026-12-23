//! What RomM hears of a game being played: that it is running, and the time played once it closes.

use std::time::{Duration, SystemTime};

use super::Context;
use crate::romm::HEARTBEAT_LASTS;
use crate::romm::models::PlaySession;
use crate::sync;

/// How often RomM hears that a game is still running: a third of [`HEARTBEAT_LASTS`], so one lost on
/// the way does not show the game as stopped.
const HEARTBEAT: Duration = Duration::from_secs(HEARTBEAT_LASTS.as_secs() / 3);

/// Await `game` while telling RomM, every [`HEARTBEAT`], that this device is playing `rom_id`, so its
/// web app shows the game as being played here — and, once it ends, that it has stopped. `held`, the
/// game's marker, is touched every [`crate::launch::playing::TICK`] meanwhile, RomM or not.
///
/// Best effort, like every step around a game. A RomM that has no such thing (before 5.4), does not
/// know this device or does not let it say so is not asked again this session; any other failure is
/// one heartbeat missed, and the next goes as usual.
pub(super) async fn while_playing<T>(ctx: &Context, rom_id: i64, held: Option<&crate::launch::playing::Held>, game: impl Future<Output = T>) -> T {
    // Each of these runs until the game ends, so each ends in waiting forever. That wait is the
    // block's last word rather than something returned: `return` of a wait that never finishes is
    // dead code, and Rust 1.100 says so.
    let ticks = async {
        if let Some(held) = held {
            loop {
                tokio::time::sleep(crate::launch::playing::TICK).await;
                held.touch();
            }
        }
        std::future::pending::<std::convert::Infallible>().await
    };
    let Some((conn, device)) = ctx.connection.as_ref().and_then(|c| Some((c, c.device_id.as_deref()?))) else {
        return tokio::select! {
            out = game => out,
            never = ticks => match never {},
        };
    };
    let beats = async {
        loop {
            if let Err(e) = ctx.client.heartbeat(conn, device, rom_id).await
                && matches!(e.status, 401 | 403 | 404 | 405 | 422)
            {
                break;
            }
            tokio::time::sleep(HEARTBEAT).await;
        }
        std::future::pending::<std::convert::Infallible>().await
    };
    let out = tokio::select! {
        out = game => out,
        never = beats => match never {},
        never = ticks => match never {},
    };
    let _ = ctx.client.clear_heartbeat(conn, device).await;
    out
}

/// A session shorter than this is a game that crashed on boot or was closed from its menu, not play.
pub const MIN_SESSION: Duration = Duration::from_secs(20);

/// The time between `start` and `end` as a play session of `rom_id`, if it was long enough to be one.
pub fn play_session(rom_id: i64, start: SystemTime, end: SystemTime) -> Option<PlaySession> {
    let duration = end.duration_since(start).unwrap_or_default();
    (duration >= MIN_SESSION).then(|| PlaySession {
        rom_id: Some(rom_id),
        save_slot: Some(sync::threads::AUTOSAVE.into()),
        start_time: crate::timestamps::format_timestamp(start),
        end_time: crate::timestamps::format_timestamp(end),
        duration_ms: duration.as_millis() as u64,
    })
}

/// Make sure RomM has the session, answering when it ended if it counted as play, and whether it is
/// still owed to RomM — which could not be reached, so the session waits in its marker for next time.
///
/// It goes on its own: a save goes up as a moment of the game's playthrough now, which opens no
/// RomM sync session for a play session to close with. RomM is what keeps `last_played`, which
/// orders *Continue playing* on every device, and the playtime. Whether or not RomM took it, the answer is still the end time: the game was
/// played here, and Home should say so now rather than after the next library sync.
pub(super) async fn record_session(ctx: &Context, play: Option<PlaySession>, notes: &mut Vec<String>) -> (Option<String>, bool) {
    let Some(play) = play else { return (None, false) };
    let mut owed = false;
    if let Some(conn) = &ctx.connection
        && let Err(e) = ctx.client.post_play_session(conn, &play).await
    {
        notes.push(format!("playtime not recorded on RomM yet: {e}"));
        owed = true;
    }
    (Some(play.end_time), owed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::config::Connection;
    use crate::romm::RommClient;

    #[tokio::test]
    async fn a_session_long_enough_to_be_play_is_posted_and_a_short_one_is_not() {
        let (host, requests) = crate::testing::stub_server::start_recording(vec![("POST /api/play-sessions", 200, "{}".into())]).await;
        let ctx = Context {
            client: RommClient::new().unwrap(),
            connection: Some(Connection { host, token: "t".into(), insecure: false, token_id: None, token_name: None, device_id: None }),
            retroarch_config: None,
            store: PathBuf::new(),
        };
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_782_900_000);
        let mut notes = Vec::new();
        let short = play_session(1, start, start + Duration::from_secs(5));
        assert_eq!(short, None, "a crash on boot is not play");
        assert_eq!(record_session(&ctx, short, &mut notes).await, (None, false));
        assert!(requests.lock().unwrap().is_empty());

        let long = play_session(1, start, start + Duration::from_secs(600));
        assert_eq!(long.as_ref().map(|p| (p.duration_ms, p.save_slot.as_deref())), Some((600_000, Some("autosave"))));
        let (ended, owed) = record_session(&ctx, long.clone(), &mut notes).await;
        assert_eq!(ended.as_deref(), Some("2026-07-01T10:10:00Z"));
        assert!(!owed);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(requests.lock().unwrap().len(), 1);

        // RomM out of reach as the game closes: still owed, so its marker stays for the next time.
        let refusing = crate::testing::stub_server::start(vec![("POST /api/play-sessions", 503, "{}".into())]).await;
        let ctx = Context { connection: ctx.connection.map(|c| Connection { host: refusing, ..c }), ..ctx };
        let (ended, owed) = record_session(&ctx, long, &mut notes).await;
        assert!(ended.is_some() && owed);
        assert!(notes.iter().any(|n| n.starts_with("playtime not recorded on RomM yet")), "{notes:?}");
    }

    #[tokio::test]
    async fn romm_hears_a_game_is_being_played_until_it_ends() {
        let (host, requests) = crate::testing::stub_server::start_recording(vec![
            ("POST /api/activity/heartbeat", 200, "{}".into()),
            ("DELETE /api/activity/heartbeat", 204, String::new()),
        ])
        .await;
        let device = |id: Option<&str>| Context {
            client: RommClient::new().unwrap(),
            connection: Some(Connection { host: host.clone(), token: "t".into(), insecure: false, token_id: None, token_name: None, device_id: id.map(str::to_string) }),
            retroarch_config: None,
            store: PathBuf::new(),
        };
        let game = tokio::time::sleep(Duration::from_millis(300));
        while_playing(&device(Some("deck-1")), 42, None, game).await;
        let lines = requests.lock().unwrap().clone();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].starts_with("POST /api/activity/heartbeat"));
        assert!(lines[1].starts_with("DELETE /api/activity/heartbeat?device_id=deck-1"));

        // Not yet a device RomM knows: nobody to say it of.
        requests.lock().unwrap().clear();
        assert_eq!(while_playing(&device(None), 42, None, async { 7 }).await, 7);
        assert!(requests.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_romm_without_activity_is_not_asked_again_while_the_game_runs() {
        let (host, requests) = crate::testing::stub_server::start_recording(vec![]).await;
        let ctx = Context {
            client: RommClient::new().unwrap(),
            connection: Some(Connection { host, token: "t".into(), insecure: false, token_id: None, token_name: None, device_id: Some("d".into()) }),
            retroarch_config: None,
            store: PathBuf::new(),
        };
        let finished = while_playing(&ctx, 42, None, async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            "exit"
        });
        assert_eq!(finished.await, "exit", "the game's own answer, whatever RomM said");
        let beats = requests.lock().unwrap().iter().filter(|l| l.starts_with("POST")).count();
        assert_eq!(beats, 1);
    }
}
