//! A game's process: started, waited on, and asked to close.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// How a game's process ended.
#[derive(Debug, Clone)]
pub struct Exit {
    pub success: bool,
    pub code: Option<i32>,
    /// The last thing it printed, for a launch that failed — usually the reason.
    pub last_line: Option<String>,
}

/// Step 3: run `command` and wait for it. Blocking — the caller puts it on a thread of its own.
///
/// Both outputs are drained as they come, because a child whose pipe fills stops, and only the last
/// line of each is kept: an emulator can print every frame for hours. Stderr's wins, since that is
/// where a launcher says why it gave up.
pub fn run(command: &[String], pid: &AtomicU32) -> Result<Exit, String> {
    let (program, args) = command.split_first().ok_or("the launch command is empty")?;
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start {program}: {e}"))?;
    pid.store(child.id(), Ordering::Relaxed);
    let stdout = child.stdout.take().map(last_line);
    let stderr = child.stderr.take().map(last_line);
    let status = child.wait().map_err(|e| format!("lost track of {program}: {e}"))?;
    let joined = |reader: Option<std::thread::JoinHandle<Option<String>>>| reader.and_then(|r| r.join().ok().flatten());
    let (stderr, stdout) = (joined(stderr), joined(stdout));
    Ok(Exit { success: status.success(), code: status.code(), last_line: stderr.or(stdout) })
}

/// Read `pipe` to the end on a thread of its own, keeping its last non-blank line.
fn last_line(pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<Option<String>> {
    std::thread::spawn(move || {
        use std::io::BufRead;
        let mut last = None;
        for line in std::io::BufReader::new(pipe).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line).trim().to_string();
            if !line.is_empty() {
                last = Some(line);
            }
        }
        last
    })
}

/// A request for a running game to close, from whatever started it: a signal to `deckhand play`
/// (Steam's *Exit game*), or the window being asked to close. A clone is the same request.
#[derive(Debug, Clone)]
pub struct Stop(Arc<tokio::sync::watch::Sender<bool>>);

impl Default for Stop {
    fn default() -> Self {
        Stop(Arc::new(tokio::sync::watch::channel(false).0))
    }
}

impl Stop {
    pub fn ask(&self) {
        self.0.send_replace(true);
    }

    pub fn asked(&self) -> bool {
        *self.0.borrow()
    }

    async fn wait(&self) {
        let _ = self.0.subscribe().wait_for(|asked| *asked).await;
    }
}

/// Every SIGTERM, SIGHUP and SIGINT this process gets from the first poll on: how Steam's *Exit game*,
/// the session ending or a terminal's Ctrl+C asks it to stop. Listening replaces dying on the spot,
/// so whoever listens decides what stopping means.
pub fn stop_signals() -> impl futures::Stream<Item = ()> {
    use futures::StreamExt;
    // Set up on the first poll, which is inside the runtime the listeners need.
    futures::stream::once(async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let kinds = [SignalKind::terminate(), SignalKind::hangup(), SignalKind::interrupt()];
            let each = kinds
                .into_iter()
                .filter_map(|kind| signal(kind).ok())
                .map(|mut listener| futures::stream::poll_fn(move |cx| listener.poll_recv(cx)).boxed());
            futures::stream::select_all(each).boxed()
        }
        #[cfg(not(unix))]
        futures::stream::pending::<()>().boxed()
    })
    .flatten()
}

/// How long a game asked to stop is given to close: an emulator writing its saves as it quits takes
/// a moment, and whoever asked will not wait for ever. Past it, its closing is left to its marker.
pub(super) const GRACE: Duration = Duration::from_secs(10);

/// How often a running game's processes are looked over, so a request to stop can still find them
/// once the process Deckhand started has gone — see [`crate::processes`].
const LOOK_OVER: Duration = Duration::from_secs(2);

/// `game` to its end — unless `stop` is asked while it runs. Then every process of the game is asked
/// to close (`pid`, the one Deckhand started, and what is under it) and given `grace` — [`GRACE`] —
/// to: the game has closed once all of them have, those its launcher left behind included. None when
/// they did not in time.
pub(super) async fn unless_stopped<T>(stop: &Stop, pid: &AtomicU32, grace: Duration, game: impl Future<Output = T>) -> Option<T> {
    let mut game = std::pin::pin!(game);
    let mut tree = crate::processes::Tree::default();
    let mut looks = tokio::time::interval(LOOK_OVER);
    loop {
        tokio::select! {
            out = &mut game => return Some(out),
            _ = looks.tick() => tree.look(pid.load(Ordering::Relaxed)),
            () = stop.wait() => break,
        }
    }
    tree.look(pid.load(Ordering::Relaxed));
    tree.ask_to_close();
    let closed = async {
        let out = game.await;
        while !tree.gone() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        out
    };
    tokio::time::timeout(grace, closed).await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_is_waited_on_and_its_last_word_kept() {
        let ok = run(&["sh".into(), "-c".into(), "echo starting; echo done".into()], &AtomicU32::new(0)).unwrap();
        assert!(ok.success);
        let failed = run(&["sh".into(), "-c".into(), "echo out; echo 'no such game' >&2; exit 3".into()], &AtomicU32::new(0)).unwrap();
        assert_eq!((failed.success, failed.code, failed.last_line.as_deref()), (false, Some(3), Some("no such game")));
        assert!(run(&["/nonexistent/launcher".into()], &AtomicU32::new(0)).unwrap_err().contains("could not start"));
    }

    #[tokio::test]
    async fn a_game_that_does_not_close_in_time_is_left_to_its_marker() {
        let mut child = Command::new("sh").args(["-c", "trap '' TERM; while :; do sleep 0.1; done"]).spawn().unwrap();
        let pid = AtomicU32::new(child.id());
        let stop = Stop::default();
        stop.ask();
        let game = std::future::pending::<()>();
        assert_eq!(unless_stopped(&stop, &pid, Duration::from_millis(300), game).await, None);
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
