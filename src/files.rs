//! Writing files so that a crash or a power cut leaves the old one or the new one, never half of one.

use std::fs;
use std::path::{Path, PathBuf};

/// Write `bytes` to `path` through a temporary file beside it, so a crash mid-write never leaves a
/// half-written save — or index — where the whole one was.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut temp = path.as_os_str().to_owned();
    temp.push(".deckhand-part");
    let temp = PathBuf::from(temp);
    // On the disk before it replaces the old copy: a rename that lands before the data would leave
    // an empty save after a power cut — a Deck's battery running out mid-sync, say.
    let mut file = fs::File::create(&temp)?;
    std::io::Write::write_all(&mut file, bytes)?;
    file.sync_all()?;
    drop(file);
    move_over(&temp, path).inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

/// Move the file `from`, whole and on the disk, over `to` beside it in one step.
pub fn move_over(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)?;
    // The rename on the disk too, not only the bytes it points at. A save whose rename is still in
    // the air when a Deck's battery goes flat comes back as the old file — while the index entry
    // written just after it, in another folder and so another batch of the journal, can be there
    // saying the new one is. The next sync would read the old save as progress made here and push it
    // over the newer one on RomM. A filesystem that will not open a directory for this (Windows)
    // is left as it was.
    if let Some(dir) = to.parent() {
        let _ = fs::File::open(dir).and_then(|dir| dir.sync_all());
    }
    Ok(())
}
