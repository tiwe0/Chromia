//! Per-V8-thread in-flight network request tracking for `wait_for_network_idle_ms`.
//!
//! Separates critical document/subresource fetches (dynamic `<script>`/`<link>`
//! resources, ES module loads, sync scripts, sync XHR — which MUST reach `0`
//! before the network is considered idle) from general JS `fetch()` requests so
//! long-lived streaming / SSE (`Accept: text/event-stream`) and long-poll
//! connections (open ≥ [`LONG_POLL_EXEMPT_AGE`]) never deadlock `networkidle`.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Default age threshold after which an open JS `fetch()` is treated as a
/// long-poll / streaming heartbeat connection rather than a short-lived
/// page-load request for `wait_for_network_idle_ms`.
pub const LONG_POLL_EXEMPT_AGE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy)]
struct JsFetchEntry {
    id: u64,
    started_at: Instant,
    is_sse: bool,
}

#[derive(Default)]
struct ActiveTracker {
    resources: AtomicUsize,
    next_id: AtomicU64,
    js_fetches: Mutex<Vec<JsFetchEntry>>,
}

thread_local! {
    /// Per-V8-thread tracker of in-flight network requests. Backed by an
    /// `Arc<ActiveTracker>` so [`ActiveFetchGuard`] is `Send + 'static` across
    /// async `.await` points and cancels cleanly on drop, while keeping
    /// concurrent browser instances on separate OS threads completely isolated.
    static ACTIVE_TRACKER: RefCell<Arc<ActiveTracker>> =
        RefCell::new(Arc::new(ActiveTracker::default()));
}

enum GuardKind {
    Resource,
    JsFetch(u64),
}

/// RAII guard that registers an in-flight network request on the current V8
/// thread and unregisters it on drop (covering normal completion, errors,
/// timeouts, panics, and future cancellations).
pub struct ActiveFetchGuard {
    tracker: Arc<ActiveTracker>,
    kind: GuardKind,
}

impl Drop for ActiveFetchGuard {
    fn drop(&mut self) {
        match self.kind {
            GuardKind::Resource => {
                self.tracker.resources.fetch_sub(1, Ordering::AcqRel);
            }
            GuardKind::JsFetch(id) => {
                let mut guard = self
                    .tracker
                    .js_fetches
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                guard.retain(|e| e.id != id);
            }
        }
    }
}

/// Begin tracking a critical subresource / module / sync-script / sync-XHR
/// request on the current V8 thread. These are never exempted by long-poll
/// heuristics and must reach `0` for `wait_for_network_idle_ms`.
pub fn track_active_resource() -> ActiveFetchGuard {
    let tracker = ACTIVE_TRACKER.with(|c| c.borrow().clone());
    tracker.resources.fetch_add(1, Ordering::AcqRel);
    ActiveFetchGuard {
        tracker,
        kind: GuardKind::Resource,
    }
}

/// Begin tracking a general JS `fetch()` request on the current V8 thread.
///
/// When `is_sse` is `true` (e.g. request carries `Accept: text/event-stream`),
/// the request is immediately exempt from blocking `wait_for_network_idle_ms`.
/// Non-SSE `fetch()` requests block `networkidle` while shorter than
/// [`LONG_POLL_EXEMPT_AGE`] and are treated as long-poll/heartbeat connections
/// thereafter.
pub fn track_active_js_fetch(is_sse: bool) -> ActiveFetchGuard {
    let tracker = ACTIVE_TRACKER.with(|c| c.borrow().clone());
    let id = tracker.next_id.fetch_add(1, Ordering::Relaxed) + 1;
    {
        let mut guard = tracker.js_fetches.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(JsFetchEntry {
            id,
            started_at: Instant::now(),
            is_sse,
        });
    }
    ActiveFetchGuard {
        tracker,
        kind: GuardKind::JsFetch(id),
    }
}

/// Backward-compatible alias for [`track_active_resource`].
pub fn track_active_fetch() -> ActiveFetchGuard {
    track_active_resource()
}

/// Return the number of in-flight critical subresource/module/sync-XHR
/// requests currently active on this V8 thread.
pub fn active_resource_count() -> usize {
    ACTIVE_TRACKER.with(|c| c.borrow().resources.load(Ordering::Acquire))
}

/// Return the number of in-flight short-lived, non-SSE JS `fetch()` requests
/// currently active on this V8 thread (i.e. `!is_sse && elapsed < long_poll_exempt`).
pub fn active_short_lived_fetch_count(long_poll_exempt: Duration) -> usize {
    ACTIVE_TRACKER.with(|c| {
        let tracker = c.borrow();
        let guard = tracker.js_fetches.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .filter(|e| !e.is_sse && e.started_at.elapsed() < long_poll_exempt)
            .count()
    })
}

/// Return the total number of in-flight network requests (critical resources
/// plus all active JS `fetch()` requests) currently active on this V8 thread.
pub fn active_fetch_count() -> usize {
    ACTIVE_TRACKER.with(|c| {
        let tracker = c.borrow();
        let res = tracker.resources.load(Ordering::Acquire);
        let js = tracker
            .js_fetches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        res + js
    })
}

/// Returns `true` when request headers indicate a Server-Sent Events stream
/// (`Accept` contains `text/event-stream`, case-insensitive).
pub fn is_sse_request_headers(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("accept") && v.to_ascii_lowercase().contains("text/event-stream")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_and_long_poll_fetches_do_not_block_short_lived_count() {
        assert_eq!(active_resource_count(), 0);
        assert_eq!(active_fetch_count(), 0);

        let _sse = track_active_js_fetch(true);
        assert_eq!(active_fetch_count(), 1);
        assert_eq!(active_short_lived_fetch_count(LONG_POLL_EXEMPT_AGE), 0);

        let _short = track_active_js_fetch(false);
        assert_eq!(active_fetch_count(), 2);
        assert_eq!(active_short_lived_fetch_count(LONG_POLL_EXEMPT_AGE), 1);

        // Once a non-SSE fetch ages past the exempt threshold it stops blocking.
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(active_short_lived_fetch_count(Duration::from_millis(10)), 0);

        // Critical subresources are never exempted by the JS fetch threshold.
        let _res = track_active_resource();
        assert_eq!(active_resource_count(), 1);
        assert_eq!(active_fetch_count(), 3);

        drop(_res);
        drop(_short);
        drop(_sse);
        assert_eq!(active_resource_count(), 0);
        assert_eq!(active_fetch_count(), 0);
    }

    #[test]
    fn sse_header_detection_is_case_insensitive() {
        assert!(is_sse_request_headers(&[(
            "Accept".to_string(),
            "text/event-stream, */*".to_string()
        )]));
        assert!(is_sse_request_headers(&[(
            "accept".to_string(),
            "TEXT/EVENT-STREAM".to_string()
        )]));
        assert!(!is_sse_request_headers(&[(
            "accept".to_string(),
            "application/json".to_string()
        )]));
    }
}
