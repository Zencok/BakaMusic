//! Per-context cancellation. Register before returning a JS promise so cancelling
//! immediately also works before the native future has ever been polled.
use futures_util::future::{AbortHandle, AbortRegistration};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Clone, Default)]
pub(super) struct Cancellations(Arc<Mutex<HashMap<u64, Arc<AbortHandle>>>>);

pub(super) struct Registration {
    owner: Cancellations,
    id: u64,
    handle: Arc<AbortHandle>,
}

impl Cancellations {
    pub fn cancel_all(&self) {
        for handle in self.0.lock().unwrap().values() {
            handle.abort();
        }
    }

    pub fn register(&self, id: u64) -> (Registration, AbortRegistration) {
        let (handle, registration) = AbortHandle::new_pair();
        let handle = Arc::new(handle);
        if let Some(previous) = self.0.lock().unwrap().insert(id, handle.clone()) {
            previous.abort();
        }
        (
            Registration {
                owner: self.clone(),
                id,
                handle,
            },
            registration,
        )
    }

    pub fn cancel(&self, id: u64) {
        if let Some(handle) = self.0.lock().unwrap().get(&id) {
            handle.abort();
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut requests = self.owner.0.lock().unwrap();
        // Reusing a raw native ID aborts its predecessor. Its eventual cleanup
        // must not remove the newer request's cancellation handle.
        if requests
            .get(&self.id)
            .is_some_and(|handle| Arc::ptr_eq(handle, &self.handle))
        {
            requests.remove(&self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::future::Abortable;

    #[test]
    fn replaced_registration_cleanup_preserves_successor_cancellation() {
        let requests = Cancellations::default();
        let (first_guard, first) = requests.register(7);
        let first = Abortable::new(std::future::pending::<()>(), first);
        let (second_guard, second) = requests.register(7);
        let second = Abortable::new(std::future::pending::<()>(), second);
        assert!(first.is_aborted());
        assert!(!second.is_aborted());
        drop(first_guard);
        requests.cancel(7);
        assert!(second.is_aborted());
        drop(second_guard);
        assert!(requests.0.lock().unwrap().is_empty());
    }

    #[test]
    fn stale_guard_cannot_remove_a_later_reuse_after_successor_finishes() {
        let requests = Cancellations::default();
        let (stale, _) = requests.register(7);
        let (finished, _) = requests.register(7);
        drop(finished);
        assert!(requests.0.lock().unwrap().is_empty());
        let (latest_guard, latest) = requests.register(7);
        let latest = Abortable::new(std::future::pending::<()>(), latest);
        drop(stale);
        requests.cancel(7);
        assert!(latest.is_aborted());
        drop(latest_guard);
        requests.cancel(7);
        assert!(requests.0.lock().unwrap().is_empty());
    }
}
