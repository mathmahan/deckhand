//! A file lock let go the moment its holder is done with it.
//!
//! Closing a locked file is not enough. The lock lasts as long as any copy of the open file, and a
//! process being started has a copy of every one this process has open until it execs — a few
//! milliseconds in which a lock let go still looks held. A play marker looked at then would be passed
//! over, and if the game it is for is the one being launched, a new marker would be written over it
//! and the session it owed lost — see [`crate::launch::playing`]. Unlocking frees it whoever else has a copy.

use std::fs::File;
use std::ops::Deref;

/// A file this process has locked, unlocked outright when this is dropped.
#[derive(Debug)]
pub struct Locked(pub File);

impl Deref for Locked {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}
