//! Per-`HttpClient` / per-`ConnectionPool` BoringSSL TLS session ticket cache
//! (RFC 5077 / TLS 1.3 PSK resumption).
//!
//! Strictly scoped to a single [`crate::net::HttpClient`] / [`crate::net::pool::ConnectionPool`]
//! instance — never process-global — so isolated browser profiles, proxies, and
//! TLS fingerprints NEVER share session tickets.
//!
//! RFC 8446 §4.6.1 single-use semantics:
//! - Each key `(host, port, alpn_sig, proxy_sig, tls_profile_sig)` stores a
//!   bounded queue (`MAX_TICKETS_PER_KEY = 4`) of DER-serialized `SSL_SESSION`
//!   tickets alongside their expiration timestamp.
//! - Taking a ticket pops it (LIFO — freshest ticket first) so TLS 1.3 tickets
//!   are consumed single-use rather than replayed across concurrent connections
//!   (preventing anti-bot ticket-replay correlation).
//! - Keys are bounded by an LRU cap (`DEFAULT_MAX_KEYS = 256`).

use crate::net::proxy::ProxyConfig;
use crate::stealth::StealthProfile;
use boring2::ex_data::Index;
use boring2::ssl::{Ssl, SslContext};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Default maximum number of distinct `(host, port, ...)` keys per client cache.
pub const DEFAULT_MAX_KEYS: usize = 256;
/// Maximum number of tickets retained per key (RFC 8446 servers typically issue 2).
pub const MAX_TICKETS_PER_KEY: usize = 4;
/// Maximum lifetime honored for any cached session ticket (24 hours).
const MAX_TICKET_TTL_SECS: u64 = 86_400;
/// Maximum serialized DER size for a single session ticket (64 KiB guard).
const MAX_TICKET_DER_BYTES: usize = 64 * 1024;
/// Canonical offered ALPN signature for standard h2+http/1.1 Chrome/Firefox connectors.
pub(crate) const ALPN_SIG_H2_H1: &str = "h2,http/1.1";

/// Returns `true` when TLS session ticket resumption is disabled via
/// `CHROMIA_NO_TLS_TICKETS=1` (useful for deterministic A/B benchmarking).
pub(crate) fn is_disabled_by_env() -> bool {
    std::env::var_os("CHROMIA_NO_TLS_TICKETS")
        .is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
}

/// Deterministic, profile-scoped TLS fingerprint signature.
pub fn tls_profile_signature(profile: &StealthProfile) -> String {
    format!(
        "{}|{:?}|{}",
        profile.browser_name, profile.device_class, profile.tls_impersonate
    )
}

/// Deterministic, credential-safe proxy signature.
///
/// Hashes the full proxy URL (including auth identity if any) with SHA-256 so
/// distinct proxy routes or credentials never share session tickets while no
/// plaintext proxy password is stored in the cache key.
pub fn proxy_signature(proxy: Option<&ProxyConfig>) -> String {
    let Some(cfg) = proxy else {
        return "direct".to_string();
    };
    let digest = Sha256::digest(cfg.to_url_string().as_bytes());
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    format!("proxy:{hex}")
}

/// Composite isolation key for TLS session tickets.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TlsSessionKey {
    pub host: String,
    pub port: u16,
    pub alpn_sig: String,
    pub proxy_sig: String,
    pub tls_profile_sig: String,
}

impl TlsSessionKey {
    /// Construct a normalized key (host lowercased, IPv6 brackets stripped).
    pub fn new(
        host: &str,
        port: u16,
        alpn_sig: impl Into<String>,
        proxy_sig: impl Into<String>,
        profile: &StealthProfile,
    ) -> Self {
        let normalized_host = host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        Self {
            host: normalized_host,
            port,
            alpn_sig: alpn_sig.into(),
            proxy_sig: proxy_sig.into(),
            tls_profile_sig: tls_profile_signature(profile),
        }
    }
}

/// Point-in-time counters for [`TlsSessionCache`] observability and testing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TlsSessionCacheStats {
    pub stores: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub expired: u64,
    pub keys: usize,
    pub tickets: usize,
}

struct CachedTicket {
    der: Vec<u8>,
    expires_at: Instant,
}

struct KeyBucket {
    tickets: VecDeque<CachedTicket>,
    last_used_seq: u64,
}

struct CacheInner {
    max_keys: usize,
    entries: HashMap<TlsSessionKey, KeyBucket>,
    seq: u64,
    stores: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
    expired: u64,
}

impl CacheInner {
    fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.seq
    }

    fn evict_lru_if_needed(&mut self) {
        while self.entries.len() > self.max_keys {
            let lru_key = self
                .entries
                .iter()
                .min_by_key(|(_, bucket)| bucket.last_used_seq)
                .map(|(k, _)| k.clone());
            let Some(k) = lru_key else {
                break;
            };
            if self.entries.remove(&k).is_some() {
                self.evictions = self.evictions.saturating_add(1);
            }
        }
    }
}

/// Per-`HttpClient` bounded LRU cache of DER-encoded BoringSSL session tickets.
pub struct TlsSessionCache {
    inner: Mutex<CacheInner>,
    /// Pointer identity of the owning `SslContext` (set when bound to a
    /// connector via [`Self::bind_ctx`]). Prevents cross-context misuse.
    ctx_id: AtomicUsize,
}

impl Default for TlsSessionCache {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_KEYS)
    }
}

impl TlsSessionCache {
    /// Create an empty session cache with the specified maximum key count.
    pub fn new(max_keys: usize) -> Self {
        Self {
            inner: Mutex::new(CacheInner {
                max_keys: max_keys.max(1),
                entries: HashMap::new(),
                seq: 0,
                stores: 0,
                hits: 0,
                misses: 0,
                evictions: 0,
                expired: 0,
            }),
            ctx_id: AtomicUsize::new(0),
        }
    }

    /// Record the owning `SslContext` pointer identity once bound to a connector.
    pub(crate) fn bind_ctx(&self, ctx_ptr: usize) {
        let _ = self
            .ctx_id
            .compare_exchange(0, ctx_ptr, Ordering::AcqRel, Ordering::Acquire);
    }

    /// Returns `true` iff this cache is unbound (`0`) or bound to `ctx_ptr`.
    pub(crate) fn matches_ctx(&self, ctx_ptr: usize) -> bool {
        let bound = self.ctx_id.load(Ordering::Acquire);
        bound == 0 || bound == ctx_ptr
    }

    /// Store a DER-serialized `SSL_SESSION` ticket for `key` with bounded
    /// per-key queue (`<= MAX_TICKETS_PER_KEY`) and bounded LRU key count.
    pub fn store_ticket(&self, key: TlsSessionKey, der: Vec<u8>, ttl: Duration) {
        if is_disabled_by_env() || der.is_empty() || der.len() > MAX_TICKET_DER_BYTES {
            return;
        }
        let clamped_ttl = ttl.min(Duration::from_secs(MAX_TICKET_TTL_SECS));
        if clamped_ttl.is_zero() {
            return;
        }
        let now = Instant::now();
        let expires_at = now + clamped_ttl;

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = guard.next_seq();
        let bucket = guard.entries.entry(key).or_insert_with(|| KeyBucket {
            tickets: VecDeque::with_capacity(MAX_TICKETS_PER_KEY),
            last_used_seq: seq,
        });
        bucket.last_used_seq = seq;

        // Prune expired tickets in this bucket before inserting.
        let mut expired_here = 0u64;
        while bucket.tickets.front().is_some_and(|t| t.expires_at <= now) {
            bucket.tickets.pop_front();
            expired_here += 1;
        }

        // Enforce per-key cap by dropping oldest ticket.
        while bucket.tickets.len() >= MAX_TICKETS_PER_KEY {
            bucket.tickets.pop_front();
        }
        bucket.tickets.push_back(CachedTicket { der, expires_at });
        guard.expired = guard.expired.saturating_add(expired_here);
        guard.stores = guard.stores.saturating_add(1);
        guard.evict_lru_if_needed();
    }

    /// Pop a single-use, non-expired DER-encoded ticket for `key` (LIFO so the
    /// freshest server ticket is used first, per RFC 8446 §4.6.1).
    pub fn take_ticket(&self, key: &TlsSessionKey) -> Option<Vec<u8>> {
        if is_disabled_by_env() {
            return None;
        }
        let now = Instant::now();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = guard.next_seq();

        let mut expired_here = 0u64;
        let mut result = None;
        let mut remove_bucket = false;

        if let Some(bucket) = guard.entries.get_mut(key) {
            bucket.last_used_seq = seq;
            while let Some(ticket) = bucket.tickets.pop_back() {
                if ticket.expires_at > now {
                    result = Some(ticket.der);
                    break;
                }
                expired_here += 1;
            }
            if bucket.tickets.is_empty() {
                remove_bucket = true;
            }
        }
        if remove_bucket {
            guard.entries.remove(key);
        }
        guard.expired = guard.expired.saturating_add(expired_here);
        if result.is_some() {
            guard.hits = guard.hits.saturating_add(1);
        } else {
            guard.misses = guard.misses.saturating_add(1);
        }
        result
    }

    /// Return a snapshot of current cache counters and occupancy.
    pub fn stats(&self) -> TlsSessionCacheStats {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let tickets = guard.entries.values().map(|b| b.tickets.len()).sum();
        TlsSessionCacheStats {
            stores: guard.stores,
            hits: guard.hits,
            misses: guard.misses,
            evictions: guard.evictions,
            expired: guard.expired,
            keys: guard.entries.len(),
            tickets,
        }
    }

    /// Drop all cached tickets.
    pub fn clear(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.clear();
    }
}

/// Connector-scoped session cache attachment stored in `SslContext` ex_data so
/// every `connect_tls` call automatically participates in its `HttpClient`'s
/// private session ticket cache without changing public call signatures.
pub(crate) struct ConnectorSessionBinding {
    pub(crate) cache: Arc<TlsSessionCache>,
    pub(crate) proxy_sig: String,
}

/// Process-unique `Ssl` ex_data slot holding the per-connection [`TlsSessionKey`]
/// so `set_new_session_callback` knows which `(host, port, ...)` received a ticket.
pub(crate) fn ssl_session_key_index() -> Option<Index<Ssl, TlsSessionKey>> {
    static IDX: OnceLock<Option<Index<Ssl, TlsSessionKey>>> = OnceLock::new();
    *IDX.get_or_init(|| Ssl::new_ex_index::<TlsSessionKey>().ok())
}

/// Process-unique `SslContext` ex_data slot holding [`ConnectorSessionBinding`].
pub(crate) fn ctx_session_binding_index() -> Option<Index<SslContext, ConnectorSessionBinding>> {
    static IDX: OnceLock<Option<Index<SslContext, ConnectorSessionBinding>>> = OnceLock::new();
    *IDX.get_or_init(|| SslContext::new_ex_index::<ConnectorSessionBinding>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stealth::presets;

    #[test]
    fn single_use_pop_and_per_key_cap_enforced() {
        let cache = TlsSessionCache::new(16);
        let prof = presets::chrome_160_macos();
        let key = TlsSessionKey::new("Example.COM", 443, ALPN_SIG_H2_H1, "direct", &prof);
        assert_eq!(key.host, "example.com");

        for i in 1u8..=6 {
            cache.store_ticket(key.clone(), vec![i, i + 10], Duration::from_secs(60));
        }
        let st = cache.stats();
        assert_eq!(st.keys, 1);
        assert_eq!(st.tickets, MAX_TICKETS_PER_KEY);

        // LIFO single-use pops: 6, 5, 4, 3 then None.
        assert_eq!(cache.take_ticket(&key), Some(vec![6, 16]));
        assert_eq!(cache.take_ticket(&key), Some(vec![5, 15]));
        assert_eq!(cache.take_ticket(&key), Some(vec![4, 14]));
        assert_eq!(cache.take_ticket(&key), Some(vec![3, 13]));
        assert_eq!(cache.take_ticket(&key), None);
        assert_eq!(cache.stats().keys, 0);
        assert_eq!(cache.stats().hits, 4);
        assert_eq!(cache.stats().misses, 1);
    }

    #[test]
    fn bounded_lru_evicts_least_recently_used_key() {
        let cache = TlsSessionCache::new(2);
        let prof = presets::chrome_160_macos();
        let k1 = TlsSessionKey::new("a.example", 443, ALPN_SIG_H2_H1, "direct", &prof);
        let k2 = TlsSessionKey::new("b.example", 443, ALPN_SIG_H2_H1, "direct", &prof);
        let k3 = TlsSessionKey::new("c.example", 443, ALPN_SIG_H2_H1, "direct", &prof);

        cache.store_ticket(k1.clone(), vec![1], Duration::from_secs(60));
        cache.store_ticket(k2.clone(), vec![2], Duration::from_secs(60));
        // Touch k1 so k2 becomes LRU.
        cache.store_ticket(k1.clone(), vec![11], Duration::from_secs(60));
        cache.store_ticket(k3.clone(), vec![3], Duration::from_secs(60));

        assert_eq!(cache.stats().keys, 2);
        assert_eq!(cache.stats().evictions, 1);
        assert_eq!(cache.take_ticket(&k2), None, "LRU key k2 must be evicted");
        assert_eq!(cache.take_ticket(&k1), Some(vec![11]));
        assert_eq!(cache.take_ticket(&k3), Some(vec![3]));
    }

    #[test]
    fn proxy_signature_never_contains_plaintext_credentials() {
        let p1 = ProxyConfig::parse("http://alice:supersecret@127.0.0.1:8080").unwrap();
        let p2 = ProxyConfig::parse("http://bob:othersecret@127.0.0.1:8080").unwrap();
        let s1 = proxy_signature(Some(&p1));
        let s2 = proxy_signature(Some(&p2));
        assert_ne!(s1, s2);
        assert!(!s1.contains("supersecret"));
        assert!(!s1.contains("alice"));
        assert_eq!(proxy_signature(None), "direct");
    }
}
