//! A stand-in RomM for the save-sync tests — one that remembers, on a real socket.
//!
//! [`crate::testing::stub_server`] answers each request with a canned reply, which tests one request at a
//! time. A sync is a run of them instead: the device reads a game's playthroughs, weighs what it
//! holds against the newest moment, and pushes or pulls. What the server answers depends on what
//! came before — which snapshots exist, which of them each device holds, what another device did in
//! the meantime — so testing it takes a server that keeps all of that.
//!
//! What this one keeps and decides is written from RomM's published API description
//! (`/openapi.json`), for the requests and the shape of every answer, and from what a real RomM was
//! seen to answer in the cases the description leaves open — when a push is refused as a branch,
//! what a snapshot's manifest is answered with when parts are missing, what a state sent up under a
//! name the game has already does. Those answers are noted where the route makes them.
//!
//! Its clock is its own: it moves a second with every write, and otherwise only when a test moves
//! it, so a test can place a device's file times exactly against the server's. Times are kept to the
//! second, as RomM's database keeps them — though a push is answered with its time to the
//! microsecond, as RomM answers it before the database has rounded it off.

#![cfg(test)]

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::timestamps::format_timestamp_precise;
use crate::sync::hash;

/// Where the clock starts: a September 2026 afternoon.
const START: Duration = Duration::from_secs(1_790_000_000);

/// One stored version of a save.
#[derive(Debug, Clone)]
pub struct Version {
    pub id: i64,
    pub rom_id: i64,
    pub file_name: String,
    /// None is a save kept apart from syncing — an archive copy, never paired with a device's save.
    pub slot: Option<String>,
    pub emulator: Option<String>,
    pub content_hash: String,
    pub updated_at: SystemTime,
    pub bytes: Vec<u8>,
    /// The device that sent it, if one did.
    pub origin: Option<String>,
}

/// One save state. A game has one per name: a state sent up under a name the game has already is
/// that state, replaced where it is.
#[derive(Debug, Clone)]
pub struct State {
    pub id: i64,
    pub rom_id: i64,
    pub file_name: String,
    /// The emulator, or core, the last upload under its name said made it.
    pub emulator: Option<String>,
    pub updated_at: SystemTime,
    pub bytes: Vec<u8>,
    /// Its screenshot: the screenshot's own id, and the picture.
    pub picture: Option<(i64, Vec<u8>)>,
}

/// What the server remembers of one device and one version.
#[derive(Debug, Clone, Default)]
struct Holding {
    /// The version's time when the device last had it.
    had: Option<SystemTime>,
    /// The version's content when the device last had it: a device still listing that, after the
    /// version was replaced, holds a version the server no longer has.
    had_hash: Option<String>,
}

/// A play session taken in, and the sync session it came with, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct Play {
    pub rom_id: Option<i64>,
    pub start: String,
    pub duration_ms: i64,
    pub session: Option<i64>,
}

/// Everything the server holds.
#[derive(Debug)]
struct Server {
    clock: SystemTime,
    versions: Vec<Version>,
    states: Vec<State>,
    holdings: HashMap<(String, i64), Holding>,
    /// Every device the server knows, and whether its sync is on.
    devices: HashMap<String, bool>,
    /// Save channels and their snapshots — RomM 5.5's engine.
    channels: Vec<Chan>,
    snapshots: Vec<Snap>,
    plays: Vec<Play>,
    last_id: i64,
    /// Every request line, in order.
    log: Vec<String>,
    /// A server from before save channels, which has no `SAVE_SYNC` block and no channel routes.
    no_channels: bool,
    /// Another client's snapshot to land on a channel just before the next push is judged.
    snapshot_racer: Option<Vec<u8>>,
    /// The BIOS and firmware the server holds, by platform: id, file name, bytes.
    firmware: Vec<(i64, i64, String, Vec<u8>)>,
    /// What each game is called, where a test said. A game nobody named is `game-<id>`.
    names: HashMap<i64, String>,
}

impl Default for Server {
    fn default() -> Self {
        Server {
            clock: SystemTime::UNIX_EPOCH + START,
            versions: Vec::new(),
            states: Vec::new(),
            holdings: HashMap::new(),
            devices: HashMap::new(),
            channels: Vec::new(),
            snapshots: Vec::new(),
            plays: Vec::new(),
            last_id: 0,
            log: Vec::new(),
            no_channels: false,
            snapshot_racer: None,
            firmware: Vec::new(),
            names: HashMap::new(),
        }
    }
}

/// A running stand-in RomM.
pub struct FakeRomm {
    pub host: String,
    server: Arc<Mutex<Server>>,
}

impl FakeRomm {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free local port");
        let host = format!("http://{}", listener.local_addr().expect("the port it got"));
        let server = Arc::new(Mutex::new(Server::default()));
        let shared = server.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(answer(socket, shared.clone()));
            }
        });
        FakeRomm { host, server }
    }

    fn lock(&self) -> MutexGuard<'_, Server> {
        self.server.lock().unwrap()
    }

    /// Make `id` a device the server knows, with its sync on.
    pub fn device(&self, id: &str) {
        self.lock().devices.insert(id.to_string(), true);
    }

    pub fn now(&self) -> SystemTime {
        self.lock().clock
    }

    pub fn advance(&self, by: Duration) {
        self.lock().clock += by;
    }

    /// The bytes stored for `save_id` changed under the hash recorded for them — a damaged disk.
    pub fn garble(&self, save_id: i64, bytes: &[u8]) {
        let mut server = self.lock();
        let version = server.versions.iter_mut().find(|v| v.id == save_id).expect("a version to damage");
        version.bytes = bytes.to_vec();
    }

    /// A RomM from before save channels, which Deckhand refuses to sync saves with.
    pub fn without_save_channels(&self) {
        self.lock().no_channels = true;
    }

    /// Every playthrough of a game, gone — as deleting it on RomM leaves things.
    pub fn delete_channels(&self, rom_id: i64) {
        let mut server = self.lock();
        let gone: Vec<String> = server.channels.iter().filter(|c| c.rom_id == rom_id).map(|c| c.id.clone()).collect();
        server.channels.retain(|c| c.rom_id != rom_id);
        // Seen of 5.5.2: the rows a deleted channel's snapshots named are orphaned, not removed.
        for snap in server.snapshots.iter_mut() {
            if snap.channel.as_ref().is_some_and(|id| gone.contains(id)) {
                snap.channel = None;
            }
        }
    }

    /// The next push into `channel` is preceded by another client's snapshot of `bytes`.
    /// A save row of the engine before playthroughs, as this device's old sync left it: filed in a
    /// game's slot, in no snapshot. Answers its id.
    pub fn old_save(&self, rom_id: i64, file_name: &str, bytes: &[u8]) -> i64 {
        let mut server = self.lock();
        let at = server.tick();
        let id = server.next_id();
        server.versions.push(Version {
            id,
            rom_id,
            file_name: file_name.to_string(),
            slot: Some(crate::sync::threads::AUTOSAVE.to_string()),
            emulator: None,
            content_hash: hash::of_upload(bytes),
            updated_at: at,
            bytes: bytes.to_vec(),
            origin: None,
        });
        id
    }

    /// A save state row of the same engine, under the name that engine gave it. Answers its id.
    pub fn old_state(&self, rom_id: i64, file_name: &str, bytes: &[u8]) -> i64 {
        let mut server = self.lock();
        let at = server.tick();
        let id = server.next_id();
        server.states.push(State { id, rom_id, file_name: file_name.to_string(), emulator: None, updated_at: at, bytes: bytes.to_vec(), picture: None });
        id
    }

    /// What RomM calls the game under `rom_id` — what a launch checks the id still stands for.
    pub fn name_rom(&self, rom_id: i64, stem: &str) {
        self.lock().names.insert(rom_id, stem.to_string());
    }

    /// A BIOS file the server holds for `platform_id`, as a launch or a download looks for.
    pub fn firmware(&self, platform_id: i64, file_name: &str, bytes: &[u8]) -> i64 {
        let mut server = self.lock();
        let id = server.next_id();
        server.firmware.push((id, platform_id, file_name.to_string(), bytes.to_vec()));
        id
    }

    pub fn race_snapshot(&self, bytes: &[u8]) {
        self.lock().snapshot_racer = Some(bytes.to_vec());
    }

    /// The save a game's channel currently holds.
    pub fn current_save(&self, rom_file_id: i64) -> Option<Vec<u8>> {
        let server = self.lock();
        let chan = server.channels.iter().find(|c| c.rom_file_id == Some(rom_file_id))?;
        let snap = server.snapshots.iter().find(|s| Some(s.id) == chan.current)?;
        let (id, ..) = snap.save.as_ref()?;
        server.versions.iter().find(|v| v.id == *id).map(|v| v.bytes.clone())
    }

    /// The bank a game's channel currently holds: core → slot → bytes.
    pub fn current_bank(&self, rom_file_id: i64) -> BTreeMap<String, BTreeMap<String, Vec<u8>>> {
        let server = self.lock();
        let found = server
            .channels
            .iter()
            .find(|c| c.rom_file_id == Some(rom_file_id))
            .and_then(|c| server.snapshots.iter().find(|s| Some(s.id) == c.current));
        let Some(snap) = found else { return BTreeMap::new() };
        snap.states
            .iter()
            .map(|(core, slots)| {
                let taken = slots
                    .iter()
                    .filter_map(|(slot, id)| Some((slot.clone(), server.states.iter().find(|s| s.id == *id)?.bytes.clone())))
                    .collect();
                (core.clone(), taken)
            })
            .collect()
    }

    /// Which snapshot `device` is recorded as playing from, in a game's channel.
    pub fn played_from(&self, rom_file_id: i64, device: &str) -> Option<i64> {
        let server = self.lock();
        server.channels.iter().find(|c| c.rom_file_id == Some(rom_file_id)).and_then(|c| c.held.get(device).copied())
    }

    /// A key's channels, as the server holds them.
    pub fn channels(&self, rom_file_id: i64) -> Vec<Chan> {
        self.lock().channels.iter().filter(|c| c.rom_file_id == Some(rom_file_id)).cloned().collect()
    }

    /// The saves one channel's snapshots hold, oldest first: the playthrough as a line.
    pub fn saves_in(&self, channel_id: &str) -> Vec<String> {
        let server = self.lock();
        server
            .snapshots
            .iter()
            .filter(|snap| snap.channel.as_deref() == Some(channel_id))
            .filter_map(|snap| {
                let (id, ..) = snap.save.as_ref()?;
                server.versions.iter().find(|v| v.id == *id).map(|v| String::from_utf8_lossy(&v.bytes).into_owned())
            })
            .collect()
    }

    /// One channel's snapshots, oldest first.
    pub fn snapshots(&self, channel_id: &str) -> Vec<Snap> {
        self.lock().snapshots.iter().filter(|s| s.channel.as_deref() == Some(channel_id)).cloned().collect()
    }

    /// Another client advancing a game's only channel by one snapshot.
    /// A playthrough of `rom_file_id` some other device has already played through, made from
    /// nothing — what a device syncing a game for the first time finds waiting for it.
    pub fn played_elsewhere(&self, rom_file_id: i64, bytes: &[u8]) -> i64 {
        {
            let mut server = self.lock();
            if !server.channels.iter().any(|c| c.rom_file_id == Some(rom_file_id)) {
                server.make_channel(&json!({ "rom_file_id": rom_file_id, "label": "default" }));
            }
        }
        self.moved_on(rom_file_id, bytes)
    }

    pub fn moved_on(&self, rom_file_id: i64, bytes: &[u8]) -> i64 {
        let mut server = self.lock();
        let channel = server.channels.iter().find(|c| c.rom_file_id == Some(rom_file_id)).map(|c| c.id.clone()).expect("a channel to advance");
        let rom_id = server.channels.iter().find(|c| c.id == channel).map(|c| c.rom_id).unwrap_or_default();
        server.land(&channel, rom_id, bytes)
    }

    /// A game's versions, oldest first.
    pub fn rows(&self, rom_id: i64) -> Vec<Version> {
        let mut versions: Vec<Version> = self.lock().versions.iter().filter(|v| v.rom_id == rom_id).cloned().collect();
        versions.sort_by_key(|v| v.updated_at);
        versions
    }

    /// How many requests began with `prefix` — `POST /api/saves?`, say.
    pub fn requests(&self, prefix: &str) -> usize {
        self.lock().log.iter().filter(|line| line.starts_with(prefix)).count()
    }

    pub fn plays(&self) -> Vec<Play> {
        self.lock().plays.clone()
    }

}

/// The server's way of writing a time: microseconds, and an offset rather than `Z`.
fn written(at: SystemTime) -> String {
    format_timestamp_precise(at).replace('Z', "+00:00")
}

fn not_found(what: &str) -> (u16, Value) {
    (404, json!({ "detail": format!("{what} not found") }))
}

impl Server {
    /// The clock moved on by a write.
    fn tick(&mut self) -> SystemTime {
        self.clock += Duration::from_secs(1);
        self.clock
    }

    fn next_id(&mut self) -> i64 {
        self.last_id += 1;
        self.last_id
    }

    /// `device` now has `save_id` as it is.
    fn had(&mut self, device: &str, save_id: i64) {
        let Some(version) = self.versions.iter().find(|v| v.id == save_id) else { return };
        let (at, hash) = (version.updated_at, version.content_hash.clone());
        let holding = self.holdings.entry((device.to_string(), save_id)).or_default();
        holding.had = Some(at);
        holding.had_hash = Some(hash);
    }

    fn version_json(version: &Version) -> Value {
        json!({
            "id": version.id,
            "rom_id": version.rom_id,
            "file_name": version.file_name,
            "slot": version.slot,
            "emulator": version.emulator,
            "content_hash": version.content_hash,
            "updated_at": written(version.updated_at),
            "file_size_bytes": version.bytes.len(),
            "download_path": format!("/api/raw/assets/saves/{}", version.id),
            "device_syncs": [],
        })
    }

    /// `POST /api/states`: a state kept under its name. A name the game has already is that state,
    /// replaced where it is — same id, new bytes, a new time, and the emulator the upload names,
    /// whichever that is; a picture sent with it replaces the state's, and one not sent leaves it.
    fn store_state(&mut self, query: &HashMap<String, String>, name: &str, bytes: Vec<u8>, picture: Option<Vec<u8>>) -> (u16, Value) {
        let Some(rom_id) = query.get("rom_id").and_then(|r| r.parse::<i64>().ok()) else {
            return (422, json!({ "detail": "rom_id is needed" }));
        };
        let at = self.tick();
        let existing = self.states.iter().position(|s| s.rom_id == rom_id && s.file_name == name);
        let kept_picture = existing.and_then(|i| self.states[i].picture.as_ref().map(|(id, _)| *id));
        let picture = picture.map(|p| (kept_picture.unwrap_or_else(|| self.next_id()), p));
        let index = match existing {
            Some(index) => index,
            None => {
                let id = self.next_id();
                self.states.push(State { id, rom_id, file_name: name.to_string(), emulator: None, updated_at: at, bytes: Vec::new(), picture: None });
                self.states.len() - 1
            }
        };
        let state = &mut self.states[index];
        state.emulator = query.get("emulator").cloned();
        state.updated_at = at;
        state.bytes = bytes;
        if picture.is_some() {
            state.picture = picture;
        }
        let mut answer = Self::state_json(state);
        // A new one is answered before the database has rounded its time off, as a save push is; one
        // replaced, with the time the database keeps.
        if existing.is_none() {
            answer["updated_at"] = json!(written(at + Duration::from_micros(516_854)));
        }
        (200, answer)
    }

    fn state_json(state: &State) -> Value {
        json!({
            "id": state.id,
            "rom_id": state.rom_id,
            "file_name": state.file_name,
            "emulator": state.emulator,
            "updated_at": written(state.updated_at),
            "file_size_bytes": state.bytes.len(),
            "download_path": format!("/api/states/{}/content", state.id),
            "screenshot": state.picture.as_ref().map(|(id, _)| json!({
                "id": id,
                "file_name": format!("{}.png", state.file_name),
                "download_path": format!("/api/screenshots/{id}/content"),
            })),
        })
    }

    /// One play session in, unless the same game's session from the same start is in already.
    fn ingest(&mut self, entry: &Value, session: Option<i64>) -> &'static str {
        let play = Play {
            rom_id: entry["rom_id"].as_i64(),
            start: entry["start_time"].as_str().unwrap_or_default().to_string(),
            duration_ms: entry["duration_ms"].as_i64().unwrap_or_default(),
            session,
        };
        if self.plays.iter().any(|p| p.rom_id == play.rom_id && p.start == play.start) {
            return "duplicate";
        }
        self.plays.push(play);
        "created"
    }

    /// One request, answered: a status, and JSON or a file's bytes.
    fn route(&mut self, method: &str, path: &str, query: &HashMap<String, String>, headers: &str, body: Vec<u8>) -> (u16, Value, Option<Vec<u8>>) {
        let json_body = || serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        if self.no_channels && (path.starts_with("/api/channels") || path.starts_with("/api/snapshots")) {
            return (404, json!({ "detail": "Not Found" }), None);
        }
        let id = |text: &str| text.parse::<i64>().unwrap_or_default();
        let (status, value) = match (method, parts.as_slice()) {
            // What the client reads a server's abilities from. The `SAVE_SYNC` block's presence is
            // how the client tells a server with save channels from one without, and so whether it
            // can sync saves at all.
            ("GET", ["api", "heartbeat"]) => {
                let mut body = json!({
                    "SYSTEM": { "VERSION": if self.no_channels { "5.4.0" } else { "5.5.2" } },
                    "FILESYSTEM": { "FS_PLATFORMS": [] },
                });
                if !self.no_channels {
                    body["SAVE_SYNC"] = json!({ "ENABLED": true, "RETENTION_SNAPSHOTS": 50 });
                }
                (200, body)
            }
            // A game, for the one thing a sync asks of it: which of its files its save channels key
            // to. The fake gives every game one file, whose id is the game's, so a channel's key and
            // its save rows carry the same number and a test can read either.
            ("GET", ["api", "roms", rom] | ["api", "roms", rom, "simple"]) => {
                let stem = self.names.get(&id(rom)).cloned().unwrap_or_else(|| format!("game-{}", id(rom)));
                (
                    200,
                    json!({
                        "id": id(rom),
                        "fs_name_no_ext": stem,
                        "files": [{ "id": id(rom), "file_name": format!("game-{}.rom", id(rom)), "category": "game" }],
                    }),
                )
            }
            ("GET", ["api", "channels"]) => {
                let listed: Vec<Value> = self.channels_of(query).into_iter().cloned().collect::<Vec<_>>().iter().map(|c| self.channel_json(c)).collect();
                (200, Value::Array(listed))
            }
            ("POST", ["api", "channels"]) => self.make_channel(&json_body()),
            ("PATCH", ["api", "channels", channel]) => {
                let body = json_body();
                let at = self.tick();
                let found = self.channels.iter_mut().find(|c| c.id == *channel);
                match found {
                    Some(chan) => {
                        if let Some(label) = body["label"].as_str() {
                            chan.label = label.to_string();
                        }
                        chan.updated = at;
                        let chan = chan.clone();
                        (200, self.channel_json(&chan))
                    }
                    None => not_found(&format!("Channel {channel}")),
                }
            }
            ("DELETE", ["api", "channels", channel, "held"]) => {
                let Some(device) = query.get("device_id") else { return (400, json!({ "detail": "A device is required" }), None) };
                match self.channels.iter_mut().find(|c| c.id == *channel) {
                    Some(chan) => {
                        chan.held.remove(device);
                        (200, json!({ "ok": true }))
                    }
                    None => not_found(&format!("Channel {channel}")),
                }
            }
            ("POST", ["api", "snapshots"]) => {
                let parts = all_parts(headers, &body);
                let manifest = parts.get("manifest").and_then(|(_, bytes)| serde_json::from_slice::<Value>(bytes).ok());
                match manifest {
                    Some(manifest) => {
                        let device = query.get("device_id").cloned();
                        self.snapshot_push(&manifest, parts, device.as_deref())
                    }
                    None => (422, json!({ "detail": "a manifest part is needed" })),
                }
            }
            ("GET", ["api", "snapshots"]) => {
                let Some(channel) = query.get("channel_id").cloned() else { return (422, json!({ "detail": "channel_id is required" }), None) };
                let limit: usize = query.get("limit").and_then(|v| v.parse().ok()).unwrap_or(50).clamp(1, 100);
                let cursor: Option<i64> = query.get("cursor").and_then(|v| v.parse().ok());
                let mut history: Vec<Snap> = self.snapshots.iter().filter(|s| s.channel.as_ref() == Some(&channel)).cloned().collect();
                history.sort_by_key(|s| std::cmp::Reverse(s.id));
                let page: Vec<Snap> = history.into_iter().filter(|s| cursor.is_none_or(|before| s.id < before)).take(limit).collect();
                // Seen of 5.5.2: a first page showing the current records it as what the device has
                // seen. Deckhand states `expected_current_id` on every push, so it moves nothing.
                if let (Some(device), None) = (query.get("device_id"), cursor) {
                    let device = device.clone();
                    let current = self.channels.iter().find(|c| c.id == channel).and_then(|c| c.current);
                    if let Some(current) = current.filter(|id| page.iter().any(|s| s.id == *id))
                        && let Some(chan) = self.channels.iter_mut().find(|c| c.id == channel)
                    {
                        chan.held.entry(device).or_insert(current);
                    }
                }
                (200, Value::Array(page.iter().map(|s| self.snapshot_json(s)).collect()))
            }
            ("GET", ["api", "snapshots", snapshot]) => {
                let Some(snap) = self.snapshots.iter().find(|s| s.id == id(snapshot)).cloned() else {
                    let (status, body) = not_found(&format!("Snapshot {snapshot}"));
                    return (status, body, None);
                };
                if query.get("hold").is_some_and(|v| v == "true") {
                    let Some(device) = query.get("device_id").cloned() else { return (400, json!({ "detail": "A device is required" }), None) };
                    if let Some(channel) = snap.channel.clone()
                        && let Some(chan) = self.channels.iter_mut().find(|c| c.id == channel)
                    {
                        chan.held.insert(device, snap.id);
                    }
                }
                let snap = self.snapshots.iter().find(|s| s.id == id(snapshot)).cloned().expect("still there");
                (200, self.snapshot_json(&snap))
            }
            ("PATCH", ["api", "snapshots", snapshot]) => {
                let body = json_body();
                match self.snapshots.iter_mut().find(|s| s.id == id(snapshot)) {
                    Some(snap) => {
                        if let Some(pinned) = body["is_pinned"].as_bool() {
                            snap.pinned = pinned;
                        }
                        let snap = snap.clone();
                        (200, self.snapshot_json(&snap))
                    }
                    None => not_found(&format!("Snapshot {snapshot}")),
                }
            }
            ("GET", ["api", "saves"]) => {
                let rom_id: Option<i64> = query.get("rom_id").and_then(|r| r.parse().ok());
                let slot = query.get("slot");
                let listed = self.versions.iter().filter(|v| rom_id.is_none_or(|r| v.rom_id == r) && slot.is_none_or(|s| v.slot.as_ref() == Some(s)));
                (200, Value::Array(listed.map(Self::version_json).collect()))
            }
            ("GET", ["api", "saves", save, "content"]) => {
                let Some(version) = self.versions.iter().find(|v| v.id == id(save)).cloned() else { return (404, json!({ "detail": "Not Found" }), None) };
                // Unless asked not to, the server takes a download as had, without waiting to be told.
                if let Some(device) = query.get("device_id")
                    && query.get("optimistic").is_none_or(|v| v != "false")
                {
                    self.had(device, version.id);
                }
                return (200, Value::Null, Some(version.bytes));
            }
            ("GET", ["api", "raw", "assets", "saves", save]) => match self.versions.iter().find(|v| v.id == id(save)) {
                Some(version) => return (200, Value::Null, Some(version.bytes.clone())),
                None => (404, json!({ "detail": "Not Found" })),
            },
            ("GET", ["api", "states"]) => {
                let rom_id: Option<i64> = query.get("rom_id").and_then(|r| r.parse().ok());
                (200, Value::Array(self.states.iter().filter(|s| rom_id.is_none_or(|r| s.rom_id == r)).map(Self::state_json).collect()))
            }
            ("POST", ["api", "states"]) => match file_part(headers, &body, "stateFile") {
                Some((name, bytes)) => {
                    let picture = file_part(headers, &body, "screenshotFile").map(|(_, picture)| picture);
                    self.store_state(query, &name, bytes, picture)
                }
                None => (422, json!({ "detail": "a stateFile part is needed" })),
            },
            ("GET", ["api", "states", state, "content"]) => match self.states.iter().find(|s| s.id == id(state)) {
                Some(state) => return (200, Value::Null, Some(state.bytes.clone())),
                None => (404, json!({ "detail": "Not Found" })),
            },
            ("GET", ["api", "screenshots", shot, "content"]) => {
                match self.states.iter().find_map(|s| s.picture.as_ref().filter(|(i, _)| *i == id(shot))) {
                    Some((_, picture)) => return (200, Value::Null, Some(picture.clone())),
                    None => (404, json!({ "detail": "Not Found" })),
                }
            }
            ("GET", ["api", "devices"]) => (200, Value::Array(self.devices.keys().map(|id| json!({ "id": id })).collect())),
            ("POST", ["api", "devices"]) => {
                let id = format!("device-{}", self.next_id());
                self.devices.insert(id.clone(), true);
                (201, json!({ "device_id": id, "name": json_body()["name"], "created_at": written(self.clock) }))
            }
            ("PUT", ["api", "devices", device]) => match (self.devices.get_mut(*device), json_body()["sync_enabled"].as_bool()) {
                (Some(on), Some(sync)) => {
                    *on = sync;
                    (200, json!({ "id": device, "sync_enabled": sync }))
                }
                (Some(on), None) => (200, json!({ "id": device, "sync_enabled": *on })),
                (None, _) => not_found(&format!("Device {device}")),
            },
            ("DELETE", ["api", "devices", device]) => match self.devices.remove(*device) {
                Some(_) => return (204, Value::Null, Some(Vec::new())),
                None => not_found(&format!("Device {device}")),
            },
            ("GET", ["api", "firmware"]) => {
                let platform = query.get("platform_id").and_then(|p| p.parse::<i64>().ok());
                let listed: Vec<Value> = self
                    .firmware
                    .iter()
                    .filter(|(_, p, _, _)| platform.is_none_or(|want| want == *p))
                    .map(|(id, p, name, bytes)| json!({ "id": id, "platform_id": p, "file_name": name, "file_size_bytes": bytes.len() }))
                    .collect();
                (200, Value::Array(listed))
            }
            ("GET", ["api", "firmware", file, "content", _name]) => match self.firmware.iter().find(|(held, _, _, _)| *held == id(file)) {
                Some((_, _, _, bytes)) => return (200, Value::Null, Some(bytes.clone())),
                None => not_found("that firmware"),
            },
            ("POST", ["api", "play-sessions"]) => {
                let entries = json_body()["sessions"].as_array().cloned().unwrap_or_default();
                let results: Vec<Value> = entries.iter().enumerate().map(|(index, entry)| json!({ "index": index, "status": self.ingest(entry, None) })).collect();
                (201, json!({ "results": results }))
            }
            _ => (404, json!({ "detail": "Not Found" })),
        };
        (status, value, None)
    }
}

/// The file sent as a multipart body's part named `field`: its name and bytes.
fn file_part(headers: &str, body: &[u8], field: &str) -> Option<(String, Vec<u8>)> {
    let content_type = headers.lines().filter_map(|l| l.split_once(':')).find(|(name, _)| name.trim().eq_ignore_ascii_case("content-type"))?.1;
    let boundary = content_type.split(';').find_map(|p| p.trim().strip_prefix("boundary="))?.trim_matches('"');
    let separator = format!("--{boundary}");
    let mut rest = body;
    while let Some(at) = position(rest, separator.as_bytes()) {
        rest = &rest[at + separator.len()..];
        let Some(head_end) = position(rest, b"\r\n\r\n") else { break };
        let head = String::from_utf8_lossy(&rest[..head_end]);
        let content = &rest[head_end + 4..];
        let end = position(content, separator.as_bytes()).map_or(content.len(), |e| e.saturating_sub(2));
        if head.contains(&format!("name=\"{field}\"")) {
            let name = head.split("filename=\"").nth(1)?.split('"').next()?.to_string();
            return Some((name, content[..end].to_vec()));
        }
    }
    None
}

/// Serve one connection: read its request, answer it, close.
async fn answer(mut socket: TcpStream, server: Arc<Mutex<Server>>) {
    let Some((line, headers, body)) = request(&mut socket).await else { return };
    let (status, value, bytes) = {
        let mut server = server.lock().unwrap();
        server.log.push(line.clone());
        let mut words = line.split_whitespace();
        let (method, target) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        server.route(method, path, &query_pairs(query), &headers, body)
    };
    let (kind, payload) = match bytes {
        Some(bytes) => ("application/octet-stream", bytes),
        None => ("application/json", value.to_string().into_bytes()),
    };
    let head = format!("HTTP/1.1 {status} Answer\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", payload.len());
    let _ = socket.write_all(head.as_bytes()).await;
    let _ = socket.write_all(&payload).await;
    let _ = socket.flush().await;
}

/// Read a whole request off `socket`: its first line, the header lines after it, and the body its
/// `Content-Length` says it has.
async fn request(socket: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    let mut read = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let head_end = loop {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        read.extend_from_slice(&chunk[..n]);
        if let Some(end) = position(&read, b"\r\n\r\n") {
            break end;
        }
    };
    let head = String::from_utf8_lossy(&read[..head_end]).into_owned();
    let length: usize = head
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse().ok())
        .unwrap_or(0);
    while read.len() < head_end + 4 + length {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        read.extend_from_slice(&chunk[..n]);
    }
    let (line, headers) = head.split_once("\r\n").unwrap_or((&head, ""));
    Some((line.to_string(), headers.to_string(), read[head_end + 4..].to_vec()))
}

// ---- Save channels (RomM 5.5) -----------------------------------------------------------------

/// One save channel: a playthrough of one rom file, or of a physical game.
#[derive(Debug, Clone)]
pub struct Chan {
    pub id: String,
    pub label: String,
    pub rom_id: i64,
    pub rom_file_id: Option<i64>,
    /// The newest snapshot, which is what a sync compares against. None while the channel is empty.
    pub current: Option<i64>,
    pub is_hardcore: bool,
    created: SystemTime,
    updated: SystemTime,
    /// The snapshot each device is recorded as playing from — `?hold=true`.
    held: BTreeMap<String, i64>,
}

/// One snapshot: a save and a bank at one moment, immutable once made.
#[derive(Debug, Clone)]
pub struct Snap {
    pub id: i64,
    pub channel: Option<String>,
    pub parent: Option<i64>,
    /// The save row this snapshot holds, with the shape and format the push declared.
    pub save: Option<(i64, String, String)>,
    /// The bank: core → slot → state row.
    pub states: BTreeMap<String, BTreeMap<String, i64>>,
    pub is_hardcore: bool,
    /// `branch` for a push that arrived against an older current, `channel` for the line itself.
    pub kind: &'static str,
    pub pinned: bool,
    pub device: Option<String>,
    created: SystemTime,
}

/// What a snapshot holds, as the digest is taken over it: the save's hash, shape and format, and
/// the bank as core → slot → content hash.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Holds {
    /// hash, shape, format.
    save: Option<(String, String, String)>,
    bank: BTreeMap<String, BTreeMap<String, String>>,
}

impl Holds {
    /// The digest RomM gives it: `sha256:` over Python's `json.dumps(sort_keys=True,
    /// separators=(",", ":"))` of the save and the bank.
    ///
    /// Built here with `serde_json`, whose maps sort their keys and whose output carries no spaces
    /// — the same two properties `sort_keys` and those separators give. It is deliberately not
    /// [`crate::sync::channels::Content::digest`]: the client's own version is pinned to digests a
    /// real 5.5.2 returned, and this one is a second opinion rather than the same code twice.
    fn digest(&self) -> String {
        use sha2::Digest;
        let save = match &self.save {
            None => Value::Null,
            Some((hash, shape, format)) => json!({ "format": format, "hash": hash, "shape": shape }),
        };
        let canonical = json!({ "save": save, "states": self.bank }).to_string();
        let hex: String = sha2::Sha256::digest(canonical.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        format!("sha256:{hex}")
    }
}

impl Server {
    /// What a stored snapshot holds, by the rows it names.
    fn holds(&self, snap: &Snap) -> Holds {
        let hash_of = |id: i64| self.versions.iter().find(|v| v.id == id).map(|v| v.content_hash.clone());
        let save = snap.save.as_ref().and_then(|(id, shape, format)| Some((hash_of(*id)?, shape.clone(), format.clone())));
        let mut bank: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for (core, slots) in &snap.states {
            let mut taken = BTreeMap::new();
            for (slot, id) in slots {
                if let Some(state) = self.states.iter().find(|s| s.id == *id) {
                    taken.insert(slot.clone(), hash::file(&state.bytes));
                }
            }
            if !taken.is_empty() {
                bank.insert(core.clone(), taken);
            }
        }
        Holds { save, bank }
    }

    fn snapshot_json(&self, snap: &Snap) -> Value {
        let save = snap.save.as_ref().and_then(|(id, shape, format)| {
            let version = self.versions.iter().find(|v| v.id == *id)?;
            Some(json!({
                "id": version.id,
                "file_name": version.file_name,
                "file_size_bytes": version.bytes.len(),
                "content_hash": version.content_hash,
                "shape": shape,
                "format": format,
                "emulator": version.emulator,
                "download_path": format!("/api/raw/assets/saves/{}", version.id),
            }))
        });
        let mut bank = serde_json::Map::new();
        for (core, slots) in &snap.states {
            let mut taken = serde_json::Map::new();
            for (slot, id) in slots {
                if let Some(state) = self.states.iter().find(|s| s.id == *id) {
                    taken.insert(slot.clone(), json!({
                        "id": state.id,
                        "file_name": state.file_name,
                        "file_size_bytes": state.bytes.len(),
                        "content_hash": hash::file(&state.bytes),
                        "download_path": format!("/api/states/{}/content", state.id),
                    }));
                }
            }
            bank.insert(core.clone(), Value::Object(taken));
        }
        let held: Vec<Value> = self
            .channels
            .iter()
            .filter(|c| Some(&c.id) == snap.channel.as_ref())
            .flat_map(|c| c.held.iter())
            .filter(|(_, at)| **at == snap.id)
            .map(|(device, _)| json!({ "device": { "id": device } }))
            .collect();
        json!({
            "id": snap.id,
            "digest": self.holds(snap).digest(),
            "kind": snap.kind,
            "parent_snapshot_id": snap.parent,
            "channel_id": snap.channel,
            "device": snap.device.as_ref().map(|id| json!({ "id": id })),
            "is_hardcore": snap.is_hardcore,
            "is_pinned": snap.pinned,
            "pin_count": i64::from(snap.pinned),
            "created_at": written(snap.created),
            "held_by": held,
            "save": save,
            "states": Value::Object(bank),
        })
    }

    fn channel_json(&self, chan: &Chan) -> Value {
        let current = chan.current.and_then(|id| self.snapshots.iter().find(|s| s.id == id)).map(|s| self.snapshot_json(s));
        json!({
            "id": chan.id,
            "label": chan.label,
            "is_public": false,
            "is_hardcore": chan.is_hardcore,
            "is_own": true,
            "owner_username": "tester",
            "current_snapshot_id": chan.current,
            "rom_id": chan.rom_id,
            "rom_file_id": chan.rom_file_id,
            "created_at": written(chan.created),
            "updated_at": written(chan.updated),
            "current": current,
            "snapshot_count": self.snapshots.iter().filter(|s| s.channel.as_ref() == Some(&chan.id)).count(),
        })
    }

    /// `POST /api/channels`.
    fn make_channel(&mut self, body: &Value) -> (u16, Value) {
        let rom_file_id = body["rom_file_id"].as_i64();
        let rom_id = body["rom_id"].as_i64();
        if rom_file_id.is_none() && rom_id.is_none() {
            return (422, json!({ "detail": "rom_file_id or rom_id is required" }));
        }
        let at = self.tick();
        let id = match body["id"].as_str() {
            Some(given) => given.to_string(),
            None => format!("01a265ed-0000-7000-8000-{:012}", self.next_id()),
        };
        if self.channels.iter().any(|c| c.id == id) {
            return (409, json!({ "detail": "That channel already exists" }));
        }
        let chan = Chan {
            id,
            label: body["label"].as_str().unwrap_or("default").to_string(),
            // A file's rom, as RomM knows it; the fake keys every file to the game of its own id.
            rom_id: rom_id.or(rom_file_id).unwrap_or_default(),
            rom_file_id,
            current: None,
            is_hardcore: false,
            created: at,
            updated: at,
            held: BTreeMap::new(),
        };
        self.channels.push(chan);
        let made = self.channels.last().cloned().expect("just pushed");
        (201, self.channel_json(&made))
    }

    /// Which channels a key names: a rom file's, or a physical game's.
    fn channels_of(&self, query: &HashMap<String, String>) -> Vec<&Chan> {
        let file: Option<i64> = query.get("rom_file_id").and_then(|v| v.parse().ok());
        let rom: Option<i64> = query.get("rom_id").and_then(|v| v.parse().ok());
        self.channels
            .iter()
            .filter(|c| match (file, rom) {
                (Some(file), _) => c.rom_file_id == Some(file),
                (None, Some(rom)) => c.rom_file_id.is_none() && c.rom_id == rom,
                (None, None) => false,
            })
            .collect()
    }

    /// `POST /api/snapshots`: the manifest, and whichever parts came with it.
    ///
    /// Two phases, as RomM's own: content is named by hash, and a hash the server does not already
    /// hold for the game has to arrive as a part named by its *role* — `save`, `state:<core>:<slot>`.
    /// A push that names content it did not carry comes back 400 with those role names, so the
    /// cheap path is the manifest alone.
    fn snapshot_push(&mut self, manifest: &Value, parts: HashMap<String, (String, Vec<u8>)>, device: Option<&str>) -> (u16, Value) {
        let key_file = manifest["rom_file_id"].as_i64();
        let key_rom = manifest["rom_id"].as_i64();
        let Some(rom_id) = key_rom.or(key_file) else {
            return (422, json!({ "detail": "rom_file_id or rom_id is required" }));
        };

        // The channel: the one named, else the key's, made as `default` where there is none.
        let named = manifest["channel_id"].as_str().map(str::to_string);
        let channel_id = match &named {
            Some(id) => match self.channels.iter().any(|c| &c.id == id) {
                true => id.clone(),
                false => return not_found(&format!("Channel {id}")),
            },
            None => {
                let existing = self
                    .channels
                    .iter()
                    .find(|c| match key_file {
                        Some(file) => c.rom_file_id == Some(file),
                        None => c.rom_file_id.is_none() && c.rom_id == rom_id,
                    })
                    .map(|c| c.id.clone());
                match existing {
                    Some(id) => id,
                    None => {
                        let label = manifest["label"].as_str().unwrap_or("default");
                        let mut body = json!({ "label": label });
                        match key_file {
                            Some(file) => body["rom_file_id"] = file.into(),
                            None => body["rom_id"] = rom_id.into(),
                        }
                        let (_, made) = self.make_channel(&body);
                        made["id"].as_str().unwrap_or_default().to_string()
                    }
                }
            }
        };
        let chan = self.channels.iter().find(|c| c.id == channel_id).cloned().expect("the channel just resolved");

        // Another client's snapshot landing between this push being built and being judged.
        if let Some(bytes) = self.snapshot_racer.take() {
            self.land(&channel_id, rom_id, &bytes);
        }
        let chan = self.channels.iter().find(|c| c.id == chan.id).cloned().expect("still there");

        // What the push expects to be building on. A *null* `expected_current_id` says the channel
        // should be empty; the field being absent says "whatever this device last saw", which the
        // fake takes as the channel's current.
        let expected = match manifest.get("expected_current_id") {
            None => chan.current,
            Some(Value::Null) => None,
            Some(value) => value.as_i64(),
        };
        let parent = expected.and_then(|id| self.snapshots.iter().find(|s| s.id == id)).cloned();
        let held = parent.as_ref().map(|p| self.holds(p)).unwrap_or_default();

        // The snapshot this push describes: what the manifest says, over what the parent held.
        let is_hardcore = manifest["is_hardcore"].as_bool().unwrap_or(false);
        let save = match manifest.get("save") {
            // Left out: the parent's save carries over.
            None => held.save.clone(),
            Some(Value::Null) => None,
            Some(entry) => {
                let shape = entry["shape"].as_str().unwrap_or("SINGLE").to_string();
                let format = entry["format"].as_str().unwrap_or("native").to_string();
                match (entry["hash"].as_str(), entry["copy_of"].as_i64()) {
                    (Some(hash), _) => Some((hash.to_string(), shape, format)),
                    // `copy_of`: the hash is whatever the copied save holds.
                    (None, Some(copied)) => match self.versions.iter().find(|v| v.id == copied) {
                        Some(version) => Some((version.content_hash.clone(), shape, format)),
                        None => return not_found(&format!("Save {copied}")),
                    },
                    (None, None) => return (422, json!({ "detail": "a save needs hash or copy_of" })),
                }
            }
        };
        // A listed core replaces every slot the parent had for it; a core listed empty is dropped.
        // A hardcore snapshot holds no bank at all.
        let mut bank = held.bank.clone();
        if let Some(listed) = manifest["states"].as_object() {
            for (core, slots) in listed {
                let taken: BTreeMap<String, String> = slots
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(slot, hash)| Some((slot.clone(), hash.as_str()?.to_string())))
                    .collect();
                match taken.is_empty() {
                    true => bank.remove(core),
                    false => bank.insert(core.clone(), taken),
                };
            }
        }
        if is_hardcore {
            bank.clear();
        }
        let wanted = Holds { save: save.clone(), bank: bank.clone() };
        // 5.5.2's `_assert_shape`: the bytes, where they came, have to be what the shape says.
        if let (Some((_, shape, _)), Some((_, bytes))) = (&save, parts.get("save"))
            && hash::zip_entries(bytes).is_some() != (shape != "SINGLE")
        {
            return (422, json!({ "detail": { "save": format!("the bytes are not a {shape} unit") } }));
        }

        // Content the game has no row for has to be carried, named by its role.
        let have_save = |hash: &str| self.versions.iter().any(|v| v.rom_id == rom_id && v.content_hash == hash);
        // Seen of 5.5.2: a state is looked up by hash across the whole game, not the channel, so a
        // hash another playthrough already uploaded is adopted with no bytes travelling.
        let have_state = |hash: &str| self.states.iter().any(|s| s.rom_id == rom_id && hash::file(&s.bytes) == hash);
        let mut missing: Vec<String> = Vec::new();
        if let Some((hash, ..)) = &save
            && !have_save(hash)
            && !parts.contains_key("save")
        {
            missing.push("save".into());
        }
        for (core, slots) in &bank {
            for (slot, hash) in slots {
                let role = format!("state:{core}:{slot}");
                if !have_state(hash) && !parts.contains_key(&role) {
                    missing.push(role);
                }
            }
        }
        if !missing.is_empty() {
            missing.sort();
            return (400, json!({ "missing": missing }));
        }

        // The channel moved while this push was being built: it is kept as a branch, and the
        // conflict names both sides for the caller to settle.
        if expected != chan.current {
            let branch = self.store_snapshot(&channel_id, rom_id, parent.as_ref().map(|p| p.id), &wanted, &parts, is_hardcore, "branch", device);
            let current = chan.current.and_then(|id| self.snapshots.iter().find(|s| s.id == id)).map(|s| self.snapshot_json(s));
            let mine = self.snapshots.iter().find(|s| s.id == branch).map(|s| self.snapshot_json(s));
            return (
                409,
                json!({
                    "reason": "moved_from_older",
                    "channel_id": channel_id,
                    "current": current,
                    "branch": mine,
                }),
            );
        }
        // A push of exactly what the channel already holds writes nothing.
        if parent.is_some() && held == wanted {
            let current = self.snapshots.iter().find(|s| Some(s.id) == chan.current).map(|s| self.snapshot_json(s));
            return (200, current.unwrap_or(Value::Null));
        }
        let made = self.store_snapshot(&channel_id, rom_id, expected, &wanted, &parts, is_hardcore, "channel", device);
        let at = self.tick();
        if let Some(chan) = self.channels.iter_mut().find(|c| c.id == channel_id) {
            chan.current = Some(made);
            chan.updated = at;
            chan.is_hardcore = is_hardcore;
        }
        let snap = self.snapshots.iter().find(|s| s.id == made).cloned().expect("just stored");
        (201, self.snapshot_json(&snap))
    }

    /// Store one snapshot and whatever rows its carried parts make, answering its id.
    #[allow(clippy::too_many_arguments)]
    fn store_snapshot(
        &mut self,
        channel_id: &str,
        rom_id: i64,
        parent: Option<i64>,
        wanted: &Holds,
        parts: &HashMap<String, (String, Vec<u8>)>,
        is_hardcore: bool,
        kind: &'static str,
        device: Option<&str>,
    ) -> i64 {
        let at = self.tick();
        let save = wanted.save.as_ref().map(|(hash, shape, format)| {
            let existing = self.versions.iter().find(|v| v.rom_id == rom_id && v.content_hash == *hash).map(|v| v.id);
            let id = existing.unwrap_or_else(|| {
                let (name, bytes) = parts.get("save").cloned().unwrap_or_default();
                let id = self.next_id();
                self.versions.push(Version {
                    id,
                    rom_id,
                    file_name: name,
                    slot: Some(crate::sync::threads::AUTOSAVE.to_string()),
                    emulator: None,
                    content_hash: hash.clone(),
                    updated_at: at,
                    bytes,
                    origin: device.map(str::to_string),
                });
                id
            });
            (id, shape.clone(), format.clone())
        });
        let mut states: BTreeMap<String, BTreeMap<String, i64>> = BTreeMap::new();
        for (core, slots) in &wanted.bank {
            let mut taken = BTreeMap::new();
            for (slot, hash) in slots {
                // By hash across the game: a row another playthrough uploaded is adopted as it is.
                let existing = self.states.iter().find(|s| s.rom_id == rom_id && hash::file(&s.bytes) == *hash).map(|s| s.id);
                let id = existing.unwrap_or_else(|| {
                    let (name, bytes) = parts.get(&format!("state:{core}:{slot}")).cloned().unwrap_or_default();
                    let id = self.next_id();
                    self.states.push(State { id, rom_id, file_name: name, emulator: Some(core.clone()), updated_at: at, bytes, picture: None });
                    id
                });
                taken.insert(slot.clone(), id);
            }
            states.insert(core.clone(), taken);
        }
        let id = self.next_id();
        self.snapshots.push(Snap {
            id,
            channel: Some(channel_id.to_string()),
            parent,
            save,
            states,
            is_hardcore,
            kind,
            pinned: false,
            device: device.map(str::to_string),
            created: at,
        });
        // Seen of 5.5.2: a push that names its device is recorded in the new snapshot's `held_by`,
        // and one that does not leaves it empty.
        if let Some(device) = device
            && let Some(chan) = self.channels.iter_mut().find(|c| c.id == channel_id)
        {
            chan.held.insert(device.to_string(), id);
        }
        id
    }

    /// Another client advancing the channel: a snapshot of `bytes` on top of whatever is there.
    fn land(&mut self, channel_id: &str, rom_id: i64, bytes: &[u8]) -> i64 {
        let parent = self.channels.iter().find(|c| c.id == channel_id).and_then(|c| c.current);
        let held = parent.and_then(|id| self.snapshots.iter().find(|s| s.id == id)).map(|s| self.holds(s)).unwrap_or_default();
        let shape = if hash::zip_entries(bytes).is_some() { "MULTI" } else { "SINGLE" };
        let wanted = Holds { save: Some((hash::of_upload(bytes), shape.into(), "native".into())), bank: held.bank.clone() };
        let parts = HashMap::from([("save".to_string(), ("elsewhere.srm".to_string(), bytes.to_vec()))]);
        let made = self.store_snapshot(channel_id, rom_id, parent, &wanted, &parts, false, "channel", None);
        let at = self.tick();
        if let Some(chan) = self.channels.iter_mut().find(|c| c.id == channel_id) {
            chan.current = Some(made);
            chan.updated = at;
        }
        made
    }
}

/// Every part of a multipart body, by field name: each part's file name and bytes.
fn all_parts(headers: &str, body: &[u8]) -> HashMap<String, (String, Vec<u8>)> {
    let mut found = HashMap::new();
    let Some(separator) = boundary(headers) else { return found };
    let mut rest = body;
    while let Some(at) = position(rest, separator.as_bytes()) {
        rest = &rest[at + separator.len()..];
        let Some(head_end) = position(rest, b"\r\n\r\n") else { break };
        let head = String::from_utf8_lossy(&rest[..head_end]).to_string();
        let content = &rest[head_end + 4..];
        let end = position(content, separator.as_bytes()).map_or(content.len(), |e| e.saturating_sub(2));
        let field = head.split("name=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_string();
        let name = head.split("filename=\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_default().to_string();
        if !field.is_empty() {
            found.insert(field, (name, content[..end].to_vec()));
        }
    }
    found
}

/// A multipart body's boundary, as `--<boundary>`.
fn boundary(headers: &str) -> Option<String> {
    let content_type = headers.lines().filter_map(|l| l.split_once(':')).find(|(name, _)| name.trim().eq_ignore_ascii_case("content-type"))?.1;
    let boundary = content_type.split(';').find_map(|p| p.trim().strip_prefix("boundary="))?.trim_matches('"');
    Some(format!("--{boundary}"))
}

fn position(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// `a=1&b=x%20y` as pairs, with `%XX` and `+` turned back into what they stand for.
fn query_pairs(query: &str) -> HashMap<String, String> {
    fn unescape(text: &str) -> String {
        let mut out = Vec::with_capacity(text.len());
        let mut bytes = text.bytes();
        while let Some(byte) = bytes.next() {
            match byte {
                b'+' => out.push(b' '),
                b'%' => {
                    let pair = [bytes.next(), bytes.next()];
                    let hex = pair.iter().flatten().map(|&b| b as char).collect::<String>();
                    match u8::from_str_radix(&hex, 16) {
                        Ok(decoded) if hex.len() == 2 => out.push(decoded),
                        _ => {
                            out.push(b'%');
                            out.extend(hex.bytes());
                        }
                    }
                }
                other => out.push(other),
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }
    query.split('&').filter(|pair| !pair.is_empty()).map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (unescape(key), unescape(value))
    }).collect()
}

