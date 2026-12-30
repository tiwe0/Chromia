//! Per-instance network request policy: resource-type blocking, URL allow/block
//! patterns, and synthetic mock responses — executed strictly in Rust with
//! zero JS-visible footprint.

use super::url_regex::{CompiledRegex, MAX_REGEX_PATTERN_LEN};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use url::Url;

/// Maximum URL pattern string length (bytes) for substring/glob/regex rules.
pub const MAX_URL_PATTERN_LEN: usize = MAX_REGEX_PATTERN_LEN;
/// Hard ceiling on decoded mock response body bytes (`4 MiB`).
pub const MAX_MOCK_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Maximum number of mock response rules per instance.
pub const MAX_MOCK_RULES: usize = 128;
/// Maximum number of allow or block URL patterns per instance.
pub const MAX_POLICY_PATTERNS: usize = 256;

fn default_mock_status() -> u16 {
    200
}

/// Errors produced while validating or compiling [`NetworkPolicy`] or capture
/// URL patterns.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum PolicyError {
    #[error("{0}")]
    InvalidPattern(String),
    #[error("{0}")]
    InvalidRule(String),
}

/// Browser resource classification for policy blocking and capture filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceType {
    Document,
    Script,
    Stylesheet,
    Image,
    Media,
    Font,
    Fetch,
    Xhr,
    Other,
}

impl ResourceType {
    /// Parse a resource-type hint string (e.g. `sec-fetch-dest` or internal
    /// caller tag) into a [`ResourceType`].
    pub fn from_hint(hint: &str) -> Option<Self> {
        match hint.trim().to_ascii_lowercase().as_str() {
            "document" | "iframe" | "frame" => Some(Self::Document),
            "script" | "worker" | "sharedworker" | "serviceworker" => Some(Self::Script),
            "style" | "stylesheet" => Some(Self::Stylesheet),
            "image" | "img" => Some(Self::Image),
            "media" | "audio" | "video" | "track" => Some(Self::Media),
            "font" => Some(Self::Font),
            "fetch" => Some(Self::Fetch),
            "xhr" | "xmlhttprequest" => Some(Self::Xhr),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// Infer a request's [`ResourceType`] from an explicit hint (if known) or URL
/// path extension heuristics.
pub fn infer_resource_type(url: &str, hint: Option<&str>) -> ResourceType {
    if let Some(h) = hint.and_then(ResourceType::from_hint) {
        return h;
    }
    let path = Url::parse(url)
        .ok()
        .map(|u| u.path().to_ascii_lowercase())
        .unwrap_or_else(|| {
            url.split(['?', '#'])
                .next()
                .unwrap_or(url)
                .to_ascii_lowercase()
        });
    if path.ends_with(".js") || path.ends_with(".mjs") || path.ends_with(".cjs") {
        ResourceType::Script
    } else if path.ends_with(".css") {
        ResourceType::Stylesheet
    } else if path.ends_with(".png")
        || path.ends_with(".jpg")
        || path.ends_with(".jpeg")
        || path.ends_with(".gif")
        || path.ends_with(".webp")
        || path.ends_with(".svg")
        || path.ends_with(".ico")
        || path.ends_with(".avif")
        || path.ends_with(".bmp")
    {
        ResourceType::Image
    } else if path.ends_with(".woff2")
        || path.ends_with(".woff")
        || path.ends_with(".ttf")
        || path.ends_with(".otf")
        || path.ends_with(".eot")
    {
        ResourceType::Font
    } else if path.ends_with(".mp4")
        || path.ends_with(".webm")
        || path.ends_with(".ogg")
        || path.ends_with(".mp3")
        || path.ends_with(".wav")
        || path.ends_with(".m3u8")
        || path.ends_with(".m4s")
    {
        ResourceType::Media
    } else if path.ends_with(".html") || path.ends_with(".htm") {
        ResourceType::Document
    } else {
        ResourceType::Other
    }
}

/// URL matching predicate used across [`NetworkPolicy`] and capture rules.
///
/// Serializes cleanly as `{"substring":"..."}`, `{"glob":"..."}`, or
/// `{"regex":"..."}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UrlPattern {
    Substring(String),
    Glob(String),
    Regex(String),
}

impl UrlPattern {
    /// Validate and compile this pattern for repeated linear-time matching.
    pub fn compile(&self) -> Result<CompiledUrlPattern, PolicyError> {
        match self {
            Self::Substring(s) => {
                if s.is_empty() || s.len() > MAX_URL_PATTERN_LEN {
                    return Err(PolicyError::InvalidPattern(format!(
                        "substring pattern must be 1..={MAX_URL_PATTERN_LEN} bytes"
                    )));
                }
                Ok(CompiledUrlPattern(CompiledUrlPatternInner::Substring(
                    s.clone(),
                )))
            }
            Self::Glob(g) => {
                if g.is_empty() || g.len() > MAX_URL_PATTERN_LEN {
                    return Err(PolicyError::InvalidPattern(format!(
                        "glob pattern must be 1..={MAX_URL_PATTERN_LEN} bytes"
                    )));
                }
                Ok(CompiledUrlPattern(CompiledUrlPatternInner::Glob(
                    g.chars().collect(),
                )))
            }
            Self::Regex(r) => {
                if r.is_empty() || r.len() > MAX_URL_PATTERN_LEN {
                    return Err(PolicyError::InvalidPattern(format!(
                        "regex pattern must be 1..={MAX_URL_PATTERN_LEN} bytes"
                    )));
                }
                let compiled = CompiledRegex::compile(r).map_err(PolicyError::InvalidPattern)?;
                Ok(CompiledUrlPattern(CompiledUrlPatternInner::Regex(compiled)))
            }
        }
    }

    /// One-shot validation and match helper.
    pub fn matches(&self, url: &str) -> Result<bool, PolicyError> {
        Ok(self.compile()?.is_match(url))
    }
}

/// Pre-compiled, ReDoS-safe URL matcher.
#[derive(Debug, Clone)]
pub struct CompiledUrlPattern(CompiledUrlPatternInner);

#[derive(Debug, Clone)]
enum CompiledUrlPatternInner {
    Substring(String),
    Glob(Vec<char>),
    Regex(CompiledRegex),
}

impl CompiledUrlPattern {
    /// Returns `true` when `url` matches this compiled pattern.
    pub fn is_match(&self, url: &str) -> bool {
        match &self.0 {
            CompiledUrlPatternInner::Substring(sub) => url.contains(sub.as_str()),
            CompiledUrlPatternInner::Glob(pat) => glob_matches(pat, url),
            CompiledUrlPatternInner::Regex(re) => re.is_match(url),
        }
    }
}

/// Iterative linear-time wildcard glob matcher (`*` = any sequence, `?` = one char).
fn glob_matches(pat: &[char], text: &str) -> bool {
    let txt: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while t < txt.len() {
        if p < pat.len() && (pat[p] == '?' || pat[p] == txt[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == '*' {
            star_idx = Some(p);
            match_idx = t;
            p += 1;
        } else if let Some(si) = star_idx {
            p = si + 1;
            match_idx += 1;
            t = match_idx;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }
    p == pat.len()
}

/// Rule that fulfills matching requests synthetically without touching the network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MockResponseRule {
    pub id: String,
    pub url_pattern: UrlPattern,
    #[serde(default)]
    pub methods: Vec<String>,
    #[serde(default = "default_mock_status")]
    pub status: u16,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub body_base64: Option<String>,
}

/// Concrete synthetic response returned on [`PolicyDecision::Mock`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockPayload {
    pub rule_id: String,
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

/// Per-instance request blocking, allow-list override, and mock configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkPolicy {
    #[serde(default)]
    pub block_resource_types: Vec<ResourceType>,
    #[serde(default)]
    pub block_url_patterns: Vec<UrlPattern>,
    #[serde(default)]
    pub allow_url_patterns: Vec<UrlPattern>,
    #[serde(default)]
    pub mock_responses: Vec<MockResponseRule>,
}

impl NetworkPolicy {
    /// Returns `true` when no blocks or mocks are configured.
    pub fn is_empty(&self) -> bool {
        self.block_resource_types.is_empty()
            && self.block_url_patterns.is_empty()
            && self.allow_url_patterns.is_empty()
            && self.mock_responses.is_empty()
    }

    /// Validate all rules and patterns without retaining the compiled form.
    pub fn validate(&self) -> Result<(), PolicyError> {
        let _ = self.compile()?;
        Ok(())
    }

    /// Validate and compile this policy for fast per-request evaluation.
    pub fn compile(&self) -> Result<CompiledPolicy, PolicyError> {
        if self.block_url_patterns.len() > MAX_POLICY_PATTERNS
            || self.allow_url_patterns.len() > MAX_POLICY_PATTERNS
        {
            return Err(PolicyError::InvalidRule(format!(
                "URL pattern list exceeds limit ({MAX_POLICY_PATTERNS})"
            )));
        }
        if self.mock_responses.len() > MAX_MOCK_RULES {
            return Err(PolicyError::InvalidRule(format!(
                "mock_responses exceeds limit ({MAX_MOCK_RULES})"
            )));
        }

        let block_types: HashSet<ResourceType> =
            self.block_resource_types.iter().copied().collect();
        let mut block_urls =
            Vec::with_capacity(self.block_url_patterns.len().min(MAX_POLICY_PATTERNS));
        for p in &self.block_url_patterns {
            block_urls.push(p.compile()?);
        }
        let mut allow_urls =
            Vec::with_capacity(self.allow_url_patterns.len().min(MAX_POLICY_PATTERNS));
        for p in &self.allow_url_patterns {
            allow_urls.push(p.compile()?);
        }
        let mut mocks = Vec::with_capacity(self.mock_responses.len().min(MAX_MOCK_RULES));
        for rule in &self.mock_responses {
            mocks.push(compile_mock_rule(rule)?);
        }
        Ok(CompiledPolicy {
            block_types,
            block_urls,
            allow_urls,
            mocks,
        })
    }
}

fn compile_mock_rule(rule: &MockResponseRule) -> Result<CompiledMockRule, PolicyError> {
    let id = rule.id.trim();
    if id.is_empty() || id.len() > 128 {
        return Err(PolicyError::InvalidRule(
            "mock rule id must be 1..=128 characters".to_string(),
        ));
    }
    if !(100..=599).contains(&rule.status) {
        return Err(PolicyError::InvalidRule(format!(
            "mock rule '{id}' status {} must be in 100..=599",
            rule.status
        )));
    }
    if rule.body.is_some() && rule.body_base64.is_some() {
        return Err(PolicyError::InvalidRule(format!(
            "mock rule '{id}' cannot set both body and body_base64"
        )));
    }
    let body = if let Some(b64) = &rule.body_base64 {
        const MAX_MOCK_BODY_BASE64_LEN: usize = (MAX_MOCK_BODY_BYTES / 3 + 2) * 4;
        if b64.len() > MAX_MOCK_BODY_BASE64_LEN {
            return Err(PolicyError::InvalidRule(format!(
                "mock rule '{id}' body exceeds {MAX_MOCK_BODY_BYTES} bytes"
            )));
        }
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(b64.as_bytes())
            .map_err(|e| {
                PolicyError::InvalidRule(format!("mock rule '{id}' invalid base64: {e}"))
            })?;
        if decoded.len() > MAX_MOCK_BODY_BYTES {
            return Err(PolicyError::InvalidRule(format!(
                "mock rule '{id}' body exceeds {MAX_MOCK_BODY_BYTES} bytes"
            )));
        }
        decoded
    } else if let Some(text) = &rule.body {
        if text.len() > MAX_MOCK_BODY_BYTES {
            return Err(PolicyError::InvalidRule(format!(
                "mock rule '{id}' body exceeds {MAX_MOCK_BODY_BYTES} bytes"
            )));
        }
        text.as_bytes().to_vec()
    } else {
        Vec::new()
    };

    let mut headers = HashMap::with_capacity(rule.headers.len() + 1);
    for (k, v) in &rule.headers {
        validate_header_pair(k, v)?;
        headers.insert(k.trim().to_ascii_lowercase(), v.clone());
    }
    if let Some(ct) = &rule.content_type {
        validate_header_pair("content-type", ct)?;
        headers
            .entry("content-type".to_string())
            .or_insert_with(|| ct.clone());
    }

    let pattern = rule.url_pattern.compile()?;
    let methods: Vec<String> = rule
        .methods
        .iter()
        .map(|m| m.trim().to_ascii_uppercase())
        .filter(|m| !m.is_empty())
        .collect();

    Ok(CompiledMockRule {
        id: id.to_string(),
        pattern,
        methods,
        status: rule.status,
        headers,
        body,
    })
}

pub(crate) fn validate_header_pair(name: &str, value: &str) -> Result<(), PolicyError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.starts_with(':')
        || trimmed.contains(['\r', '\n', '\0', ' '])
        || value.contains(['\r', '\n', '\0'])
    {
        return Err(PolicyError::InvalidRule(format!(
            "invalid HTTP header '{name}'"
        )));
    }
    Ok(())
}

/// Decision returned by [`CompiledPolicy::decide`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    Block,
    Mock(MockPayload),
}

#[derive(Debug, Clone)]
struct CompiledMockRule {
    id: String,
    pattern: CompiledUrlPattern,
    methods: Vec<String>,
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

/// Pre-compiled [`NetworkPolicy`] stored inside [`super::capture::NetworkInterceptor`].
#[derive(Debug, Clone, Default)]
pub struct CompiledPolicy {
    block_types: HashSet<ResourceType>,
    block_urls: Vec<CompiledUrlPattern>,
    allow_urls: Vec<CompiledUrlPattern>,
    mocks: Vec<CompiledMockRule>,
}

impl CompiledPolicy {
    /// Evaluate policy precedence for `(method, url, resource_type)`:
    /// 1. First matching `mock_responses` rule → [`PolicyDecision::Mock`].
    /// 2. Any matching `allow_url_patterns` → [`PolicyDecision::Allow`] (always
    ///    overrides both `block_resource_types` and `block_url_patterns`).
    /// 3. Matching `block_resource_types` or `block_url_patterns` →
    ///    [`PolicyDecision::Block`].
    /// 4. Otherwise [`PolicyDecision::Allow`].
    pub fn decide(&self, method: &str, url: &str, resource_type: ResourceType) -> PolicyDecision {
        for mock in &self.mocks {
            let method_ok = mock.methods.is_empty()
                || mock.methods.iter().any(|m| m.eq_ignore_ascii_case(method));
            if method_ok && mock.pattern.is_match(url) {
                return PolicyDecision::Mock(MockPayload {
                    rule_id: mock.id.clone(),
                    status: mock.status,
                    headers: mock.headers.clone(),
                    body: mock.body.clone(),
                });
            }
        }
        if self.allow_urls.iter().any(|p| p.is_match(url)) {
            return PolicyDecision::Allow;
        }
        if self.block_types.contains(&resource_type)
            || self.block_urls.iter().any(|p| p.is_match(url))
        {
            return PolicyDecision::Block;
        }
        PolicyDecision::Allow
    }
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
