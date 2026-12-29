//! HTTP/2 connection pool keyed by `(host, port)` with single-flight connect
//! coalescing.
//!
//! When dozens of concurrent subresource requests (e.g. parallel dynamic
//! webpack script chunks) burst onto a cold host, only a single leader task
//! performs the TCP+TLS+HTTP/2 handshake while all concurrent waiters coalesce
//! onto the resulting multiplexed `SendRequest` without redundant handshakes,
//! lost wakeups, or cancellation deadlocks.

use std::collections::HashMap;
use std::fmt::Display;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http2::client::SendRequest;
use tokio::sync::Notify;

/// Connection idle timeout — 5 minutes to avoid reconnection churn during scraping sessions.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Maximum wait rounds for a waiter when consecutive leaders are cancelled
/// mid-connect or evicted before the waiter wakes.
const MAX_WAITER_ROUNDS: usize = 4;

/// A pooled connection entry.
struct PoolEntry<T> {
    value: T,
    last_used: Instant,
}

/// Shared single-flight coordination state for one in-flight `(host, port)` connect.
struct InFlightSlot {
    notify: Notify,
    done: AtomicBool,
    error: Mutex<Option<String>>,
}

impl InFlightSlot {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            notify: Notify::new(),
            done: AtomicBool::new(false),
            error: Mutex::new(None),
        })
    }

    /// Race-free wait until the leader signals completion (success, error, or
    /// cancellation drop). Registers on `Notify` before checking `done`.
    async fn wait_done(&self) {
        let notified = self.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if !self.done.load(Ordering::SeqCst) {
            notified.await;
        }
    }
}

struct PoolState<T> {
    entries: HashMap<(String, u16), PoolEntry<T>>,
    in_flight: HashMap<(String, u16), Arc<InFlightSlot>>,
}

impl<T: Clone> PoolState<T> {
    fn get_live_and_touch(&mut self, key: &(String, u16)) -> Option<T> {
        let is_live = self
            .entries
            .get(key)
            .is_some_and(|entry| entry.last_used.elapsed() < IDLE_TIMEOUT);
        if is_live {
            if let Some(entry) = self.entries.get_mut(key) {
                entry.last_used = Instant::now();
                return Some(entry.value.clone());
            }
        } else {
            self.entries.remove(key);
        }
        None
    }
}

/// RAII single-flight leader guard for `(host, port)`.
///
/// - Call [`Self::finish`] on successful connect to insert the sender into the
///   pool BEFORE waking waiters so all waiters immediately observe a cache hit.
/// - Call [`Self::finish_err`] on connect failure to propagate the failure to
///   waiting tasks without triggering sequential thundering-herd retries.
/// - Dropping the guard without calling `finish` or `finish_err` (e.g. future
///   cancellation or panic) removes the in-flight entry and wakes all waiters
///   so another task can immediately promote to leader with zero deadlocks.
pub struct ConnectLeaderGuard<T: Clone = SendRequest<Bytes>> {
    inner: Arc<Mutex<PoolState<T>>>,
    key: (String, u16),
    slot: Arc<InFlightSlot>,
    completed: bool,
}

impl<T: Clone> ConnectLeaderGuard<T> {
    fn remove_in_flight_locked(&self, state: &mut PoolState<T>) {
        if state
            .in_flight
            .get(&self.key)
            .is_some_and(|cur| Arc::ptr_eq(cur, &self.slot))
        {
            state.in_flight.remove(&self.key);
        }
    }

    /// Publish the established connection into the pool and wake all waiters.
    pub fn finish(mut self, value: T) {
        self.completed = true;
        {
            let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            state.entries.insert(
                self.key.clone(),
                PoolEntry {
                    value,
                    last_used: Instant::now(),
                },
            );
            self.remove_in_flight_locked(&mut state);
        }
        self.slot.done.store(true, Ordering::SeqCst);
        self.slot.notify.notify_waiters();
    }

    /// Record a leader connect failure, clear the in-flight slot, and wake all waiters.
    pub fn finish_err(mut self, err_msg: String) {
        self.completed = true;
        *self.slot.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(err_msg);
        {
            let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.remove_in_flight_locked(&mut state);
        }
        self.slot.done.store(true, Ordering::SeqCst);
        self.slot.notify.notify_waiters();
    }
}

impl<T: Clone> Drop for ConnectLeaderGuard<T> {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        {
            let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.remove_in_flight_locked(&mut state);
        }
        self.slot.done.store(true, Ordering::SeqCst);
        self.slot.notify.notify_waiters();
    }
}

/// Outcome of [`ConnectionPool::acquire_connect_slot`].
pub enum ConnectSlot<T: Clone = SendRequest<Bytes>> {
    /// Warm cached sender already available in the pool.
    Cached(T),
    /// Caller won leadership and must perform the connect using the guard.
    Leader(ConnectLeaderGuard<T>),
    /// The in-flight leader failed with the reported error message.
    LeaderFailed(String),
}

enum SlotStep<T: Clone> {
    Cached(T),
    Leader(ConnectLeaderGuard<T>),
    Wait(Arc<InFlightSlot>),
}

/// Generic single-flight connection pool core backing [`ConnectionPool`].
#[derive(Clone)]
struct SingleFlightPool<T: Clone> {
    inner: Arc<Mutex<PoolState<T>>>,
}

impl<T: Clone> SingleFlightPool<T> {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(PoolState {
                entries: HashMap::new(),
                in_flight: HashMap::new(),
            })),
        }
    }

    fn get(&self, host: &str, port: u16) -> Option<T> {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = (host.to_string(), port);
        if let Some(entry) = state.entries.get(&key) {
            if entry.last_used.elapsed() < IDLE_TIMEOUT {
                return Some(entry.value.clone());
            }
            state.entries.remove(&key);
        }
        None
    }

    fn put(&self, host: &str, port: u16, value: T) {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.insert(
            (host.to_string(), port),
            PoolEntry {
                value,
                last_used: Instant::now(),
            },
        );
    }

    fn touch(&self, host: &str, port: u16) {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = state.entries.get_mut(&(host.to_string(), port)) {
            entry.last_used = Instant::now();
        }
    }

    fn cleanup(&self) {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state
            .entries
            .retain(|_, entry| entry.last_used.elapsed() < IDLE_TIMEOUT);
    }

    fn evict(&self, host: &str, port: u16) {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.remove(&(host.to_string(), port));
    }

    async fn acquire_connect_slot(&self, host: &str, port: u16) -> ConnectSlot<T> {
        let key = (host.to_string(), port);
        for round in 0..=MAX_WAITER_ROUNDS {
            let step = {
                let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(val) = state.get_live_and_touch(&key) {
                    SlotStep::Cached(val)
                } else if let Some(slot) = state.in_flight.get(&key) {
                    SlotStep::Wait(Arc::clone(slot))
                } else {
                    let slot = InFlightSlot::new();
                    state.in_flight.insert(key.clone(), Arc::clone(&slot));
                    SlotStep::Leader(ConnectLeaderGuard {
                        inner: Arc::clone(&self.inner),
                        key: key.clone(),
                        slot,
                        completed: false,
                    })
                }
            };

            match step {
                SlotStep::Cached(val) => return ConnectSlot::Cached(val),
                SlotStep::Leader(guard) => return ConnectSlot::Leader(guard),
                SlotStep::Wait(slot) => {
                    slot.wait_done().await;
                    if let Some(err_msg) =
                        slot.error.lock().unwrap_or_else(|e| e.into_inner()).clone()
                    {
                        return ConnectSlot::LeaderFailed(err_msg);
                    }
                    if round == MAX_WAITER_ROUNDS {
                        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(val) = state.get_live_and_touch(&key) {
                            return ConnectSlot::Cached(val);
                        }
                    }
                }
            }
        }
        ConnectSlot::LeaderFailed(format!(
            "single-flight connect retry limit ({MAX_WAITER_ROUNDS}) exceeded for {host}:{port}"
        ))
    }

    async fn get_or_connect<F, Fut, E, M>(
        &self,
        host: &str,
        port: u16,
        connect: F,
        map_leader_err: M,
    ) -> Result<T, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
        E: Display,
        M: FnOnce(String) -> E,
    {
        match self.acquire_connect_slot(host, port).await {
            ConnectSlot::Cached(val) => Ok(val),
            ConnectSlot::LeaderFailed(msg) => Err(map_leader_err(msg)),
            ConnectSlot::Leader(guard) => match connect().await {
                Ok(val) => {
                    guard.finish(val.clone());
                    Ok(val)
                }
                Err(err) => {
                    guard.finish_err(err.to_string());
                    Err(err)
                }
            },
        }
    }
}

/// Connection pool for HTTP/2 multiplexing with per-`(host, port)` single-flight
/// connect coalescing.
#[derive(Clone)]
pub struct ConnectionPool {
    pool: SingleFlightPool<SendRequest<Bytes>>,
}

impl ConnectionPool {
    pub fn new() -> Self {
        Self {
            pool: SingleFlightPool::new(),
        }
    }

    /// Try to get an existing HTTP/2 sender for the given host.
    /// Returns `None` if no connection exists or the existing one is stale.
    pub async fn get(&self, host: &str, port: u16) -> Option<SendRequest<Bytes>> {
        self.pool.get(host, port)
    }

    /// Store an HTTP/2 sender in the pool.
    pub async fn put(&self, host: &str, port: u16, sender: SendRequest<Bytes>) {
        self.pool.put(host, port, sender);
    }

    /// Update the last-used timestamp for a connection.
    pub async fn touch(&self, host: &str, port: u16) {
        self.pool.touch(host, port);
    }

    /// Remove stale connections.
    pub async fn cleanup(&self) {
        self.pool.cleanup();
    }

    /// Explicitly evict a connection from the pool — used when we detect it
    /// has been closed by the server (GOAWAY / broken pipe / etc.).
    pub async fn evict(&self, host: &str, port: u16) {
        self.pool.evict(host, port);
    }

    /// Acquire a cached sender or single-flight leader slot for `(host, port)`.
    pub async fn acquire_connect_slot(
        &self,
        host: &str,
        port: u16,
    ) -> ConnectSlot<SendRequest<Bytes>> {
        self.pool.acquire_connect_slot(host, port).await
    }

    /// Return a pooled sender for `(host, port)` or coalesce concurrent callers
    /// onto a single leader invocation of `connect`.
    pub async fn get_or_connect<F, Fut, E, M>(
        &self,
        host: &str,
        port: u16,
        connect: F,
        map_leader_err: M,
    ) -> Result<SendRequest<Bytes>, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<SendRequest<Bytes>, E>>,
        E: Display,
        M: FnOnce(String) -> E,
    {
        self.pool
            .get_or_connect(host, port, connect, map_leader_err)
            .await
    }
}

impl Default for ConnectionPool {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::SingleFlightPool;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::sync::Notify;

    #[tokio::test]
    async fn coalesces_32_concurrent_connects_to_single_leader() {
        let pool: SingleFlightPool<usize> = SingleFlightPool::new();
        let connect_calls = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::with_capacity(32);

        for _ in 0..32 {
            let p = pool.clone();
            let calls = Arc::clone(&connect_calls);
            handles.push(tokio::spawn(async move {
                p.get_or_connect(
                    "abs.twimg.com",
                    443,
                    || async move {
                        let id = calls.fetch_add(1, Ordering::SeqCst) + 1;
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        Ok::<usize, String>(id)
                    },
                    |e| e,
                )
                .await
            }));
        }

        for h in handles {
            let val = h.await.expect("task join").expect("connect ok");
            assert_eq!(val, 1, "all 32 callers must share the single leader sender");
        }
        assert_eq!(connect_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn leader_failure_wakes_all_waiters_without_deadlock() {
        let pool: SingleFlightPool<usize> = SingleFlightPool::new();
        let connect_calls = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::with_capacity(16);

        for _ in 0..16 {
            let p = pool.clone();
            let calls = Arc::clone(&connect_calls);
            handles.push(tokio::spawn(async move {
                p.get_or_connect(
                    "broken.example",
                    443,
                    || async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        Err::<usize, String>("ALPN negotiated http/1.1, not h2".into())
                    },
                    |e| e,
                )
                .await
            }));
        }

        for h in handles {
            let err = h.await.expect("task join").expect_err("must fail cleanly");
            assert!(err.contains("http/1.1"), "unexpected error: {err}");
        }
        assert_eq!(connect_calls.load(Ordering::SeqCst), 1);

        // Subsequent request after the failed wave must be free to retry.
        let recovered = pool
            .get_or_connect(
                "broken.example",
                443,
                || async { Ok::<usize, String>(77) },
                |e| e,
            )
            .await
            .expect("retry after failed wave must succeed");
        assert_eq!(recovered, 77);
    }

    #[tokio::test]
    async fn cancelled_leader_promotes_waiter_without_deadlock() {
        let pool: SingleFlightPool<usize> = SingleFlightPool::new();
        let leader_started = Arc::new(Notify::new());
        let connect_calls = Arc::new(AtomicUsize::new(0));

        let p_leader = pool.clone();
        let started = Arc::clone(&leader_started);
        let calls_l = Arc::clone(&connect_calls);
        let leader_task = tokio::spawn(async move {
            p_leader
                .get_or_connect(
                    "cancel.example",
                    443,
                    || async move {
                        calls_l.fetch_add(1, Ordering::SeqCst);
                        started.notify_one();
                        tokio::time::sleep(Duration::from_secs(60)).await;
                        Ok::<usize, String>(1)
                    },
                    |e| e,
                )
                .await
        });

        leader_started.notified().await;

        let p_waiter = pool.clone();
        let calls_w = Arc::clone(&connect_calls);
        let waiter_task = tokio::spawn(async move {
            p_waiter
                .get_or_connect(
                    "cancel.example",
                    443,
                    || async move {
                        let id = calls_w.fetch_add(1, Ordering::SeqCst) + 1;
                        Ok::<usize, String>(id)
                    },
                    |e| e,
                )
                .await
        });

        // Give the waiter a tick to park on the leader's in-flight slot, then abort leader.
        tokio::time::sleep(Duration::from_millis(15)).await;
        leader_task.abort();
        let _ = leader_task.await;

        let val = tokio::time::timeout(Duration::from_secs(2), waiter_task)
            .await
            .expect("waiter must not deadlock after leader abort")
            .expect("waiter join")
            .expect("waiter promotes and succeeds");
        assert_eq!(val, 2);
        assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn distinct_hosts_connect_concurrently_without_global_serialization() {
        let pool: SingleFlightPool<String> = SingleFlightPool::new();
        let start = Instant::now();
        let hosts = ["a.example", "b.example", "c.example", "d.example"];
        let mut handles = Vec::new();

        for host in hosts {
            let p = pool.clone();
            handles.push(tokio::spawn(async move {
                p.get_or_connect(
                    host,
                    443,
                    || async move {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        Ok::<String, String>(host.to_string())
                    },
                    |e| e,
                )
                .await
            }));
        }

        for (host, h) in hosts.into_iter().zip(handles) {
            assert_eq!(h.await.expect("join").expect("ok"), host);
        }
        assert!(
            start.elapsed() < Duration::from_millis(320),
            "4 distinct hosts must connect in parallel, took {:?}",
            start.elapsed()
        );
    }
}
