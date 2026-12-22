//! A stub RomM server for tests — canned responses on a real socket.
//!
//! Pairing, the library load, a download and a save sync all talk to this, because all four are
//! mostly *translation*: RomM's field names vary across server versions, its list endpoints come
//! back in two different shapes, its `ss_metadata` paths need a prefix that nothing errors without,
//! and its file paths are given from the library root rather than from the rom's own folder. None of
//! that is exercised by testing the pure functions around it.

#![cfg(test)]

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Routes as (method + path prefix) → (status, JSON body).
pub type Routes = Vec<(&'static str, u16, String)>;

/// Routes whose answer changes with each call: (method + path prefix) → the answers in order, the
/// last of which stands for every call after it.
///
/// A test needs this where the same request is sent twice and the *change* in the answer is the
/// point — a push RomM first refuses as stale and then accepts, which no single answer can tell.
pub type Script = Vec<(&'static str, Vec<(u16, String)>)>;

/// One route's answers once they are bytes, which is how [`serve`] holds them.
type Answers = Vec<(u16, Vec<u8>)>;

/// Every request line the server has seen, in order, with the size of the body that came with it —
/// `POST /api/saves?rom_id=1&… HTTP/1.1 body=4211`.
///
/// The size is there so a test can tell a request that carried content from one that only named it:
/// the whole point of a two-phase push is that the second lap sends no bytes.
pub type Requests = Arc<Mutex<Vec<String>>>;

/// The body that came with each request, as text, in step with [`Requests`].
///
/// Only [`start_scripted`] hands this back, because only a test that reads what a request *said*
/// needs it — that a re-posted manifest names the current RomM just answered with, say, which no
/// count of requests can show.
pub type Bodies = Arc<Mutex<Vec<String>>>;

/// Start a server on an ephemeral port and return its base URL. It serves until the test ends.
pub async fn start(routes: Routes) -> String {
    start_recording(routes).await.0
}

/// [`start`], also handing back the request lines it receives, for a test that has to know what
/// was asked rather than only what came back.
pub async fn start_recording(routes: Routes) -> (String, Requests) {
    let (host, requests, _) =
        serve(routes.into_iter().map(|(pattern, status, body)| (pattern, vec![(status, body.into_bytes())])).collect(), "").await;
    (host, requests)
}

/// [`start_bytes`], recording as [`start_recording`] does, with `header` — a whole line of its own,
/// `X-Patch-Validated: false` — on every answer: what RomM says of a file beside the file.
pub async fn start_saying(header: &'static str, routes: Vec<(&'static str, u16, Vec<u8>)>) -> (String, Requests, Bodies) {
    serve(routes.into_iter().map(|(pattern, status, body)| (pattern, vec![(status, body)])).collect(), header).await
}

/// [`start_recording`] with routes that answer differently each time they are called — see
/// [`Script`].
pub async fn start_scripted(routes: Script) -> (String, Requests, Bodies) {
    serve(
        routes
            .into_iter()
            .map(|(pattern, answers)| (pattern, answers.into_iter().map(|(s, b)| (s, b.into_bytes())).collect()))
            .collect(),
        "",
    )
    .await
}

/// [`start`] with bodies that are bytes rather than text — an archive a download fetches.
pub async fn start_bytes(routes: Vec<(&'static str, u16, Vec<u8>)>) -> String {
    serve(routes.into_iter().map(|(pattern, status, body)| (pattern, vec![(status, body)])).collect(), "").await.0
}

/// What a RomM before save channels answers `GET /api/heartbeat` with: no `SAVE_SYNC` block, which
/// is how the client tells a server that has channels from one that has not. Served unless a test's
/// own routes name the heartbeat first, so every stub is a pre-channels server by default and a
/// test for the channel engine says so by serving its own.
const PRE_CHANNELS_HEARTBEAT: &str = r#"{"SYSTEM":{"VERSION":"5.4.0"},"FILESYSTEM":{"FS_PLATFORMS":[]}}"#;

async fn serve(mut routes: Vec<(&'static str, Answers)>, header: &'static str) -> (String, Requests, Bodies) {
    assert!(routes.iter().all(|(_, answers)| !answers.is_empty()), "a route needs an answer");
    routes.push(("GET /api/heartbeat", vec![(200, PRE_CHANNELS_HEARTBEAT.as_bytes().to_vec())]));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind an ephemeral port");
    let addr = listener.local_addr().expect("the bound address");
    // How many times each route has answered, so a scripted one moves on. Matching itself is
    // unchanged — the first pattern that matches wins — because the routes of a test overlap by
    // prefix and falling through to a later one would answer the wrong request.
    let served = Arc::new(Mutex::new(vec![0usize; routes.len()]));
    let routes = Arc::new(routes);
    let requests = Requests::default();
    let bodies = Bodies::default();

    let log = requests.clone();
    let said = bodies.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { break };
            let routes = routes.clone();
            let served = served.clone();
            let log = log.clone();
            let said = said.clone();
            tokio::spawn(async move {
                let Some((line, sent)) = read_request(&mut socket).await else { return };
                log.lock().unwrap().push(format!("{line} body={}", sent.len()));
                said.lock().unwrap().push(String::from_utf8_lossy(&sent).into_owned());

                let matched = routes.iter().position(|(pattern, _)| {
                    let (method, path) = pattern.split_once(' ').expect("\"METHOD /path\"");
                    line.starts_with(method) && line.contains(path)
                });
                let (status, body) = match matched {
                    Some(at) => {
                        let answers = &routes[at].1;
                        let mut served = served.lock().unwrap();
                        // The last answer stands for every call after it, so a route given one
                        // answer serves it for ever, as it always did.
                        let nth = served[at].min(answers.len() - 1);
                        served[at] += 1;
                        answers[nth].clone()
                    }
                    None => (404, b"{\"detail\":\"not found\"}".to_vec()),
                };

                let more = if header.is_empty() { String::new() } else { format!("{header}\r\n") };
                let head = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
                let _ = socket.flush().await;
            });
        }
    });

    (format!("http://{addr}"), requests, bodies)
}

/// Read one whole request — headers, then as much body as `Content-Length` promises — and return
/// its request line and that body.
///
/// All of it, not just the first read: an upload's body can arrive after its headers, and answering
/// and closing before it is in resets the connection under a client still sending.
async fn read_request(socket: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut request = Vec::new();
    let mut buf = vec![0u8; 8192];
    loop {
        let n = socket.read(&mut buf).await.ok()?;
        if n == 0 {
            break;
        }
        request.extend_from_slice(&buf[..n]);
        let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
        let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
        let length = head
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        if request.len() >= end + 4 + length {
            break;
        }
    }
    // Split on the raw bytes, not the lossy text: a save's bytes are not UTF-8, and every byte
    // the decoder replaced would move the boundary.
    let head = request.windows(4).position(|w| w == b"\r\n\r\n").map_or(request.len(), |end| end + 4);
    let line = String::from_utf8_lossy(&request[..head]).lines().next().unwrap_or_default().to_string();
    Some((line, request[head..].to_vec()))
}
