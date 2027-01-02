//! HTTP/2 connection pool keyed by `(host, port)` with single-flight connect
//! coalescing and generation-guarded eviction.
//!
//! When dozens of concurrent subresource requests (e.g. parallel dynamic
//! webpack script chunks) burst onto a cold host, only a single leader task
//! performs the TCP+TLS+HTTP/2 handshake while all concurrent waiters coalesce
//! onto the resulting multiplexed `SendRequest` without redundant handshakes,
//! lost wakeups, or cancellation deadlocks.
//!
//! Each pooled connection carries a monotonically increasing `generation: u64`
//! so stale concurrent failures or exiting H2 driver tasks only evict the exact
//! connection generation they observed via [`ConnectionPool::evict_if_generation`],
//! never evicting a freshly established replacement connection.

use std::collections::HashMap;
use std::fmt::Display;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http2::client::SendRequest;
use tokio::sync::Notify;
use tokio::time::{Instant as TokioInstant, timeout_at};

use super::lock::lock;

/// Connection idle timeout — 5 minutes to avoid reconnection churn during scraping sessions.
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// Maximum wait rounds for a waiter when consecutive leaders are cancelled
/// mid-connect or evicted before the waiter wakes.
const MAX_WAITER_ROUNDS: usize = 4;

/// How long the others wait for the leader until one of them connects as well.
/// The leader may be in a tab whose scripts take all the time of its thread.
const PATIENCE: Duration = Duration::from_secs(3);

/// A pooled connection entry tagged with its unique monotonic generation ID.
struct PoolEntry<T> {
    value: T,
    generation: u64,
    last_used: Instant,
}

/// Shared single-flight coordination state for one in-flight `(host, port)` connect.
struct InFlightSlot {
    notify: Notify,
    done: AtomicBool,
    error: Mutex<Option<String>>,
    /// When the last one began to connect.
    began: Mutex<TokioInstant>,
}

impl InFlightSlot {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            notify: Notify::new(),
            done: AtomicBool::new(false),
            error: Mutex::new(None),
            began: Mutex::new(TokioInstant::now()),
        })
    }

    /// Race-free wait until a leader signals completion (success, error, or
    /// cancellation drop). Registers on `Notify` before checking `done`.
    ///
    /// Returns `false` if that takes too long. Then the caller becomes another
    /// leader for the same slot.
    async fn wait_done(&self) -> bool {
        let notified = self.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        while !self.done.load(Ordering::SeqCst) {
            let end = *lock(&self.began) + PATIENCE;
            if timeout_at(end, notified.as_mut()).await.is_ok() {
                return true;
            }
            let mut began = lock(&self.began);
            if began.elapsed() >= PATIENCE {
                *began = TokioInstant::now();
                return false;
            }
        }
        true
    }
}

struct PoolState<T> {
    entries: HashMap<(String, u16), PoolEntry<T>>,
    in_flight: HashMap<(String, u16), Arc<InFlightSlot>>,
    next_generation: u64,
}

impl<T: Clone> PoolState<T> {
    fn alloc_generation(&mut self) -> u64 {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.saturating_add(1).max(1);
        generation
    }

    fn get_live_and_touch(&mut self, key: &(String, u16)) -> Option<(T, u64)> {
        let is_live = self
            .entries
            .get(key)
            .is_some_and(|entry| entry.last_used.elapsed() < IDLE_TIMEOUT);
        if is_live {
            if let Some(entry) = self.entries.get_mut(key) {
                entry.last_used = Instant::now();
                return Some((entry.value.clone(), entry.generation));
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
///   pool (returning its assigned monotonic `generation`) BEFORE waking waiters
///   so all waiters immediately observe a cache hit.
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
    /// What `connect` brings, or the connection of another leader if there is one
    /// earlier. Whoever has lost its patience may still be the slower one.
    pub async fn race<C>(&self, connect: impl Future<Output = C>) -> Result<C, (T, u64)> {
        tokio::select! {
            biased;
            connection = self.outrun() => Err(connection),
            connected = connect => Ok(connected),
        }
    }

    async fn outrun(&self) -> (T, u64) {
        loop {
            let notified = self.slot.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(connection) = lock(&self.inner).get_live_and_touch(&self.key) {
                return connection;
            }
            notified.await;
        }
    }

    fn remove_in_flight_locked(&self, state: &mut PoolState<T>) {
        if state
            .in_flight
            .get(&self.key)
            .is_some_and(|cur| Arc::ptr_eq(cur, &self.slot))
        {
            state.in_flight.remove(&self.key);
        }
    }

    /// Publish the established connection into the pool, wake all waiters, and
    /// return its assigned monotonic generation ID.
    pub fn finish(mut self, value: T) -> u64 {
        self.completed = true;
        let generation = {
            let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let generation = state.alloc_generation();
            state.entries.insert(
                self.key.clone(),
                PoolEntry {
                    value,
                    generation,
                    last_used: Instant::now(),
                },
            );
            self.remove_in_flight_locked(&mut state);
            generation
        };
        self.slot.done.store(true, Ordering::SeqCst);
        self.slot.notify.notify_waiters();
        generation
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
    /// Warm cached sender and its generation ID already available in the pool.
    Cached(T, u64),
    /// Caller won leadership and must perform the connect using the guard.
    Leader(ConnectLeaderGuard<T>),
    /// The in-flight leader failed with the reported error message.
    LeaderFailed(String),
}

enum SlotStep<T: Clone> {
    Cached(T, u64),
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
                next_generation: 1,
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

    fn put(&self, host: &str, port: u16, value: T) -> u64 {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let generation = state.alloc_generation();
        state.entries.insert(
            (host.to_string(), port),
            PoolEntry {
                value,
                generation,
                last_used: Instant::now(),
            },
        );
        generation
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

    fn evict_if_generation(&self, host: &str, port: u16, generation: u64) -> bool {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let key = (host.to_string(), port);
        if state
            .entries
            .get(&key)
            .is_some_and(|entry| entry.generation == generation)
        {
            state.entries.remove(&key);
            true
        } else {
            false
        }
    }

    async fn acquire_connect_slot(&self, host: &str, port: u16) -> ConnectSlot<T> {
        let key = (host.to_string(), port);
        for _ in 0..=MAX_WAITER_ROUNDS {
            let step = {
                let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some((val, generation)) = state.get_live_and_touch(&key) {
                    SlotStep::Cached(val, generation)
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
                SlotStep::Cached(val, generation) => return ConnectSlot::Cached(val, generation),
                SlotStep::Leader(guard) => return ConnectSlot::Leader(guard),
                SlotStep::Wait(slot) => {
                    if !slot.wait_done().await {
                        return ConnectSlot::Leader(ConnectLeaderGuard {
                            inner: Arc::clone(&self.inner),
                            key,
                            slot,
                            completed: false,
                        });
                    }
                    // One of two leaders may have failed.
                    if let Some((val, generation)) = lock(&self.inner).get_live_and_touch(&key) {
                        return ConnectSlot::Cached(val, generation);
                    }
                    if let Some(err_msg) = lock(&slot.error).clone() {
                        return ConnectSlot::LeaderFailed(err_msg);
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
    ) -> Result<(T, u64), E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
        E: Display,
        M: FnOnce(String) -> E,
    {
        match self.acquire_connect_slot(host, port).await {
            ConnectSlot::Cached(val, generation) => Ok((val, generation)),
            ConnectSlot::LeaderFailed(msg) => Err(map_leader_err(msg)),
            ConnectSlot::Leader(guard) => match guard.race(connect()).await {
                Err(connection) => Ok(connection),
                Ok(Ok(val)) => {
                    let generation = guard.finish(val.clone());
                    Ok((val, generation))
                }
                Ok(Err(err)) => {
                    guard.finish_err(err.to_string());
                    Err(err)
                }
            },
        }
    }
}

/// Connection pool for HTTP/2 multiplexing with per-`(host, port)` single-flight
/// connect coalescing, generation-guarded eviction, and a profile-scoped
/// [`crate::net::tls::session_cache::TlsSessionCache`].
#[derive(Clone)]
pub struct ConnectionPool {
    pool: SingleFlightPool<SendRequest<Bytes>>,
    tls_sessions: Arc<crate::net::tls::session_cache::TlsSessionCache>,
}

impl ConnectionPool {
    pub fn new() -> Self {
        Self {
            pool: SingleFlightPool::new(),
            tls_sessions: Arc::new(crate::net::tls::session_cache::TlsSessionCache::default()),
        }
    }

    /// Return this pool's profile-scoped TLS session ticket cache.
    pub fn tls_sessions(&self) -> Arc<crate::net::tls::session_cache::TlsSessionCache> {
        Arc::clone(&self.tls_sessions)
    }

    /// Try to get an existing HTTP/2 sender for the given host.
    /// Returns `None` if no connection exists or the existing one is stale.
    pub async fn get(&self, host: &str, port: u16) -> Option<SendRequest<Bytes>> {
        self.pool.get(host, port)
    }

    /// Store an HTTP/2 sender in the pool, returning its assigned generation ID.
    pub async fn put(&self, host: &str, port: u16, sender: SendRequest<Bytes>) -> u64 {
        self.pool.put(host, port, sender)
    }

    /// Update the last-used timestamp for a connection.
    pub async fn touch(&self, host: &str, port: u16) {
        self.pool.touch(host, port);
    }

    /// Remove stale connections.
    pub async fn cleanup(&self) {
        self.pool.cleanup();
    }

    /// Unconditionally evict any pooled connection for `(host, port)`.
    pub async fn evict(&self, host: &str, port: u16) {
        self.pool.evict(host, port);
    }

    /// Evict the pooled connection for `(host, port)` ONLY if its generation
    /// matches `generation`. Returns `true` if removed, `false` if absent or
    /// already replaced by a newer connection.
    pub async fn evict_if_generation(&self, host: &str, port: u16, generation: u64) -> bool {
        self.pool.evict_if_generation(host, port, generation)
    }

    /// Acquire a cached sender or single-flight leader slot for `(host, port)`.
    pub async fn acquire_connect_slot(
        &self,
        host: &str,
        port: u16,
    ) -> ConnectSlot<SendRequest<Bytes>> {
        self.pool.acquire_connect_slot(host, port).await
    }

    /// Return a pooled `(sender, generation)` for `(host, port)` or coalesce
    /// concurrent callers onto a single leader invocation of `connect`.
    pub async fn get_or_connect<F, Fut, E, M>(
        &self,
        host: &str,
        port: u16,
        connect: F,
        map_leader_err: M,
    ) -> Result<(SendRequest<Bytes>, u64), E>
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
    use super::{ConnectSlot, SingleFlightPool};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    use tokio::sync::{Notify, oneshot};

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
            let (val, generation) = h.await.expect("task join").expect("connect ok");
            assert_eq!(val, 1, "all 32 callers must share the single leader sender");
            assert_eq!(generation, 1);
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
        let (recovered, generation) = pool
            .get_or_connect(
                "broken.example",
                443,
                || async { Ok::<usize, String>(77) },
                |e| e,
            )
            .await
            .expect("retry after failed wave must succeed");
        assert_eq!(recovered, 77);
        assert_eq!(generation, 1);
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

        tokio::time::sleep(Duration::from_millis(15)).await;
        leader_task.abort();
        let _ = leader_task.await;

        let (val, _) = tokio::time::timeout(Duration::from_secs(2), waiter_task)
            .await
            .expect("waiter must not deadlock after leader abort")
            .expect("waiter join")
            .expect("waiter promotes and succeeds");
        assert_eq!(val, 2);
        assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
    }

    /// The page of a leader may have endless scripts.
    #[tokio::test(start_paused = true)]
    async fn one_waiter_takes_over_from_a_leader_that_does_not_get_on() {
        let pool: SingleFlightPool<usize> = SingleFlightPool::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let connect = |time: Duration| {
            let (pool, calls) = (pool.clone(), Arc::clone(&calls));
            tokio::spawn(async move {
                let connect = || async move {
                    let number = calls.fetch_add(1, Ordering::SeqCst) + 1;
                    tokio::time::sleep(time).await;
                    Ok::<usize, String>(number)
                };
                pool.get_or_connect("busy.example", 443, connect, |error| error)
                    .await
            })
        };
        let leader = connect(Duration::from_secs(60));
        tokio::task::yield_now().await;
        let others: Vec<_> = (0..8).map(|_| connect(Duration::from_secs(1))).collect();
        let started = tokio::time::Instant::now();
        for everybody in [leader].into_iter().chain(others) {
            assert_eq!(everybody.await.unwrap().unwrap().0, 2);
        }
        assert_eq!(started.elapsed().as_secs(), 4);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    /// A host may need a while for each connection.
    #[tokio::test(start_paused = true)]
    async fn the_first_connection_is_taken_by_everybody() {
        let pool: SingleFlightPool<usize> = SingleFlightPool::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let started = tokio::time::Instant::now();
        let requests: Vec<_> = (0..6)
            .map(|_| {
                let (pool, calls) = (pool.clone(), Arc::clone(&calls));
                tokio::spawn(async move {
                    let connect = || async move {
                        let number = calls.fetch_add(1, Ordering::SeqCst) + 1;
                        tokio::time::sleep(Duration::from_secs(4)).await;
                        Ok::<usize, String>(number)
                    };
                    pool.get_or_connect("slow.example", 443, connect, |error| error)
                        .await
                })
            })
            .collect();
        for request in requests {
            assert_eq!(request.await.unwrap().unwrap().0, 1);
        }
        assert_eq!(started.elapsed().as_secs(), 4);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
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
            assert_eq!(h.await.expect("join").expect("ok").0, host);
        }
        assert!(
            start.elapsed() < Duration::from_millis(320),
            "4 distinct hosts must connect in parallel, took {:?}",
            start.elapsed()
        );
    }

    #[tokio::test]
    async fn evict_if_generation_preserves_newer_replacement_connection() {
        let pool: SingleFlightPool<&'static str> = SingleFlightPool::new();
        let (first, gen1) = pool
            .get_or_connect(
                "api.x.com",
                443,
                || async { Ok::<_, String>("conn-1") },
                |e| e,
            )
            .await
            .unwrap();
        assert_eq!(first, "conn-1");

        // Task B detects stale gen1, evicts it, and connects healthy gen2.
        assert!(pool.evict_if_generation("api.x.com", 443, gen1));
        let (second, gen2) = pool
            .get_or_connect(
                "api.x.com",
                443,
                || async { Ok::<_, String>("conn-2") },
                |e| e,
            )
            .await
            .unwrap();
        assert_eq!(second, "conn-2");
        assert!(gen2 > gen1);

        // Concurrent Task A later fails on old gen1 — must NOT evict gen2!
        assert!(!pool.evict_if_generation("api.x.com", 443, gen1));
        assert_eq!(pool.get("api.x.com", 443), Some("conn-2"));

        // Evicting gen2 directly succeeds and empties the entry.
        assert!(pool.evict_if_generation("api.x.com", 443, gen2));
        assert_eq!(pool.get("api.x.com", 443), None);
    }

    #[tokio::test]
    async fn driver_exit_oneshot_evicts_even_when_exiting_before_finish() {
        let pool: SingleFlightPool<&'static str> = SingleFlightPool::new();
        let slot = pool.acquire_connect_slot("edge.example", 443).await;
        let ConnectSlot::Leader(guard) = slot else {
            panic!("expected leader slot");
        };

        let (gen_tx, gen_rx) = oneshot::channel::<u64>();
        let pool_driver = pool.clone();
        // Simulate an H2 connection driver exiting BEFORE `guard.finish()` runs:
        // waiting on `gen_rx` ensures eviction happens strictly AFTER insertion.
        let driver = tokio::spawn(async move {
            if let Ok(conn_gen) = gen_rx.await {
                pool_driver.evict_if_generation("edge.example", 443, conn_gen);
            }
        });
        tokio::task::yield_now().await;

        let conn_gen = guard.finish("dead-on-arrival");
        let _ = gen_tx.send(conn_gen);
        driver.await.unwrap();

        assert_eq!(
            pool.get("edge.example", 443),
            None,
            "driver exit must evict dead connection even when racing finish()"
        );
    }
}
