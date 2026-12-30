//! Per-instance bounded LRU cache for immutable and `max-age` static
//! subresources (`Script`, `Stylesheet`, `Font`, `Image`).
//!
//! Strictly scoped to a single browser instance's `SharedBrowserContext` so
//! tabs within one instance share immutable JS/CSS/font/image bundles with
//! zero wire I/O, while separate instances/profiles NEVER share cached state.

use super::capture::header_value_ci;
use super::policy::ResourceType;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use url::Url;

/// Default maximum total cached body bytes per instance (`64 MiB`).
pub const DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Maximum number of cached subresource entries per instance (bounds header/URL
/// metadata RAM when caching many tiny 1-byte/43-byte subresources).
pub const MAX_SUBRESOURCE_CACHE_ENTRIES: usize = 4_096;
/// Maximum cached body size for a single entry (`4 MiB`).
pub const MAX_SUBRESOURCE_CACHE_ENTRY_BYTES: usize = 4 * 1024 * 1024;
/// Default TTL when `Cache-Control: immutable` is sent without `max-age` (`24h`).
pub const DEFAULT_IMMUTABLE_TTL_SECS: u64 = 86_400;
/// Hard TTL ceiling applied to any cached subresource (`24h`).
pub const MAX_CACHE_TTL_SECS: u64 = 86_400;

/// Point-in-time metrics snapshot for a [`SubresourceCache`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubresourceCacheStats {
    pub entries: usize,
    pub bytes_used: usize,
    pub max_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

/// Cached `200 OK` static subresource payload (O(1) `Bytes::clone`).
#[derive(Debug, Clone)]
pub struct CachedSubresource {
    pub status: u16,
    pub content_type: Option<String>,
    pub headers: HashMap<String, String>,
    pub body: Bytes,
}

type CacheKey = (String, ResourceType);

struct CacheNode {
    key: CacheKey,
    value: CachedSubresource,
    bytes: usize,
    expires_at: Instant,
    prev: Option<usize>,
    next: Option<usize>,
}

struct LruState {
    max_bytes: usize,
    max_entries: usize,
    bytes_used: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
    index: HashMap<CacheKey, usize>,
    nodes: Vec<Option<CacheNode>>,
    free: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl LruState {
    fn new(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            max_bytes,
            max_entries,
            bytes_used: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
            index: HashMap::new(),
            nodes: Vec::new(),
            free: Vec::new(),
            head: None,
            tail: None,
        }
    }

    fn detach(&mut self, idx: usize) {
        let (prev, next) = match self.nodes[idx].as_ref() {
            Some(n) => (n.prev, n.next),
            None => return,
        };
        if let Some(p) = prev {
            if let Some(pn) = self.nodes[p].as_mut() {
                pn.next = next;
            }
        } else {
            self.head = next;
        }
        if let Some(n) = next {
            if let Some(nn) = self.nodes[n].as_mut() {
                nn.prev = prev;
            }
        } else {
            self.tail = prev;
        }
        if let Some(cur) = self.nodes[idx].as_mut() {
            cur.prev = None;
            cur.next = None;
        }
    }

    fn push_front(&mut self, idx: usize) {
        let old_head = self.head;
        if let Some(cur) = self.nodes[idx].as_mut() {
            cur.prev = None;
            cur.next = old_head;
        }
        if let Some(h) = old_head {
            if let Some(hn) = self.nodes[h].as_mut() {
                hn.prev = Some(idx);
            }
        } else {
            self.tail = Some(idx);
        }
        self.head = Some(idx);
    }

    fn remove_idx(&mut self, idx: usize) {
        self.detach(idx);
        if let Some(node) = self.nodes[idx].take() {
            self.index.remove(&node.key);
            self.bytes_used = self.bytes_used.saturating_sub(node.bytes);
            self.free.push(idx);
        }
    }

    fn evict_until_fits(&mut self, needed: usize) {
        while self.index.len() >= self.max_entries
            || self.bytes_used.saturating_add(needed) > self.max_bytes
        {
            let Some(victim) = self.tail else {
                break;
            };
            self.remove_idx(victim);
            self.evictions = self.evictions.saturating_add(1);
        }
    }

    fn insert_node(&mut self, key: CacheKey, value: CachedSubresource, expires_at: Instant) {
        let bytes = value.body.len();
        if let Some(&existing) = self.index.get(&key) {
            self.remove_idx(existing);
        }
        self.evict_until_fits(bytes);
        let node = CacheNode {
            key: key.clone(),
            value,
            bytes,
            expires_at,
            prev: None,
            next: None,
        };
        let idx = match self.free.pop() {
            Some(slot) => {
                self.nodes[slot] = Some(node);
                slot
            }
            None => {
                let slot = self.nodes.len();
                self.nodes.push(Some(node));
                slot
            }
        };
        self.index.insert(key, idx);
        self.bytes_used = self.bytes_used.saturating_add(bytes);
        self.push_front(idx);
    }

    fn clear(&mut self) {
        self.index.clear();
        self.nodes.clear();
        self.free.clear();
        self.head = None;
        self.tail = None;
        self.bytes_used = 0;
    }
}

/// Thread-safe, per-instance bounded LRU cache for static subresources.
pub struct SubresourceCache {
    state: Mutex<LruState>,
}

impl Default for SubresourceCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SubresourceCache {
    /// Create a cache with the default [`DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES`] (`64 MiB`) cap.
    pub fn new() -> Self {
        Self::with_max_bytes(DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES)
    }

    /// Create a cache bounded to at most `max_bytes` total cached body bytes
    /// and [`MAX_SUBRESOURCE_CACHE_ENTRIES`] entries.
    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(LruState::new(max_bytes, MAX_SUBRESOURCE_CACHE_ENTRIES)),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_limits(max_bytes: usize, max_entries: usize) -> Self {
        Self {
            state: Mutex::new(LruState::new(max_bytes, max_entries)),
        }
    }

    /// Look up a cached subresource for `(url, resource_type)` if the request
    /// headers permit cache reuse and the entry has not expired.
    pub fn get(
        &self,
        url: &str,
        resource_type: ResourceType,
        req_headers: &[(String, String)],
    ) -> Option<CachedSubresource> {
        self.get_at(url, resource_type, req_headers, Instant::now())
    }

    fn get_at(
        &self,
        url: &str,
        resource_type: ResourceType,
        req_headers: &[(String, String)],
        now: Instant,
    ) -> Option<CachedSubresource> {
        if !is_cacheable_resource_type(resource_type) || request_disallows_cache(req_headers) {
            return None;
        }
        let norm_url = normalize_cache_url(url)?;
        let key = (norm_url, resource_type);

        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&idx) = st.index.get(&key) else {
            st.misses = st.misses.saturating_add(1);
            return None;
        };
        let expired = st.nodes[idx]
            .as_ref()
            .is_none_or(|node| now >= node.expires_at);
        if expired {
            st.remove_idx(idx);
            st.misses = st.misses.saturating_add(1);
            return None;
        }
        st.detach(idx);
        st.push_front(idx);
        st.hits = st.hits.saturating_add(1);
        st.nodes[idx].as_ref().map(|n| n.value.clone())
    }

    /// Insert a response into the cache if ALL strict cacheability rules pass.
    /// Returns `true` if cached, `false` otherwise.
    pub fn maybe_insert(
        &self,
        method: &str,
        url: &str,
        resource_type: ResourceType,
        req_headers: &[(String, String)],
        status: u16,
        resp_headers: &HashMap<String, String>,
        body: Bytes,
    ) -> bool {
        self.maybe_insert_at(
            method,
            url,
            resource_type,
            req_headers,
            status,
            resp_headers,
            body,
            Instant::now(),
        )
    }

    fn maybe_insert_at(
        &self,
        method: &str,
        url: &str,
        resource_type: ResourceType,
        req_headers: &[(String, String)],
        status: u16,
        resp_headers: &HashMap<String, String>,
        body: Bytes,
        now: Instant,
    ) -> bool {
        if !method.eq_ignore_ascii_case("GET")
            || status != 200
            || !is_cacheable_resource_type(resource_type)
            || body.is_empty()
            || body.len() > MAX_SUBRESOURCE_CACHE_ENTRY_BYTES
            || request_disallows_cache(req_headers)
            || response_disallows_cache(resp_headers)
        {
            return false;
        }
        let Some(ttl_secs) = response_cache_ttl_secs(resp_headers) else {
            return false;
        };
        let Some(norm_url) = normalize_cache_url(url) else {
            return false;
        };
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.max_bytes == 0 || st.max_entries == 0 || body.len() > st.max_bytes {
            return false;
        }
        let content_type = header_value_ci(resp_headers, "content-type").map(str::to_owned);
        let value = CachedSubresource {
            status,
            content_type,
            headers: resp_headers.clone(),
            body,
        };
        let expires_at = now + Duration::from_secs(ttl_secs);
        st.insert_node((norm_url, resource_type), value, expires_at);
        true
    }

    /// Evict all cached entries (preserving cumulative hit/miss/eviction totals).
    pub fn clear(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.clear();
    }

    /// Return a point-in-time snapshot of cache occupancy and counters.
    pub fn stats(&self) -> SubresourceCacheStats {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        SubresourceCacheStats {
            entries: st.index.len(),
            bytes_used: st.bytes_used,
            max_bytes: st.max_bytes,
            hits: st.hits,
            misses: st.misses,
            evictions: st.evictions,
        }
    }
}

/// Only static subresource types are eligible; documents and API traffic are never cached.
pub(crate) fn is_cacheable_resource_type(rt: ResourceType) -> bool {
    matches!(
        rt,
        ResourceType::Script | ResourceType::Stylesheet | ResourceType::Font | ResourceType::Image
    )
}

fn normalize_cache_url(raw: &str) -> Option<String> {
    let mut parsed = Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return None;
    }
    parsed.set_fragment(None);
    Some(parsed.into())
}

fn request_disallows_cache(req_headers: &[(String, String)]) -> bool {
    for (k, v) in req_headers {
        if k.eq_ignore_ascii_case("authorization") || k.eq_ignore_ascii_case("range") {
            return true;
        }
        if k.eq_ignore_ascii_case("cache-control") {
            let cc = parse_cache_control(v);
            if cc.no_cache || cc.no_store {
                return true;
            }
        }
    }
    false
}

fn response_disallows_cache(resp_headers: &HashMap<String, String>) -> bool {
    for (k, v) in resp_headers {
        if k.eq_ignore_ascii_case("set-cookie") {
            return true;
        }
        if k.eq_ignore_ascii_case("vary") {
            for field in v.split(',') {
                let token = field.trim();
                if token == "*"
                    || token.eq_ignore_ascii_case("cookie")
                    || token.eq_ignore_ascii_case("authorization")
                {
                    return true;
                }
            }
        }
    }
    false
}

#[derive(Default)]
struct CacheControlDirectives {
    no_store: bool,
    no_cache: bool,
    immutable: bool,
    max_age: Option<u64>,
    invalid_max_age: bool,
}

fn split_cache_control_directives(header: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = header.as_bytes();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b',' {
            let tok = header[start..i].trim();
            if !tok.is_empty() {
                out.push(tok);
            }
            start = i + 1;
        }
    }
    let tail = header[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

fn unquote_cc_value(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

fn parse_cache_control(header: &str) -> CacheControlDirectives {
    let mut acc = CacheControlDirectives::default();
    accumulate_cache_control(header, &mut acc);
    acc
}

fn accumulate_cache_control(header: &str, acc: &mut CacheControlDirectives) {
    for directive in split_cache_control_directives(header) {
        let (name_raw, val_raw) = match directive.split_once('=') {
            Some((n, v)) => (n.trim(), Some(v.trim())),
            None => (directive.trim(), None),
        };
        if name_raw.eq_ignore_ascii_case("no-store") {
            acc.no_store = true;
        } else if name_raw.eq_ignore_ascii_case("no-cache") {
            acc.no_cache = true;
        } else if name_raw.eq_ignore_ascii_case("immutable") {
            acc.immutable = true;
        } else if name_raw.eq_ignore_ascii_case("max-age") {
            let parsed = val_raw.map(unquote_cc_value).and_then(|v| {
                if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
                    v.parse::<u64>().ok()
                } else {
                    None
                }
            });
            match parsed {
                Some(secs) => {
                    acc.max_age = Some(acc.max_age.map_or(secs, |prev| prev.min(secs)));
                }
                None => acc.invalid_max_age = true,
            }
        }
    }
}

fn response_cache_ttl_secs(resp_headers: &HashMap<String, String>) -> Option<u64> {
    let mut seen = false;
    let mut acc = CacheControlDirectives::default();
    for (k, v) in resp_headers {
        if k.eq_ignore_ascii_case("cache-control") {
            seen = true;
            accumulate_cache_control(v, &mut acc);
        }
    }
    if !seen || acc.no_store || acc.no_cache || acc.invalid_max_age {
        return None;
    }
    if let Some(secs) = acc.max_age {
        if secs == 0 {
            return None;
        }
        return Some(secs.min(MAX_CACHE_TTL_SECS));
    }
    if acc.immutable {
        return Some(DEFAULT_IMMUTABLE_TTL_SECS.min(MAX_CACHE_TTL_SECS));
    }
    None
}

#[cfg(test)]
#[path = "subresource_cache_tests.rs"]
mod tests;
