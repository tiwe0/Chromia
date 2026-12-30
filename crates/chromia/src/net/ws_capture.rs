//! Bounded WebSocket frame bypass capture ring buffer and race-free
//! `wait_for_ws_frame` orchestration, integrated into
//! [`super::capture::NetworkInterceptor`].
//!
//! Strictly pure-Rust interception inside `websocket_ext` (zero JS monkey-patching,
//! zero JS-visible properties/symbols on `globalThis`) with hard FIFO memory
//! bounds (`MAX_WS_CAPTURE_ENTRIES = 256`, `MAX_WS_CAPTURE_TOTAL_BYTES = 16 MiB`)
//! and zero logging of captured frame payloads.

use super::capture::{CaptureError, NetworkInterceptor};
use super::policy::{CompiledUrlPattern, PolicyError, UrlPattern};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

/// Default maximum payload bytes captured per matching WebSocket frame (`1 MiB`).
pub const DEFAULT_WS_CAPTURE_MAX_PAYLOAD_BYTES: usize = 1024 * 1024;
/// Hard ceiling on per-frame captured WebSocket payload bytes (`8 MiB`).
pub const HARD_MAX_WS_CAPTURE_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;
/// Maximum number of retained WebSocket frames in an instance's capture ring.
pub const MAX_WS_CAPTURE_ENTRIES: usize = 256;
/// Maximum total memory footprint retained in an instance's WebSocket capture ring (`16 MiB`).
pub const MAX_WS_CAPTURE_TOTAL_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of persistent WebSocket capture rules per instance.
pub const MAX_WS_CAPTURE_RULES: usize = 64;
/// Default `wait_for_ws_frame` timeout (`15s`).
pub const DEFAULT_WAIT_FOR_WS_FRAME_TIMEOUT_MS: u64 = 15_000;
/// Maximum `wait_for_ws_frame` timeout (`120s`).
pub const MAX_WAIT_FOR_WS_FRAME_TIMEOUT_MS: u64 = 120_000;

/// Rule ID stamped on WebSocket frames captured solely for an active ephemeral waiter.
const EPHEMERAL_WS_WAITER_RULE_ID: &str = "__wait_for_ws_frame__";

fn default_ws_capture_max_payload_bytes() -> usize {
    DEFAULT_WS_CAPTURE_MAX_PAYLOAD_BYTES
}

/// Direction filter for WebSocket capture rules, queries, and waiters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WsDirectionFilter {
    #[default]
    Both,
    Inbound,
    Outbound,
}

impl WsDirectionFilter {
    /// Returns `true` when `dir` satisfies this filter.
    pub fn matches(self, dir: WsDirection) -> bool {
        match self {
            Self::Both => true,
            Self::Inbound => dir == WsDirection::Inbound,
            Self::Outbound => dir == WsDirection::Outbound,
        }
    }
}

/// Direction of a captured WebSocket frame relative to the browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WsDirection {
    Inbound,
    Outbound,
}

/// RFC 6455 frame opcode category recorded by WebSocket bypass capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WsOpcode {
    Text,
    Binary,
    Close,
}

/// Rule selecting which WebSocket frames to record into the bounded capture ring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsCaptureRule {
    pub id: String,
    pub url_pattern: UrlPattern,
    #[serde(default)]
    pub direction: WsDirectionFilter,
    #[serde(default)]
    pub payload_pattern: Option<UrlPattern>,
    #[serde(default = "default_ws_capture_max_payload_bytes")]
    pub max_payload_bytes: usize,
    #[serde(default)]
    pub include_binary: bool,
}

/// One captured WebSocket frame stored in [`NetworkInterceptor`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedWsFrame {
    pub seq: u64,
    pub rule_id: String,
    #[serde(default)]
    pub tab_id: String,
    pub ws_id: u64,
    pub url: String,
    pub direction: WsDirection,
    pub opcode: WsOpcode,
    /// Raw captured frame bytes (truncated to `rule.max_payload_bytes`).
    /// Skipped in JSON serialization in favor of `payload_text` / `payload_base64`.
    #[serde(skip)]
    pub payload: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_base64: Option<String>,
    pub is_binary: bool,
    pub payload_truncated: bool,
    pub captured_at_ms: u64,
}

impl CapturedWsFrame {
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.rule_id.len()
            + self.tab_id.len()
            + self.url.len()
            + self.payload.len()
            + self.payload_text.as_ref().map_or(0, String::len)
            + self.payload_base64.as_ref().map_or(0, String::len)
            + 128
    }
}

/// Filter parameters for [`NetworkInterceptor::query_ws_frames`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsCaptureQuery {
    #[serde(default)]
    pub rule_id: Option<String>,
    #[serde(default)]
    pub since_seq: Option<u64>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub ws_id: Option<u64>,
    #[serde(default)]
    pub direction: Option<WsDirectionFilter>,
    #[serde(default)]
    pub drain: bool,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Parameters for [`NetworkInterceptor::wait_for_ws_frame`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitForWsFrameOptions {
    #[serde(default)]
    pub rule_id: Option<String>,
    #[serde(default)]
    pub url_pattern: Option<UrlPattern>,
    #[serde(default)]
    pub direction: Option<WsDirectionFilter>,
    #[serde(default)]
    pub payload_pattern: Option<UrlPattern>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub since_seq: Option<u64>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Raw WebSocket frame metadata supplied by `websocket_ext` on outbound send,
/// inbound receive, or close.
pub struct WsFrameInput<'a> {
    pub tab_id: &'a str,
    pub ws_id: u64,
    pub url: &'a str,
    pub direction: WsDirection,
    pub opcode: WsOpcode,
    pub payload: &'a [u8],
}

#[derive(Debug, Clone)]
pub(crate) struct CompiledWsCaptureRule {
    id: String,
    url_pattern: CompiledUrlPattern,
    direction: WsDirectionFilter,
    payload_pattern: Option<CompiledUrlPattern>,
    max_payload_bytes: usize,
    include_binary: bool,
}

impl CompiledWsCaptureRule {
    fn matches(&self, url: &str, direction: WsDirection, opcode: WsOpcode, payload: &[u8]) -> bool {
        if !self.direction.matches(direction) {
            return false;
        }
        if opcode == WsOpcode::Binary && !self.include_binary {
            return false;
        }
        if !self.url_pattern.is_match(url) {
            return false;
        }
        if let Some(pat) = &self.payload_pattern
            && !payload_matches(pat, payload)
        {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone)]
struct EphemeralWsWaiterRule {
    id: u64,
    url_pattern: Option<CompiledUrlPattern>,
    direction: WsDirectionFilter,
    payload_pattern: Option<CompiledUrlPattern>,
    tab_id: Option<String>,
}

#[derive(Debug, Default)]
struct WsCaptureRing {
    next_seq: u64,
    total_bytes: usize,
    entries: VecDeque<CapturedWsFrame>,
    next_waiter_id: u64,
    ephemeral_waiters: Vec<EphemeralWsWaiterRule>,
}

impl WsCaptureRing {
    fn push(&mut self, mut entry: CapturedWsFrame) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        entry.seq = self.next_seq;
        let cost = entry.estimated_bytes();
        self.total_bytes = self.total_bytes.saturating_add(cost);
        self.entries.push_back(entry);

        while self.entries.len() > MAX_WS_CAPTURE_ENTRIES
            || (self.total_bytes > MAX_WS_CAPTURE_TOTAL_BYTES && self.entries.len() > 1)
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.estimated_bytes());
            }
        }
        self.next_seq
    }
}

/// Internal ring + race-free notifier embedded inside [`NetworkInterceptor`].
#[derive(Default)]
pub(crate) struct WsCaptureStore {
    ring: Mutex<WsCaptureRing>,
    notify: Notify,
}

impl WsCaptureStore {
    pub(crate) fn new() -> Self {
        Self {
            ring: Mutex::new(WsCaptureRing::default()),
            notify: Notify::new(),
        }
    }

    pub(crate) fn has_ephemeral_waiters(&self) -> bool {
        self.ring
            .lock()
            .is_ok_and(|g| !g.ephemeral_waiters.is_empty())
    }
}

pub(crate) fn compile_ws_capture_rules(
    rules: &[WsCaptureRule],
) -> Result<Vec<CompiledWsCaptureRule>, PolicyError> {
    if rules.len() > MAX_WS_CAPTURE_RULES {
        return Err(PolicyError::InvalidRule(format!(
            "ws_capture_rules exceeds limit ({MAX_WS_CAPTURE_RULES})"
        )));
    }
    let mut compiled = Vec::with_capacity(rules.len());
    let mut seen_ids = HashSet::with_capacity(rules.len());
    for rule in rules {
        let id = rule.id.trim();
        if id.is_empty() || id.len() > 128 {
            return Err(PolicyError::InvalidRule(
                "ws capture rule id must be 1..=128 characters".to_string(),
            ));
        }
        if !seen_ids.insert(id) {
            return Err(PolicyError::InvalidRule(format!(
                "duplicate ws capture rule id '{id}'"
            )));
        }
        if rule.max_payload_bytes > HARD_MAX_WS_CAPTURE_PAYLOAD_BYTES {
            return Err(PolicyError::InvalidRule(format!(
                "ws capture rule '{id}' max_payload_bytes exceeds {HARD_MAX_WS_CAPTURE_PAYLOAD_BYTES}"
            )));
        }
        let payload_pattern = match &rule.payload_pattern {
            Some(p) => Some(p.compile()?),
            None => None,
        };
        compiled.push(CompiledWsCaptureRule {
            id: id.to_string(),
            url_pattern: rule.url_pattern.compile()?,
            direction: rule.direction,
            payload_pattern,
            max_payload_bytes: rule.max_payload_bytes,
            include_binary: rule.include_binary,
        });
    }
    Ok(compiled)
}

impl NetworkInterceptor {
    /// Returns `true` if any persistent [`WsCaptureRule`] or active ephemeral
    /// `wait_for_ws_frame` waiter is currently registered.
    pub fn has_ws_capture_interest(&self) -> bool {
        self.has_persistent_ws_rules() || self.ws_store.has_ephemeral_waiters()
    }

    /// Record a WebSocket frame if it matches a persistent [`WsCaptureRule`]
    /// or an active [`Self::wait_for_ws_frame`] waiter.
    pub fn record_ws_frame(&self, input: WsFrameInput<'_>) -> Option<u64> {
        let matched =
            self.find_matching_ws_rule(input.url, input.direction, input.opcode, input.payload);

        let (rule_id, max_payload_bytes) = if let Some(rule) = matched {
            (rule.id, rule.max_payload_bytes)
        } else {
            let waiter_matches = self.ws_store.ring.lock().ok().is_some_and(|g| {
                g.ephemeral_waiters.iter().any(|w| {
                    w.tab_id.as_deref().is_none_or(|want| input.tab_id == want)
                        && w.direction.matches(input.direction)
                        && w.url_pattern.as_ref().is_none_or(|p| p.is_match(input.url))
                        && w.payload_pattern
                            .as_ref()
                            .is_none_or(|p| payload_matches(p, input.payload))
                })
            });
            if !waiter_matches {
                return None;
            }
            (
                EPHEMERAL_WS_WAITER_RULE_ID.to_string(),
                DEFAULT_WS_CAPTURE_MAX_PAYLOAD_BYTES,
            )
        };

        let (slice, payload_truncated) =
            truncate_payload(input.opcode, input.payload, max_payload_bytes);
        let (payload_text, payload_base64, is_binary) = encode_ws_payload(input.opcode, slice);

        let entry = CapturedWsFrame {
            seq: 0,
            rule_id,
            tab_id: input.tab_id.to_string(),
            ws_id: input.ws_id,
            url: input.url.to_string(),
            direction: input.direction,
            opcode: input.opcode,
            payload: slice.to_vec(),
            payload_text,
            payload_base64,
            is_binary,
            payload_truncated,
            captured_at_ms: now_unix_ms(),
        };

        let seq = self.ws_store.ring.lock().ok()?.push(entry);
        self.ws_store.notify.notify_waiters();
        Some(seq)
    }

    /// Query retained captured WebSocket frames, optionally draining returned entries.
    pub fn query_ws_frames(&self, q: &WsCaptureQuery) -> Vec<CapturedWsFrame> {
        let Ok(mut ring) = self.ws_store.ring.lock() else {
            return Vec::new();
        };
        let max_n = q
            .limit
            .unwrap_or(MAX_WS_CAPTURE_ENTRIES)
            .min(MAX_WS_CAPTURE_ENTRIES);
        if max_n == 0 {
            return Vec::new();
        }
        let dir_filter = q.direction.unwrap_or_default();
        let rule_id = normalize_opt_id(q.rule_id.as_deref());
        let tab_id = normalize_opt_id(q.tab_id.as_deref());
        let matches_query = |e: &CapturedWsFrame| -> bool {
            q.since_seq.is_none_or(|since| e.seq > since)
                && rule_id.is_none_or(|rid| e.rule_id == rid)
                && tab_id.is_none_or(|tid| e.tab_id == tid)
                && q.ws_id.is_none_or(|wid| e.ws_id == wid)
                && dir_filter.matches(e.direction)
        };

        if !q.drain {
            return ring
                .entries
                .iter()
                .filter(|e| matches_query(e))
                .take(max_n)
                .cloned()
                .collect();
        }

        let mut out = Vec::new();
        let mut kept = VecDeque::with_capacity(ring.entries.len());
        let mut kept_bytes = 0usize;
        while let Some(entry) = ring.entries.pop_front() {
            if out.len() < max_n && matches_query(&entry) {
                out.push(entry);
            } else {
                kept_bytes = kept_bytes.saturating_add(entry.estimated_bytes());
                kept.push_back(entry);
            }
        }
        ring.entries = kept;
        ring.total_bytes = kept_bytes;
        out
    }

    /// Return the highest assigned WebSocket capture sequence number (`0` if empty).
    pub fn latest_ws_seq(&self) -> u64 {
        self.ws_store.ring.lock().map(|g| g.next_seq).unwrap_or(0)
    }

    /// Clear all retained captured WebSocket frames (preserving the monotonic `seq`).
    pub fn clear_captured_ws_frames(&self) {
        if let Ok(mut ring) = self.ws_store.ring.lock() {
            ring.entries.clear();
            ring.total_bytes = 0;
        }
    }

    /// Wait race-freely for a captured WebSocket frame matching `opts` with
    /// `seq > since_seq.unwrap_or(0)`.
    pub async fn wait_for_ws_frame(
        &self,
        opts: &WaitForWsFrameOptions,
    ) -> Result<CapturedWsFrame, CaptureError> {
        let timeout_ms = match opts.timeout_ms {
            None => DEFAULT_WAIT_FOR_WS_FRAME_TIMEOUT_MS,
            Some(0) => {
                return Err(CaptureError::InvalidConfig(
                    "timeout_ms must be greater than 0".to_string(),
                ));
            }
            Some(ms) if ms > MAX_WAIT_FOR_WS_FRAME_TIMEOUT_MS => {
                return Err(CaptureError::InvalidConfig(format!(
                    "timeout_ms must not exceed {MAX_WAIT_FOR_WS_FRAME_TIMEOUT_MS}"
                )));
            }
            Some(ms) => ms,
        };
        let compiled_url_pat = match &opts.url_pattern {
            Some(p) => Some(p.compile()?),
            None => None,
        };
        let compiled_payload_pat = match &opts.payload_pattern {
            Some(p) => Some(p.compile()?),
            None => None,
        };
        let dir_filter = opts.direction.unwrap_or_default();
        let since_seq = opts.since_seq.unwrap_or(0);
        let rule_id = normalize_opt_id(opts.rule_id.as_deref());
        let tab_id = normalize_opt_id(opts.tab_id.as_deref());

        let _waiter_guard = rule_id.is_none().then(|| {
            self.register_ephemeral_ws_waiter(
                compiled_url_pat.clone(),
                dir_filter,
                compiled_payload_pat.clone(),
                tab_id.map(str::to_owned),
            )
        });

        let matches_waiter = |e: &CapturedWsFrame| -> bool {
            e.seq > since_seq
                && rule_id.is_none_or(|rid| e.rule_id == rid)
                && tab_id.is_none_or(|tid| e.tab_id == tid)
                && dir_filter.matches(e.direction)
                && compiled_url_pat
                    .as_ref()
                    .is_none_or(|pat| pat.is_match(&e.url))
                && compiled_payload_pat
                    .as_ref()
                    .is_none_or(|pat| frame_payload_matches(pat, e))
        };

        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let notified = self.ws_store.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if let Ok(ring) = self.ws_store.ring.lock()
                && let Some(hit) = ring.entries.iter().find(|e| matches_waiter(e))
            {
                return Ok(hit.clone());
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                if let Ok(ring) = self.ws_store.ring.lock()
                    && let Some(hit) = ring.entries.iter().find(|e| matches_waiter(e))
                {
                    return Ok(hit.clone());
                }
                return Err(CaptureError::WaitTimeout(format!(
                    "wait_for_ws_frame timed out after {timeout_ms}ms"
                )));
            }
        }
    }

    fn register_ephemeral_ws_waiter(
        &self,
        url_pattern: Option<CompiledUrlPattern>,
        direction: WsDirectionFilter,
        payload_pattern: Option<CompiledUrlPattern>,
        tab_id: Option<String>,
    ) -> EphemeralWsWaiterGuard<'_> {
        let id = self
            .ws_store
            .ring
            .lock()
            .map(|mut ring| {
                ring.next_waiter_id = ring.next_waiter_id.saturating_add(1);
                let id = ring.next_waiter_id;
                ring.ephemeral_waiters.push(EphemeralWsWaiterRule {
                    id,
                    url_pattern,
                    direction,
                    payload_pattern,
                    tab_id,
                });
                id
            })
            .unwrap_or(0);
        EphemeralWsWaiterGuard {
            interceptor: self,
            id,
        }
    }
}

struct EphemeralWsWaiterGuard<'a> {
    interceptor: &'a NetworkInterceptor,
    id: u64,
}

impl Drop for EphemeralWsWaiterGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut ring) = self.interceptor.ws_store.ring.lock() {
            ring.ephemeral_waiters.retain(|w| w.id != self.id);
        }
    }
}

pub(crate) fn match_ws_rule<'a>(
    rules: &'a [CompiledWsCaptureRule],
    url: &str,
    direction: WsDirection,
    opcode: WsOpcode,
    payload: &[u8],
) -> Option<&'a CompiledWsCaptureRule> {
    rules
        .iter()
        .find(|r| r.matches(url, direction, opcode, payload))
}

fn normalize_opt_id(val: Option<&str>) -> Option<&str> {
    val.map(str::trim).filter(|s| !s.is_empty())
}

fn payload_matches(pat: &CompiledUrlPattern, payload: &[u8]) -> bool {
    std::str::from_utf8(payload).is_ok_and(|s| pat.is_match(s))
}

fn frame_payload_matches(pat: &CompiledUrlPattern, frame: &CapturedWsFrame) -> bool {
    if let Some(ref text) = frame.payload_text {
        return pat.is_match(text);
    }
    payload_matches(pat, &frame.payload)
}

fn is_utf8_char_boundary(b: u8) -> bool {
    (b as i8) >= -0x40
}

fn truncate_payload(opcode: WsOpcode, payload: &[u8], max_bytes: usize) -> (&[u8], bool) {
    if payload.len() <= max_bytes {
        return (payload, false);
    }
    if opcode != WsOpcode::Binary && std::str::from_utf8(payload).is_ok() {
        let mut end = max_bytes;
        while end > 0 && !is_utf8_char_boundary(payload[end]) {
            end -= 1;
        }
        return (&payload[..end], true);
    }
    (&payload[..max_bytes], true)
}

fn encode_ws_payload(opcode: WsOpcode, slice: &[u8]) -> (Option<String>, Option<String>, bool) {
    match opcode {
        WsOpcode::Binary => (
            None,
            Some(base64::engine::general_purpose::STANDARD.encode(slice)),
            true,
        ),
        WsOpcode::Text | WsOpcode::Close => match std::str::from_utf8(slice) {
            Ok(s) => (Some(s.to_string()), None, false),
            Err(_) => (
                None,
                Some(base64::engine::general_purpose::STANDARD.encode(slice)),
                true,
            ),
        },
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "ws_capture_tests.rs"]
mod tests;
