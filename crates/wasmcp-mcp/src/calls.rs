//! Running `tools/call` invocations of one client (ADR 0016 decision 6).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use wasmcp_runtime::CancellationHandle;

/// The running calls of one STDIO connection, one HTTP session or the A2A gateway. Each owner
/// has its own instance, so a request id can never reach the call of another client.
#[derive(Debug, Default)]
pub(crate) struct RunningCalls {
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    next_key: u64,
    calls: HashMap<u64, (String, CancellationHandle)>,
}

impl RunningCalls {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers a call under a key made here; it stays cancellable until the returned guard
    /// is dropped.
    pub(crate) fn register(
        self: &Arc<Self>,
        request_id: String,
        cancel: CancellationHandle,
    ) -> RunningCall {
        let mut inner = self.lock();
        let key = inner.next_key;
        inner.next_key = key.wrapping_add(1);
        inner.calls.insert(key, (request_id, cancel));
        RunningCall {
            owner: Arc::clone(self),
            key,
        }
    }

    /// Cancels the calls of this owner with `request_id`; an unknown id has no effect.
    pub(crate) fn cancel(&self, request_id: &str) {
        for (id, cancel) in self.lock().calls.values() {
            if id == request_id {
                cancel.cancel();
            }
        }
    }
}

/// Registration of one running call; dropping it removes the entry.
#[derive(Debug)]
pub(crate) struct RunningCall {
    owner: Arc<RunningCalls>,
    key: u64,
}

impl Drop for RunningCall {
    fn drop(&mut self) {
        self.owner.lock().calls.remove(&self.key);
    }
}

/// Cancels a call when dropped. Held by the HTTP response, so a disconnect ends the call;
/// after a finished call it has no effect.
#[derive(Debug)]
pub(crate) struct CancelOnDrop(pub(crate) CancellationHandle);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // call-ownership AC-1: equal request ids of two owners do not meet, and entries do not leak
    #[test]
    fn test_calls_belong_to_one_owner() {
        let (a, b) = (
            Arc::new(RunningCalls::default()),
            Arc::new(RunningCalls::default()),
        );
        let (first, second, foreign) = (
            CancellationHandle::new(),
            CancellationHandle::new(),
            CancellationHandle::new(),
        );
        let first_call = a.register("1".to_owned(), first.clone());
        let second_call = a.register("1".to_owned(), second.clone());
        let _foreign_call = b.register("1".to_owned(), foreign.clone());

        // A finished call with a reused id does not take the entry of the running one with it.
        drop(first_call);
        a.cancel("1");
        assert!(!first.is_cancelled());
        assert!(second.is_cancelled());
        assert!(!foreign.is_cancelled());

        drop(second_call);
        assert!(a.lock().calls.is_empty());
    }
}
