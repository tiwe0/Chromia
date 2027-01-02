//! Bounded, per-`HttpClient`-isolated ES module prefetch cache with in-flight
//! coalescing.
//!
//! Populated concurrently during `build_subresource_fetch` from
//! `<link rel="modulepreload">`, `<link rel="preload" as="script">`, and
//! external `<script type="module" src="...">` responses so subsequent
//! `BrowserModuleLoader::load` calls hit memory synchronously in `0 ms` (or
//! coalesce onto an already in-flight prefetch with zero duplicate HTTP
//! requests).
//!
//! Isolation & ABA safety:
//! - Keyed by `(Arc::as_ptr(&client.cookies()) as usize, normalized_url)` plus
//!   a `Weak<Mutex<CookieJar>>` owner handle. Keeping the `Weak` alive prevents
//!   the allocator from reusing the `ArcInner` address while any entry exists,
//!   and dead clients (`strong_count() == 0`) are automatically pruned.
//! - Separate `HttpClient` instances (distinct cookie jars) never share entries.
//! - Strictly bounded (`MAX_ENTRIES = 64`, `MAX_ENTRY_BYTES = 4 MiB`,
//!   `MAX_TOTAL_BYTES = 16 MiB`, `ENTRY_TTL = 30 s`).

use crate::js_runtime::script_cache;
use crate::net::HttpClient;
use crate::net::cookies::CookieJar;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

const MAX_ENTRIES: usize = 64;
const MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const ENTRY_TTL: Duration = Duration::from_secs(30);

/// How long a module is awaited that is on its way already. After that it is asked
/// for once more, as the one who waits for it may be a tab whose scripts take all
/// the time of its thread.
const PATIENCE: Duration = Duration::from_secs(3);

type OwnerWeak = Weak<Mutex<CookieJar>>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    scope_id: usize,
    url: String,
}

enum SlotStatus {
    Pending,
    Ready(Arc<str>),
    Failed,
}

struct SharedSlot {
    status: Mutex<SlotStatus>,
    notify: Notify,
}

impl SharedSlot {
    fn new_pending() -> Arc<Self> {
        Arc::new(Self {
            status: Mutex::new(SlotStatus::Pending),
            notify: Notify::new(),
        })
    }

    fn new_ready(code: Arc<str>) -> Arc<Self> {
        Arc::new(Self {
            status: Mutex::new(SlotStatus::Ready(code)),
            notify: Notify::new(),
        })
    }
}

struct CacheEntry {
    owner: OwnerWeak,
    slot: Arc<SharedSlot>,
    bytes: usize,
    inserted_at: Instant,
}

#[derive(Default)]
struct PrefetchStore {
    entries: HashMap<CacheKey, CacheEntry>,
    total_bytes: usize,
}

impl PrefetchStore {
    fn prune(&mut self, now: Instant) {
        let mut removed_bytes = 0usize;
        self.entries.retain(|_, entry| {
            let expired = now.saturating_duration_since(entry.inserted_at) >= ENTRY_TTL;
            let dead = entry.owner.strong_count() == 0;
            if expired || dead {
                removed_bytes = removed_bytes.saturating_add(entry.bytes);
                false
            } else {
                true
            }
        });
        self.total_bytes = self.total_bytes.saturating_sub(removed_bytes);
    }

    fn evict_for_space(&mut self, needed_bytes: usize) {
        while self.entries.len() >= MAX_ENTRIES
            || self.total_bytes.saturating_add(needed_bytes) > MAX_TOTAL_BYTES
        {
            let oldest_key = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.inserted_at)
                .map(|(k, _)| k.clone());
            let Some(k) = oldest_key else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes);
            }
        }
    }
}

fn store() -> &'static Mutex<PrefetchStore> {
    static STORE: OnceLock<Mutex<PrefetchStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(PrefetchStore::default()))
}

fn client_scope(client: &HttpClient) -> (usize, OwnerWeak) {
    let jar = client.cookies();
    let scope_id = Arc::as_ptr(&jar) as usize;
    let weak = Arc::downgrade(&jar);
    (scope_id, weak)
}

fn normalize_url(raw: &str) -> Option<String> {
    let mut parsed = url::Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    parsed.set_fragment(None);
    Some(parsed.into())
}

/// Result of probing the prefetch cache from `BrowserModuleLoader::load`.
pub(crate) enum PrefetchLookup {
    /// Module source is already downloaded and ready for immediate `Sync` load.
    Ready(String),
    /// A speculative prefetch is currently in flight; await to coalesce.
    Pending(PrefetchWaiter),
    /// No active prefetch for `(client, url)`.
    Miss,
}

/// Handle allowing `BrowserModuleLoader::load` to coalesce onto an in-flight
/// `<link rel="modulepreload">` download without issuing a duplicate request.
pub(crate) struct PrefetchWaiter {
    slot: Arc<SharedSlot>,
}

impl PrefetchWaiter {
    /// Wait until the in-flight prefetch completes, returning `Some(source)` on
    /// success or `None` if the speculative prefetch failed or was cancelled.
    pub(crate) async fn wait(self) -> Option<String> {
        loop {
            let notified = self.slot.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let st = self.slot.status.lock().unwrap_or_else(|e| e.into_inner());
                match &*st {
                    SlotStatus::Ready(code) => return Some(code.to_string()),
                    SlotStatus::Failed => return None,
                    SlotStatus::Pending => {}
                }
            }
            notified.await;
        }
    }
}

/// RAII guard for a reserved `Pending` prefetch slot. Dropping the guard
/// without calling [`Self::finish_ready`] transitions the slot to `Failed` and
/// wakes all waiters so no caller can ever hang on cancellation or panic.
pub(crate) struct PrefetchSlotGuard {
    key: CacheKey,
    slot: Arc<SharedSlot>,
    completed: bool,
}

impl PrefetchSlotGuard {
    /// Publish downloaded JS module text into the slot and wake all waiters.
    pub(crate) fn finish_ready(mut self, code: String) {
        self.completed = true;
        let bytes = code.len();
        if bytes == 0 || bytes > MAX_ENTRY_BYTES {
            self.mark_failed_and_remove();
            return;
        }
        let shared: Arc<str> = Arc::from(code);
        {
            let mut st = self.slot.status.lock().unwrap_or_else(|e| e.into_inner());
            *st = SlotStatus::Ready(shared);
        }
        if let Ok(mut map) = store().lock()
            && let Some(entry) = map.entries.get_mut(&self.key)
            && Arc::ptr_eq(&entry.slot, &self.slot)
        {
            entry.bytes = bytes;
            entry.inserted_at = Instant::now();
            map.total_bytes = map.total_bytes.saturating_add(bytes);
            if map.total_bytes > MAX_TOTAL_BYTES {
                map.evict_for_space(0);
            }
        }
        self.slot.notify.notify_waiters();
    }

    fn mark_failed_and_remove(&self) {
        {
            let mut st = self.slot.status.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*st, SlotStatus::Pending) {
                *st = SlotStatus::Failed;
            }
        }
        if let Ok(mut map) = store().lock()
            && map
                .entries
                .get(&self.key)
                .is_some_and(|e| Arc::ptr_eq(&e.slot, &self.slot))
            && let Some(removed) = map.entries.remove(&self.key)
        {
            map.total_bytes = map.total_bytes.saturating_sub(removed.bytes);
        }
        self.slot.notify.notify_waiters();
    }
}

impl Drop for PrefetchSlotGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.mark_failed_and_remove();
        }
    }
}

/// Reserve an in-flight `Pending` slot for `(client, url)`. Returns `None` if a
/// fresh `Pending` or `Ready` entry already exists for this client and URL.
pub(crate) fn reserve_pending(client: &HttpClient, url: &str) -> Option<PrefetchSlotGuard> {
    let norm = normalize_url(url)?;
    let (scope_id, owner) = client_scope(client);
    let key = CacheKey {
        scope_id,
        url: norm,
    };
    let now = Instant::now();
    let mut map = store().lock().unwrap_or_else(|e| e.into_inner());
    map.prune(now);
    if let Some(existing) = map.entries.get(&key)
        && existing.owner.ptr_eq(&owner)
    {
        return None;
    }
    map.evict_for_space(0);
    let slot = SharedSlot::new_pending();
    map.entries.insert(
        key.clone(),
        CacheEntry {
            owner,
            slot: Arc::clone(&slot),
            bytes: 0,
            inserted_at: now,
        },
    );
    Some(PrefetchSlotGuard {
        key,
        slot,
        completed: false,
    })
}

/// Seed an already-fetched module payload into the per-client cache (e.g.
/// external `<script type="module" src="...">` downloaded during subresource
/// fetch, in case another module imports the same URL).
pub(crate) fn seed_ready(client: &HttpClient, url: &str, code: String) {
    let bytes = code.len();
    if bytes == 0 || bytes > MAX_ENTRY_BYTES {
        return;
    }
    let Some(norm) = normalize_url(url) else {
        return;
    };
    let (scope_id, owner) = client_scope(client);
    let key = CacheKey {
        scope_id,
        url: norm,
    };
    let now = Instant::now();
    let mut map = store().lock().unwrap_or_else(|e| e.into_inner());
    map.prune(now);
    if let Some(prev) = map.entries.remove(&key) {
        map.total_bytes = map.total_bytes.saturating_sub(prev.bytes);
    }
    map.evict_for_space(bytes);
    let slot = SharedSlot::new_ready(Arc::from(code));
    map.entries.insert(
        key,
        CacheEntry {
            owner,
            slot,
            bytes,
            inserted_at: now,
        },
    );
    map.total_bytes = map.total_bytes.saturating_add(bytes);
}

/// Look up `(client, url)` in the prefetch cache.
/// - `Ready`: consumes and returns the source immediately for `0 ms` sync load.
/// - `Pending`: returns a [`PrefetchWaiter`] to coalesce onto the active download.
/// - `Miss`: caller proceeds with normal network fetch.
pub(crate) fn lookup(client: &HttpClient, url: &str) -> PrefetchLookup {
    let Some(norm) = normalize_url(url) else {
        return PrefetchLookup::Miss;
    };
    let (scope_id, owner) = client_scope(client);
    let key = CacheKey {
        scope_id,
        url: norm,
    };
    let now = Instant::now();
    let mut map = store().lock().unwrap_or_else(|e| e.into_inner());
    map.prune(now);
    let Some(entry) = map.entries.get(&key) else {
        return PrefetchLookup::Miss;
    };
    if !entry.owner.ptr_eq(&owner) {
        return PrefetchLookup::Miss;
    }
    let slot = Arc::clone(&entry.slot);
    let status_hit = {
        let st = slot.status.lock().unwrap_or_else(|e| e.into_inner());
        match &*st {
            SlotStatus::Ready(code) => Some(Ok(code.to_string())),
            SlotStatus::Pending => None,
            SlotStatus::Failed => Some(Err(())),
        }
    };
    match status_hit {
        Some(Ok(code)) => {
            if let Some(removed) = map.entries.remove(&key) {
                map.total_bytes = map.total_bytes.saturating_sub(removed.bytes);
            }
            PrefetchLookup::Ready(code)
        }
        Some(Err(())) => {
            if let Some(removed) = map.entries.remove(&key) {
                map.total_bytes = map.total_bytes.saturating_sub(removed.bytes);
            }
            PrefetchLookup::Miss
        }
        None => PrefetchLookup::Pending(PrefetchWaiter { slot }),
    }
}

/// Probe `(client, url)` and convert an immediate `Ready` hit directly into a
/// synchronous [`deno_core::ModuleLoadResponse`], returning `Err(Option<PrefetchWaiter>)`
/// when the caller should proceed asynchronously (optionally coalescing on an
/// in-flight prefetch).
pub(crate) fn try_sync_response(
    client: Option<&HttpClient>,
    clean_url: &str,
    spec: &deno_core::ModuleSpecifier,
) -> Result<deno_core::ModuleLoadResponse, Option<PrefetchWaiter>> {
    let Some(c) = client else {
        return Err(None);
    };
    match lookup(c, clean_url) {
        PrefetchLookup::Ready(code) => {
            crate::perf_profile::record_op_bytes(
                crate::perf_profile::OpKind::EsModuleFetch,
                code.len() as u64,
            );
            Ok(deno_core::ModuleLoadResponse::Sync(Ok(
                script_cache::module_source(code, spec, client),
            )))
        }
        PrefetchLookup::Pending(waiter) => Err(Some(waiter)),
        PrefetchLookup::Miss => Err(None),
    }
}

/// Make a module of the code that `waiter` stands for with `take`, or `load` it if
/// that code does not come. After [`PATIENCE`] both go on, and the faster one counts.
pub(crate) async fn take_or_load<T>(
    waiter: Option<PrefetchWaiter>,
    take: impl FnOnce(String) -> T,
    load: impl Future<Output = T>,
) -> T {
    let Some(waiter) = waiter else {
        return load.await;
    };
    let code = waiter.wait();
    tokio::pin!(code);
    match tokio::time::timeout(PATIENCE, code.as_mut()).await {
        Ok(Some(code)) => take(code),
        Ok(None) => load.await,
        Err(_) => tokio::select! {
            biased;
            Some(code) = code => take(code),
            loaded = load => loaded,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn isolated_client() -> HttpClient {
        HttpClient::new_isolated(&crate::stealth::presets::chrome_160_macos(), None)
            .expect("isolated HttpClient")
    }

    #[tokio::test]
    async fn ready_pending_drop_guard_and_client_isolation() {
        let c1 = isolated_client();
        let c2 = isolated_client();
        let url = "https://cdn.example.test/chunks/app.mjs";

        // 1. Reserve pending -> coalesced waiter wakes with ready payload.
        let guard = reserve_pending(&c1, url).expect("first reserve succeeds");
        assert!(
            reserve_pending(&c1, url).is_none(),
            "duplicate reserve deduplicated"
        );

        // Client c2 is completely isolated from c1's prefetch.
        assert!(matches!(lookup(&c2, url), PrefetchLookup::Miss));

        let waiter = match lookup(&c1, url) {
            PrefetchLookup::Pending(w) => w,
            _ => panic!("expected Pending hit for c1"),
        };
        guard.finish_ready("export const x = 42;".to_string());
        assert_eq!(waiter.wait().await.as_deref(), Some("export const x = 42;"));

        // Ready entry is also available synchronously via lookup (consume-once).
        match lookup(&c1, url) {
            PrefetchLookup::Ready(code) => assert_eq!(code, "export const x = 42;"),
            _ => panic!("expected Ready sync hit"),
        }
        assert!(matches!(lookup(&c1, url), PrefetchLookup::Miss));

        // 2. Dropping guard without finishing wakes waiter with None (no hang).
        let url2 = "https://cdn.example.test/chunks/cancelled.mjs";
        let guard2 = reserve_pending(&c1, url2).expect("reserve url2");
        let waiter2 = match lookup(&c1, url2) {
            PrefetchLookup::Pending(w) => w,
            _ => panic!("expected Pending for url2"),
        };
        drop(guard2);
        assert_eq!(waiter2.wait().await, None);
        assert!(matches!(lookup(&c1, url2), PrefetchLookup::Miss));
    }

    /// The tab that has asked for a module first may be slow, or stand still.
    #[tokio::test(start_paused = true)]
    async fn who_loads_a_module_faster_counts() {
        let client = isolated_client();
        let wait_for = async |prefetch: Option<u64>, load: u64| {
            let url = format!("https://cdn.example.test/{prefetch:?}/{load}.mjs");
            let guard = reserve_pending(&client, &url).expect("nobody has asked for it");
            let PrefetchLookup::Pending(waiter) = lookup(&client, &url) else {
                panic!("it is on its way");
            };
            tokio::spawn(async move {
                match prefetch {
                    Some(seconds) => {
                        tokio::time::sleep(Duration::from_secs(seconds)).await;
                        guard.finish_ready("prefetched".to_string());
                    }
                    None => drop(guard),
                }
            });
            let load = async {
                tokio::time::sleep(Duration::from_secs(load)).await;
                "loaded".to_string()
            };
            let began = tokio::time::Instant::now();
            let code = take_or_load(Some(waiter), |code| code, load).await;
            (code, began.elapsed().as_secs())
        };
        assert_eq!(wait_for(Some(2), 1).await, ("prefetched".to_string(), 2));
        assert_eq!(wait_for(Some(4), 4).await, ("prefetched".to_string(), 4));
        assert_eq!(wait_for(Some(20), 1).await, ("loaded".to_string(), 4));
        assert_eq!(wait_for(None, 1).await, ("loaded".to_string(), 1));
    }
}
