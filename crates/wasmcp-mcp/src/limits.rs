//! Periodic sweeper for bounded host stores (requirements §10.3, ADR 0011 decision 3).

use std::sync::Weak;
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use wasmcp_policy::Sweep;

/// Spawns one task that calls [`Sweep::sweep`] on every store each `interval`.
///
/// The task holds only weak references, so it never keeps a stopped server alive; stores
/// that are gone are dropped from the list, and the task ends when none is left.
/// `interval` is at least one second (a zero interval would make `tokio::time::interval` panic).
pub fn spawn_sweeper(interval: Duration, mut stores: Vec<Weak<dyn Sweep>>) -> JoinHandle<()> {
    let interval = interval.max(Duration::from_secs(1));
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // The first tick completes immediately; skip it so the first sweep runs after
        // `interval`.
        ticker.tick().await;
        while !stores.is_empty() {
            ticker.tick().await;
            stores.retain(|weak| match weak.upgrade() {
                Some(store) => {
                    store.sweep();
                    true
                }
                None => false,
            });
        }
    })
}
