//! The channel a game's save goes through on RomM, and the gate that says there are any.

use std::collections::HashMap;
use std::path::Path;

use super::threads::Thread;
use super::{channels, describe};
use crate::config::Connection;
use crate::romm::RommClient;
use crate::romm::models::ChannelKey;

/// The channel a game's save goes through, as the key RomM files it by.
///
/// Save sync needs RomM 5.5 or later, where a game's save is a channel's newest snapshot. A server
/// before that has no channels at all, and there is no second engine behind this one any more: the
/// sync fails, saying so, and nothing on this device is touched.
///
/// The key is the game's as RomM files it: one of its files, chosen by RomM's own rule, or the game
/// itself for a physical one — see [`crate::romm::models::RomDetail::channel_key`]. A game RomM
/// holds no file for and does not call physical has nowhere to hang a channel, which is a failure
/// too: there is nothing left to write such a save to.
///
/// One `GET /api/roms/{id}` per sync, which a launch can afford. A whole-device sweep cannot — it
/// would be one per game — so it takes the channel from [`channels::Agreed`] where a game has
/// synced before, and asks only about the games that have not; see [`with_channel_keys`].
pub(super) async fn save_route(client: &RommClient, conn: &Connection, rom_id: i64) -> Result<ChannelKey, String> {
    needs_channels(client, conn).await?;
    channel_key_of(client, conn, rom_id)
        .await?
        .ok_or_else(|| "RomM holds no file of this game for its save channel to hang off".to_string())
}

/// What a sync says when RomM is too old for save channels.
pub const NEEDS_5_5: &str =
    "Save sync needs RomM 5.5 or later, where a game's saves are a playthrough's. This server has no \
     save channels, so nothing was sent or changed here.";

/// That this RomM has save channels, from the one block that says so — the gate every sync passes.
async fn needs_channels(client: &RommClient, conn: &Connection) -> Result<(), String> {
    let sync = client
        .save_sync(conn)
        .await
        .map_err(|e| format!("Could not ask RomM what its save sync can do: {}", describe(&e)))?;
    sync.map(|_| ()).ok_or_else(|| NEEDS_5_5.to_string())
}

/// The channel key for one game, asked of RomM. None for a game RomM holds no file of and does not
/// call physical, which has nowhere to hang a channel.
async fn channel_key_of(client: &RommClient, conn: &Connection, rom_id: i64) -> Result<Option<ChannelKey>, String> {
    // A version is one file, and its id says which.
    if let Some(key) = crate::downloads::patched::key_of(rom_id) {
        return Ok(Some(key));
    }
    Ok(client
        .fetch_rom_detail(conn, rom_id)
        .await
        .map_err(|e| format!("Could not read the game on RomM: {}", describe(&e)))?
        .channel_key())
}

/// Each of `threads` with the channel key for its game, and a note for any game that has none.
///
/// A channel hangs off one of a game's files, and only `GET /api/roms/{id}` says which files a game
/// has — so a sweep that asked after every game would be one request per game, every time. It does
/// not have to: the key is kept with the agreement a sync records
/// ([`channels::Agreed::key`]), so once a game has synced through its channel the answer is on
/// disk. Only a game that has not is asked about, a few at a time.
pub(super) async fn with_channel_keys(
    client: &RommClient,
    conn: &Connection,
    store: &Path,
    threads: Vec<Thread>,
    banks: &HashMap<i64, channels::Here>,
) -> (Vec<channels::Job>, Vec<String>) {
    use futures::StreamExt;

    let memory = channels::Memory::load(store.join(channels::MEMORY_FILE));
    let mut known: HashMap<i64, ChannelKey> = HashMap::new();
    for thread in &threads {
        if let Some(key) = memory.of(thread).and_then(|a| a.key_for(thread.rom_id, thread.stamp.as_ref())) {
            known.insert(thread.rom_id, key);
        }
    }
    let mut ask: Vec<i64> = threads.iter().map(|t| t.rom_id).filter(|id| !known.contains_key(id)).collect();
    ask.sort_unstable();
    ask.dedup();
    let found: Vec<(i64, Result<Option<ChannelKey>, String>)> = futures::stream::iter(ask)
        .map(|rom_id| async move { (rom_id, channel_key_of(client, conn, rom_id).await) })
        .buffer_unordered(crate::romm::FETCH_PARALLELISM)
        .collect()
        .await;

    let mut notes = Vec::new();
    for (rom_id, key) in found {
        match key {
            Ok(Some(key)) => {
                known.insert(rom_id, key);
            }
            Ok(None) => notes.push(format!("rom {rom_id}: RomM holds no file of it for its save channel to hang off")),
            Err(why) => notes.push(format!("rom {rom_id}: {why}")),
        }
    }
    let mut of_channel = Vec::with_capacity(threads.len());
    for thread in threads {
        match known.get(&thread.rom_id) {
            Some(key) => {
                let states = banks.get(&thread.rom_id).cloned();
                of_channel.push(channels::Job { thread, key: *key, states });
            }
            // Its game has a note above already; the save stays as it is rather than going up
            // outside every channel.
            None => continue,
        }
    }
    (of_channel, notes)
}
