//! Async SingleFlight request coalescing matching Go's `requestGroup[T]`.
//!
//! Concurrent callers sharing a key share one in-flight future. If one caller drops/cancels,
//! remaining callers keep waiting; only when the last waiter leaves is the underlying task aborted.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub trait GroupError: Clone + Send + Sync + 'static {
    fn aborted() -> Self;
}

impl GroupError for String {
    fn aborted() -> Self {
        "request aborted".to_string()
    }
}

impl GroupError for Arc<crate::error::QqError> {
    fn aborted() -> Self {
        Arc::new(crate::error::QqError::Message("request aborted".into()))
    }
}

#[derive(Debug)]
enum CallState<T, E> {
    Running,
    Done(Result<T, E>),
}

impl<T: Clone, E: Clone> Clone for CallState<T, E> {
    fn clone(&self) -> Self {
        match self {
            Self::Running => Self::Running,
            Self::Done(res) => Self::Done(res.clone()),
        }
    }
}

struct InFlight<T: Clone, E: Clone> {
    waiters: usize,
    completed: bool,
    tx: watch::Sender<CallState<T, E>>,
    handle: Option<JoinHandle<()>>,
}

pub struct RequestGroup<T: Clone + Send + Sync + 'static, E: GroupError = String> {
    calls: Arc<Mutex<HashMap<String, Arc<Mutex<InFlight<T, E>>>>>>,
}

impl<T: Clone + Send + Sync + 'static, E: GroupError> Default for RequestGroup<T, E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone + Send + Sync + 'static, E: GroupError> RequestGroup<T, E> {
    pub fn new() -> Self {
        Self {
            calls: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn do_with<F, Fut>(&self, key: String, load: F) -> Result<T, E>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, E>> + Send + 'static,
    {
        let (call_arc, mut rx) = {
            let mut map = self.calls.lock();
            if let Some(existing) = map.get(&key) {
                let mut entry = existing.lock();
                entry.waiters += 1;
                let rx = entry.tx.subscribe();
                drop(entry);
                (Arc::clone(existing), rx)
            } else {
                let (tx, rx) = watch::channel(CallState::Running);
                let call = Arc::new(Mutex::new(InFlight {
                    waiters: 1,
                    completed: false,
                    tx: tx.clone(),
                    handle: None,
                }));
                map.insert(key.clone(), Arc::clone(&call));
                let calls_map = Arc::clone(&self.calls);
                let call_bg = Arc::clone(&call);
                let key_bg = key.clone();
                let handle = tokio::spawn(async move {
                    let result = load().await;
                    {
                        let mut map = calls_map.lock();
                        if let Some(current) = map.get(&key_bg) {
                            if Arc::ptr_eq(current, &call_bg) {
                                map.remove(&key_bg);
                            }
                        }
                    }
                    let mut entry = call_bg.lock();
                    entry.completed = true;
                    let _ = entry.tx.send(CallState::Done(result));
                });
                call.lock().handle = Some(handle);
                (call, rx)
            }
        };

        struct WaiterGuard<T: Clone + Send + Sync + 'static, E: GroupError> {
            key: String,
            calls: Arc<Mutex<HashMap<String, Arc<Mutex<InFlight<T, E>>>>>>,
            call: Arc<Mutex<InFlight<T, E>>>,
            finished: bool,
        }

        impl<T: Clone + Send + Sync + 'static, E: GroupError> Drop for WaiterGuard<T, E> {
            fn drop(&mut self) {
                if self.finished {
                    return;
                }
                let mut map = self.calls.lock();
                let mut entry = self.call.lock();
                if !entry.completed {
                    entry.waiters = entry.waiters.saturating_sub(1);
                    if entry.waiters == 0 {
                        if let Some(current) = map.get(&self.key) {
                            if Arc::ptr_eq(current, &self.call) {
                                map.remove(&self.key);
                            }
                        }
                        if let Some(handle) = entry.handle.take() {
                            handle.abort();
                        }
                    }
                }
            }
        }

        let mut guard = WaiterGuard {
            key,
            calls: Arc::clone(&self.calls),
            call: call_arc,
            finished: false,
        };

        loop {
            let state = rx.borrow_and_update().clone();
            if let CallState::Done(res) = state {
                guard.finished = true;
                return res;
            }
            if rx.changed().await.is_err() {
                guard.finished = true;
                return Err(E::aborted());
            }
        }
    }

    pub fn in_flight_waiters(&self, key: &str) -> usize {
        let map = self.calls.lock();
        map.get(key).map(|c| c.lock().waiters).unwrap_or(0)
    }
}
