//! Lock-free per-instance bandwidth and request accounting.
//!
//! Uses monotonic `AtomicU64` counters so concurrent HTTP/2 streams, sync XHR
//! threads, `APIRequestContext` calls, and policy decisions can record stats
//! with zero lock contention and zero impact on JS-visible globals.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

/// Point-in-time snapshot of [`BandwidthMeter`] counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BandwidthSnapshot {
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub requests_total: u64,
    pub requests_blocked: u64,
    pub requests_mocked: u64,
    pub cache_hits: u64,
}

/// Lock-free atomic bandwidth and request counter shared across an
/// `HttpClient` and its per-instance tabs.
#[derive(Debug, Default)]
pub struct BandwidthMeter {
    bytes_tx: AtomicU64,
    bytes_rx: AtomicU64,
    requests_total: AtomicU64,
    requests_blocked: AtomicU64,
    requests_mocked: AtomicU64,
    cache_hits: AtomicU64,
}

impl BandwidthMeter {
    /// Create a fresh zeroed meter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record transmitted request bytes (headers + body).
    pub fn record_tx(&self, bytes: u64) {
        if bytes > 0 {
            self.bytes_tx.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    /// Record received response bytes (headers + body).
    pub fn record_rx(&self, bytes: u64) {
        if bytes > 0 {
            self.bytes_rx.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    /// Increment the completed/attempted network request counter.
    pub fn record_request(&self) {
        self.requests_total.fetch_add(1, Ordering::Relaxed);
    }

    /// Increment the policy-blocked request counter.
    pub fn record_blocked(&self) {
        self.requests_blocked.fetch_add(1, Ordering::Relaxed);
    }

    /// Increment the policy-mocked request counter.
    pub fn record_mocked(&self) {
        self.requests_mocked.fetch_add(1, Ordering::Relaxed);
    }

    /// Increment the cache-hit counter.
    pub fn record_cache_hit(&self) {
        self.cache_hits.fetch_add(1, Ordering::Relaxed);
    }

    /// Read a consistent-enough relaxed snapshot of all counters.
    pub fn snapshot(&self) -> BandwidthSnapshot {
        BandwidthSnapshot {
            bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
            requests_total: self.requests_total.load(Ordering::Relaxed),
            requests_blocked: self.requests_blocked.load(Ordering::Relaxed),
            requests_mocked: self.requests_mocked.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
        }
    }

    /// Reset all counters back to zero.
    pub fn reset(&self) {
        self.bytes_tx.store(0, Ordering::Relaxed);
        self.bytes_rx.store(0, Ordering::Relaxed);
        self.requests_total.store(0, Ordering::Relaxed);
        self.requests_blocked.store(0, Ordering::Relaxed);
        self.requests_mocked.store(0, Ordering::Relaxed);
        self.cache_hits.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn meter_records_snapshots_and_resets() {
        let m = BandwidthMeter::new();
        assert_eq!(m.snapshot(), BandwidthSnapshot::default());
        m.record_request();
        m.record_tx(128);
        m.record_rx(4096);
        m.record_blocked();
        m.record_mocked();
        m.record_cache_hit();
        assert_eq!(
            m.snapshot(),
            BandwidthSnapshot {
                bytes_tx: 128,
                bytes_rx: 4096,
                requests_total: 1,
                requests_blocked: 1,
                requests_mocked: 1,
                cache_hits: 1,
            }
        );
        m.reset();
        assert_eq!(m.snapshot(), BandwidthSnapshot::default());
    }

    #[test]
    fn meter_is_exact_under_concurrency() {
        let meter = Arc::new(BandwidthMeter::new());
        let mut handles = Vec::new();
        for _ in 0..4 {
            let m = meter.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..250 {
                    m.record_request();
                    m.record_tx(10);
                    m.record_rx(20);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let snap = meter.snapshot();
        assert_eq!(snap.requests_total, 1000);
        assert_eq!(snap.bytes_tx, 10_000);
        assert_eq!(snap.bytes_rx, 20_000);
    }
}
