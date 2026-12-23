//! A save that changed on both sides, and who decides which one is kept.

use std::time::SystemTime;

/// A save that changed on both sides since they last agreed, as it is put to whoever decides.
#[derive(Debug, Clone)]
pub struct Conflict {
    /// The save's file name — `Golden Tactics (USA).srm`, `Golden Tactics (USA).state2`.
    pub name: String,
    pub local_time: Option<SystemTime>,
    pub remote_time: Option<SystemTime>,
    pub local_bytes: u64,
    /// Which side is newer by the clocks — what is kept when nobody is asked.
    pub newer: Choice,
}

/// Which side of a [`Conflict`] is kept. The other is never lost: RomM keeps its copy in the game's
/// history, and this device's goes to `save-backups/` first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Local,
    Remote,
}

/// Something that answers a [`Conflict`] — the window's chooser, around a launch.
pub type Resolver = std::sync::Arc<dyn Fn(Conflict) -> std::pin::Pin<Box<dyn std::future::Future<Output = Choice> + Send>> + Send + Sync>;

tokio::task_local! {
    /// The resolver for a sync running inside [`with_resolver`]. Everything else — a sweep, the
    /// launch wrapper — keeps the newer side without asking: nobody is there to ask.
    static RESOLVER: Resolver;
}

/// Run `work` with conflicts put to `resolver`.
pub async fn with_resolver<F: std::future::Future>(resolver: Resolver, work: F) -> F::Output {
    RESOLVER.scope(resolver, work).await
}

/// A resolver that keeps RomM's side of every conflict, asking nobody: for a launch of a version whose
/// saves here are another's — see [`super::places::Taken::borrowed`].
pub fn take_romms() -> Resolver {
    std::sync::Arc::new(|_| Box::pin(async { Choice::Remote }))
}

/// Decide a conflict: the resolver in scope if there is one, else the newer side. Unknown times keep
/// this device's — RomM holds the other in its history regardless.
pub(super) async fn choose(name: &str, local_time: Option<SystemTime>, remote_time: Option<SystemTime>, local_bytes: u64) -> Choice {
    let newer = if matches!((remote_time, local_time), (Some(r), Some(l)) if r > l) { Choice::Remote } else { Choice::Local };
    let conflict = Conflict { name: name.to_string(), local_time, remote_time, local_bytes, newer };
    match RESOLVER.try_with(|r| r.clone()) {
        Ok(resolver) => resolver(conflict).await,
        Err(_) => newer,
    }
}
