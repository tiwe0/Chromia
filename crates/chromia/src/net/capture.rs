//! Bounded network response capture ring buffer and race-free
//! `wait_for_response` orchestration, backed by [`super::policy::CompiledPolicy`].
//!
//! Strictly pure-Rust interception (zero JS-visible properties/symbols on
//! `globalThis`) with hard FIFO memory bounds (`MAX_CAPTURE_ENTRIES = 128`,
//! `MAX_CAPTURE_TOTAL_BYTES = 32 MiB`) and zero logging of captured headers or
//! bodies.

use super::policy::{
    CompiledPolicy, CompiledUrlPattern, PolicyDecision, PolicyError, ResourceType,
};
use super::ws_capture::{
    CompiledWsCaptureRule, WsCaptureStore, WsDirection, WsOpcode, compile_ws_capture_rules,
    match_ws_rule,
};
use base64::Engine as _;
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

pub use super::capture_types::{
    CaptureError, CaptureQuery, CaptureRule, CapturedExchange, DEFAULT_CAPTURE_MAX_BODY_BYTES,
    DEFAULT_WAIT_FOR_RESPONSE_TIMEOUT_MS, ExchangeInput, HARD_MAX_CAPTURE_BODY_BYTES,
    MAX_CAPTURE_ENTRIES, MAX_CAPTURE_RULES, MAX_CAPTURE_TOTAL_BYTES,
    MAX_WAIT_FOR_RESPONSE_TIMEOUT_MS, NetworkRulesConfig, WaitForResponseOptions,
};
pub(crate) use super::capture_types::{detect_binary, header_value_ci};

/// Rule ID stamped on exchanges captured solely for an active ephemeral waiter.
const EPHEMERAL_WAITER_RULE_ID: &str = "__wait_for_response__";

impl NetworkRulesConfig {
    /// Validate both capture rules and policy rules.
    pub fn validate(&self) -> Result<(), PolicyError> {
        let _ = compile_rules(self)?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct CompiledCaptureRule {
    id: String,
    pattern: CompiledUrlPattern,
    methods: Vec<String>,
    content_types: Vec<String>,
    max_body_bytes: usize,
    capture_request_headers: bool,
    capture_request_body: bool,
}

impl CompiledCaptureRule {
    fn matches(&self, method: &str, url: &str, content_type: Option<&str>) -> bool {
        if !self.methods.is_empty() && !self.methods.iter().any(|m| m.eq_ignore_ascii_case(method))
        {
            return false;
        }
        if !self.content_types.is_empty() {
            let ct = content_type.unwrap_or("").to_ascii_lowercase();
            if !self.content_types.iter().any(|want| ct.contains(want)) {
                return false;
            }
        }
        self.pattern.is_match(url)
    }
}

#[derive(Debug, Clone, Default)]
struct CompiledRules {
    raw: NetworkRulesConfig,
    capture: Vec<CompiledCaptureRule>,
    ws_capture: Vec<CompiledWsCaptureRule>,
    policy: CompiledPolicy,
}

#[derive(Debug, Clone)]
struct EphemeralWaiterRule {
    id: u64,
    pattern: Option<CompiledUrlPattern>,
    methods: Vec<String>,
    status: Option<u16>,
    tab_id: Option<String>,
}

#[derive(Debug, Default)]
struct CaptureRing {
    next_seq: u64,
    total_bytes: usize,
    entries: VecDeque<CapturedExchange>,
    next_waiter_id: u64,
    ephemeral_waiters: Vec<EphemeralWaiterRule>,
}

impl CaptureRing {
    fn push(&mut self, mut entry: CapturedExchange) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        entry.seq = self.next_seq;
        let cost = entry.estimated_bytes();
        self.total_bytes = self.total_bytes.saturating_add(cost);
        self.entries.push_back(entry);

        while self.entries.len() > MAX_CAPTURE_ENTRIES
            || (self.total_bytes > MAX_CAPTURE_TOTAL_BYTES && self.entries.len() > 1)
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.estimated_bytes());
            }
        }
        self.next_seq
    }
}

/// Thread-safe per-instance network policy evaluator, bounded HTTP & WebSocket
/// capture rings, and race-free `wait_for_response` / `wait_for_ws_frame`
/// notifiers.
pub struct NetworkInterceptor {
    rules: RwLock<CompiledRules>,
    ring: Mutex<CaptureRing>,
    notify: Notify,
    pub(crate) ws_store: WsCaptureStore,
}

impl Default for NetworkInterceptor {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkInterceptor {
    /// Create an empty interceptor (allows all requests, captures none).
    pub fn new() -> Self {
        Self {
            rules: RwLock::new(CompiledRules::default()),
            ring: Mutex::new(CaptureRing::default()),
            notify: Notify::new(),
            ws_store: WsCaptureStore::new(),
        }
    }

    /// Create an interceptor pre-loaded with a validated [`NetworkRulesConfig`].
    pub fn from_config(cfg: NetworkRulesConfig) -> Result<Self, PolicyError> {
        let compiled = compile_rules(&cfg)?;
        Ok(Self {
            rules: RwLock::new(compiled),
            ring: Mutex::new(CaptureRing::default()),
            notify: Notify::new(),
            ws_store: WsCaptureStore::new(),
        })
    }

    /// Atomically replace this interceptor's policy and capture rules.
    pub fn set_rules(&self, cfg: NetworkRulesConfig) -> Result<(), PolicyError> {
        let compiled = compile_rules(&cfg)?;
        if let Ok(mut guard) = self.rules.write() {
            *guard = compiled;
        }
        Ok(())
    }

    /// Snapshot the currently installed [`NetworkRulesConfig`].
    pub fn rules_config(&self) -> NetworkRulesConfig {
        self.rules.read().map(|g| g.raw.clone()).unwrap_or_default()
    }

    /// Evaluate the installed [`super::policy::NetworkPolicy`] for an outbound request.
    pub fn decide_policy(
        &self,
        method: &str,
        url: &str,
        resource_type: ResourceType,
    ) -> PolicyDecision {
        self.rules
            .read()
            .map(|g| g.policy.decide(method, url, resource_type))
            .unwrap_or(PolicyDecision::Allow)
    }

    /// Returns `true` if any persistent capture rule or active ephemeral waiter
    /// is currently registered.
    pub fn has_capture_interest(&self) -> bool {
        if self.rules.read().is_ok_and(|g| !g.capture.is_empty()) {
            return true;
        }
        self.ring
            .lock()
            .is_ok_and(|g| !g.ephemeral_waiters.is_empty())
    }

    pub(crate) fn has_persistent_ws_rules(&self) -> bool {
        self.rules.read().is_ok_and(|g| !g.ws_capture.is_empty())
    }

    pub(crate) fn find_matching_ws_rule(
        &self,
        url: &str,
        direction: WsDirection,
        opcode: WsOpcode,
        payload: &[u8],
    ) -> Option<CompiledWsCaptureRule> {
        self.rules
            .read()
            .ok()
            .and_then(|g| match_ws_rule(&g.ws_capture, url, direction, opcode, payload).cloned())
    }

    /// Record a completed HTTP exchange if it matches a persistent [`CaptureRule`]
    /// or an active [`Self::wait_for_response`] waiter.
    pub fn record_exchange(&self, input: ExchangeInput<'_>) -> Option<u64> {
        let content_type = header_value_ci(input.response_headers, "content-type");
        let matched = self.rules.read().ok().and_then(|g| {
            g.capture
                .iter()
                .find(|r| r.matches(input.method, input.url, content_type))
                .cloned()
        });

        let (rule_id, max_body_bytes, cap_req_hdrs, cap_req_body) = if let Some(rule) = matched {
            (
                rule.id,
                rule.max_body_bytes,
                rule.capture_request_headers,
                rule.capture_request_body,
            )
        } else {
            let waiter_matches = self.ring.lock().ok().is_some_and(|g| {
                g.ephemeral_waiters.iter().any(|w| {
                    w.tab_id
                        .as_deref()
                        .is_none_or(|want| input.tab_id == Some(want))
                        && w.status.is_none_or(|st| st == input.status)
                        && (w.methods.is_empty()
                            || w.methods
                                .iter()
                                .any(|m| m.eq_ignore_ascii_case(input.method)))
                        && w.pattern.as_ref().is_none_or(|p| p.is_match(input.url))
                })
            });
            if !waiter_matches {
                return None;
            }
            (
                EPHEMERAL_WAITER_RULE_ID.to_string(),
                DEFAULT_CAPTURE_MAX_BODY_BYTES,
                false,
                false,
            )
        };

        let body_truncated = input.response_body.len() > max_body_bytes;
        let slice = if body_truncated {
            &input.response_body[..max_body_bytes]
        } else {
            input.response_body
        };
        let (body_text, body_base64) = encode_body_view(content_type, slice);
        let is_binary = body_text.is_none();

        let request_headers = cap_req_hdrs.then(|| {
            input
                .request_headers
                .unwrap_or(&[])
                .iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
                .collect::<HashMap<_, _>>()
        });
        let request_body = cap_req_body
            .then(|| {
                input.request_body.map(|b| {
                    let cap = b.len().min(max_body_bytes);
                    match std::str::from_utf8(&b[..cap]) {
                        Ok(s) => s.to_string(),
                        Err(_) => format!(
                            "base64:{}",
                            base64::engine::general_purpose::STANDARD.encode(&b[..cap])
                        ),
                    }
                })
            })
            .flatten();

        let entry = CapturedExchange {
            seq: 0,
            rule_id,
            tab_id: input.tab_id.map(str::to_owned),
            method: input.method.to_ascii_uppercase(),
            url: input.url.to_string(),
            status: input.status,
            response_headers: input.response_headers.clone(),
            body: slice.to_vec(),
            body_text,
            body_base64,
            is_binary,
            body_truncated,
            request_headers,
            request_body,
            duration_ms: input.duration_ms,
            captured_at_ms: now_unix_ms(),
        };

        let seq = self.ring.lock().ok()?.push(entry);
        self.notify.notify_waiters();
        Some(seq)
    }

    /// Query retained captured exchanges, optionally draining returned entries.
    pub fn query(&self, q: &CaptureQuery) -> Vec<CapturedExchange> {
        let Ok(mut ring) = self.ring.lock() else {
            return Vec::new();
        };
        let max_n = q
            .limit
            .unwrap_or(MAX_CAPTURE_ENTRIES)
            .min(MAX_CAPTURE_ENTRIES);
        if max_n == 0 {
            return Vec::new();
        }
        let matches_query = |e: &CapturedExchange| -> bool {
            q.since_seq.is_none_or(|since| e.seq > since)
                && q.rule_id.as_deref().is_none_or(|rid| e.rule_id == rid)
                && q.tab_id
                    .as_deref()
                    .is_none_or(|tid| e.tab_id.as_deref() == Some(tid))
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

    /// Return the highest assigned capture sequence number (`0` if empty).
    pub fn latest_seq(&self) -> u64 {
        self.ring.lock().map(|g| g.next_seq).unwrap_or(0)
    }

    /// Clear all retained captured exchanges (preserving the monotonic `seq`).
    pub fn clear_captured(&self) {
        if let Ok(mut ring) = self.ring.lock() {
            ring.entries.clear();
            ring.total_bytes = 0;
        }
    }

    /// Wait race-freely for a captured exchange matching `opts` with `seq >
    /// since_seq.unwrap_or(0)`.
    pub async fn wait_for_response(
        &self,
        opts: &WaitForResponseOptions,
    ) -> Result<CapturedExchange, CaptureError> {
        let timeout_ms = match opts.timeout_ms {
            None => DEFAULT_WAIT_FOR_RESPONSE_TIMEOUT_MS,
            Some(0) => {
                return Err(CaptureError::InvalidConfig(
                    "timeout_ms must be greater than 0".to_string(),
                ));
            }
            Some(ms) if ms > MAX_WAIT_FOR_RESPONSE_TIMEOUT_MS => {
                return Err(CaptureError::InvalidConfig(format!(
                    "timeout_ms must not exceed {MAX_WAIT_FOR_RESPONSE_TIMEOUT_MS}"
                )));
            }
            Some(ms) => ms,
        };
        if let Some(st) = opts.status
            && !(100..=599).contains(&st)
        {
            return Err(CaptureError::InvalidConfig(format!(
                "status {st} must be in 100..=599"
            )));
        }
        let compiled_pat = match &opts.url_pattern {
            Some(p) => Some(p.compile()?),
            None => None,
        };
        let methods: Vec<String> = opts
            .methods
            .iter()
            .map(|m| m.trim().to_ascii_uppercase())
            .filter(|m| !m.is_empty())
            .collect();

        let since_seq = opts.since_seq.unwrap_or(0);
        let _waiter_guard = opts.rule_id.is_none().then(|| {
            self.register_ephemeral_waiter(
                compiled_pat.clone(),
                methods.clone(),
                opts.status,
                opts.tab_id.clone(),
            )
        });

        let matches_waiter = |e: &CapturedExchange| -> bool {
            e.seq > since_seq
                && opts.rule_id.as_deref().is_none_or(|rid| e.rule_id == rid)
                && opts
                    .tab_id
                    .as_deref()
                    .is_none_or(|tid| e.tab_id.as_deref() == Some(tid))
                && opts.status.is_none_or(|st| e.status == st)
                && (methods.is_empty() || methods.iter().any(|m| m.eq_ignore_ascii_case(&e.method)))
                && compiled_pat.as_ref().is_none_or(|pat| pat.is_match(&e.url))
        };

        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if let Ok(ring) = self.ring.lock()
                && let Some(hit) = ring.entries.iter().find(|e| matches_waiter(e))
            {
                return Ok(hit.clone());
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                if let Ok(ring) = self.ring.lock()
                    && let Some(hit) = ring.entries.iter().find(|e| matches_waiter(e))
                {
                    return Ok(hit.clone());
                }
                return Err(CaptureError::WaitTimeout(format!(
                    "wait_for_response timed out after {timeout_ms}ms"
                )));
            }
        }
    }

    fn register_ephemeral_waiter(
        &self,
        pattern: Option<CompiledUrlPattern>,
        methods: Vec<String>,
        status: Option<u16>,
        tab_id: Option<String>,
    ) -> EphemeralWaiterGuard<'_> {
        let id = self
            .ring
            .lock()
            .map(|mut ring| {
                ring.next_waiter_id = ring.next_waiter_id.saturating_add(1);
                let id = ring.next_waiter_id;
                ring.ephemeral_waiters.push(EphemeralWaiterRule {
                    id,
                    pattern,
                    methods,
                    status,
                    tab_id,
                });
                id
            })
            .unwrap_or(0);
        EphemeralWaiterGuard {
            interceptor: self,
            id,
        }
    }
}

struct EphemeralWaiterGuard<'a> {
    interceptor: &'a NetworkInterceptor,
    id: u64,
}

impl Drop for EphemeralWaiterGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut ring) = self.interceptor.ring.lock() {
            ring.ephemeral_waiters.retain(|w| w.id != self.id);
        }
    }
}

fn encode_body_view(content_type: Option<&str>, slice: &[u8]) -> (Option<String>, Option<String>) {
    if detect_binary(content_type, slice) {
        return (
            None,
            Some(base64::engine::general_purpose::STANDARD.encode(slice)),
        );
    }
    match std::str::from_utf8(slice) {
        Ok(s) => (Some(s.to_string()), None),
        Err(_) => (
            None,
            Some(base64::engine::general_purpose::STANDARD.encode(slice)),
        ),
    }
}

fn compile_rules(cfg: &NetworkRulesConfig) -> Result<CompiledRules, PolicyError> {
    if cfg.capture_rules.len() > MAX_CAPTURE_RULES {
        return Err(PolicyError::InvalidRule(format!(
            "capture_rules exceeds limit ({MAX_CAPTURE_RULES})"
        )));
    }
    let mut capture = Vec::with_capacity(cfg.capture_rules.len().min(MAX_CAPTURE_RULES));
    for rule in &cfg.capture_rules {
        let id = rule.id.trim();
        if id.is_empty() || id.len() > 128 {
            return Err(PolicyError::InvalidRule(
                "capture rule id must be 1..=128 characters".to_string(),
            ));
        }
        if rule.max_body_bytes > HARD_MAX_CAPTURE_BODY_BYTES {
            return Err(PolicyError::InvalidRule(format!(
                "capture rule '{id}' max_body_bytes exceeds {HARD_MAX_CAPTURE_BODY_BYTES}"
            )));
        }
        capture.push(CompiledCaptureRule {
            id: id.to_string(),
            pattern: rule.url_pattern.compile()?,
            methods: rule
                .methods
                .iter()
                .map(|m| m.trim().to_ascii_uppercase())
                .filter(|m| !m.is_empty())
                .collect(),
            content_types: rule
                .content_types
                .iter()
                .map(|ct| ct.trim().to_ascii_lowercase())
                .filter(|ct| !ct.is_empty())
                .collect(),
            max_body_bytes: rule.max_body_bytes,
            capture_request_headers: rule.capture_request_headers,
            capture_request_body: rule.capture_request_body,
        });
    }
    let ws_capture = compile_ws_capture_rules(&cfg.ws_capture_rules)?;
    let policy = cfg.policy.compile()?;
    Ok(CompiledRules {
        raw: cfg.clone(),
        capture,
        ws_capture,
        policy,
    })
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::policy::{NetworkPolicy, UrlPattern};
    use std::sync::Arc;

    #[test]
    fn capture_ring_evicts_fifo_and_truncates_body() {
        let interceptor = NetworkInterceptor::from_config(NetworkRulesConfig {
            capture_rules: vec![CaptureRule {
                id: "api".into(),
                url_pattern: UrlPattern::Substring("/api/".into()),
                methods: vec![],
                content_types: vec!["json".into()],
                max_body_bytes: 8,
                capture_request_headers: false,
                capture_request_body: false,
            }],
            policy: NetworkPolicy::default(),
            ..Default::default()
        })
        .unwrap();

        let headers = HashMap::from([("content-type".into(), "application/json".into())]);
        for i in 0..(MAX_CAPTURE_ENTRIES + 10) {
            let body = format!(r#"{{"index":{i}}}"#);
            let seq = interceptor.record_exchange(ExchangeInput {
                tab_id: Some("t1"),
                method: "GET",
                url: &format!("https://api.test/api/item/{i}"),
                status: 200,
                response_headers: &headers,
                response_body: body.as_bytes(),
                request_headers: None,
                request_body: None,
                duration_ms: 5,
            });
            assert_eq!(seq, Some((i + 1) as u64));
        }

        let all = interceptor.query(&CaptureQuery::default());
        assert_eq!(all.len(), MAX_CAPTURE_ENTRIES);
        assert_eq!(all[0].seq, 11);
        assert!(all[0].body_truncated);
        assert_eq!(all[0].body.len(), 8);
        assert!(all[0].request_headers.is_none());

        let drained = interceptor.query(&CaptureQuery {
            since_seq: Some(all.last().unwrap().seq - 2),
            drain: true,
            ..Default::default()
        });
        assert_eq!(drained.len(), 2);
        assert_eq!(
            interceptor.query(&CaptureQuery::default()).len(),
            MAX_CAPTURE_ENTRIES - 2
        );
    }

    #[tokio::test]
    async fn wait_for_response_wakes_race_free_and_supports_ephemeral_waiter() {
        let interceptor = Arc::new(NetworkInterceptor::new());
        let i_clone = interceptor.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let hdrs = HashMap::from([("content-type".into(), "application/json".into())]);
            i_clone.record_exchange(ExchangeInput {
                tab_id: Some("tab-9"),
                method: "POST",
                url: "https://shop.test/graphql?op=search",
                status: 200,
                response_headers: &hdrs,
                response_body: br#"{"items":[1,2,3]}"#,
                request_headers: None,
                request_body: None,
                duration_ms: 12,
            });
        });

        let hit = interceptor
            .wait_for_response(&WaitForResponseOptions {
                url_pattern: Some(UrlPattern::Substring("/graphql".into())),
                methods: vec!["POST".into()],
                status: Some(200),
                tab_id: Some("tab-9".into()),
                timeout_ms: Some(2_000),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(hit.seq, 1);
        assert_eq!(hit.body_text.as_deref(), Some(r#"{"items":[1,2,3]}"#));
        assert!(!interceptor.has_capture_interest());
    }
}
