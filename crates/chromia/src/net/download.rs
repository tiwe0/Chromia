//! Bounded per-instance download stream capture (`DownloadInterceptor`) and
//! race-free `wait_for_download` orchestration.
//!
//! Strictly pure-Rust interception (zero JS globals, zero `unsafe`, zero
//! `#[allow(`) with FIFO memory bounds (`MAX_DOWNLOADS = 32`,
//! `MAX_DOWNLOAD_FILE_BYTES = 16 MiB`, `MAX_DOWNLOAD_TOTAL_BYTES = 32 MiB`)
//! and zero logging of captured file bytes or cookies.

use super::capture::CaptureError;
use super::capture_types::header_value_ci;
use super::policy::UrlPattern;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

/// Maximum number of retained downloads in an instance's FIFO download ring.
pub const MAX_DOWNLOADS: usize = 32;
/// Maximum byte length retained for a single captured download (`16 MiB`).
pub const MAX_DOWNLOAD_FILE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum total payload bytes retained across an instance's download ring (`32 MiB`).
pub const MAX_DOWNLOAD_TOTAL_BYTES: usize = 32 * 1024 * 1024;
/// Default `wait_for_download` timeout (`15s`).
pub const DEFAULT_WAIT_FOR_DOWNLOAD_TIMEOUT_MS: u64 = 15_000;
/// Maximum `wait_for_download` timeout (`120s`).
pub const MAX_WAIT_FOR_DOWNLOAD_TIMEOUT_MS: u64 = 120_000;

/// Maximum filename length in bytes after sanitization.
const MAX_FILENAME_BYTES: usize = 255;
/// Hard ceiling on decoded `data:` URI downloads before truncation.
const MAX_DATA_URL_DECODE_BYTES: usize = MAX_DOWNLOAD_FILE_BYTES + 1;

/// One captured download stored in [`DownloadInterceptor`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedDownload {
    pub seq: u64,
    pub tab_id: String,
    pub url: String,
    pub suggested_filename: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub status: u16,
    pub size_bytes: usize,
    /// Raw captured bytes (truncated to [`MAX_DOWNLOAD_FILE_BYTES`]).
    /// Skipped in JSON serialization in favor of `body_base64`.
    #[serde(skip)]
    pub body: Vec<u8>,
    pub body_base64: String,
    pub truncated: bool,
    pub captured_at_ms: u64,
}

/// Filter parameters for [`DownloadInterceptor::query`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadQuery {
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub since_seq: Option<u64>,
    #[serde(default)]
    pub filename_pattern: Option<UrlPattern>,
    #[serde(default)]
    pub drain: bool,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Parameters for [`DownloadInterceptor::wait_for_download`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitForDownloadOptions {
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub since_seq: Option<u64>,
    #[serde(default)]
    pub filename_pattern: Option<UrlPattern>,
    #[serde(default)]
    pub url_pattern: Option<UrlPattern>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Raw download input supplied by navigation or `<a download>` capture hooks.
pub struct DownloadInput<'a> {
    pub tab_id: &'a str,
    pub url: &'a str,
    pub suggested_filename: Option<&'a str>,
    pub content_disposition: Option<&'a str>,
    pub content_type: Option<&'a str>,
    pub status: u16,
    pub body: &'a [u8],
}

#[derive(Debug, Default)]
struct DownloadRing {
    next_seq: u64,
    total_bytes: usize,
    entries: VecDeque<CapturedDownload>,
}

impl DownloadRing {
    fn push(&mut self, mut entry: CapturedDownload) -> CapturedDownload {
        self.next_seq = self.next_seq.saturating_add(1);
        entry.seq = self.next_seq;
        let cost = entry.body.len();
        self.total_bytes = self.total_bytes.saturating_add(cost);
        let cloned = entry.clone();
        self.entries.push_back(entry);

        while self.entries.len() > MAX_DOWNLOADS
            || (self.total_bytes > MAX_DOWNLOAD_TOTAL_BYTES && self.entries.len() > 1)
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.body.len());
            }
        }
        cloned
    }
}

/// Thread-safe per-instance bounded download capture ring and race-free
/// `wait_for_download` notifier.
pub struct DownloadInterceptor {
    ring: Mutex<DownloadRing>,
    notify: Notify,
}

impl Default for DownloadInterceptor {
    fn default() -> Self {
        Self::new()
    }
}

impl DownloadInterceptor {
    /// Create an empty download interceptor.
    pub fn new() -> Self {
        Self {
            ring: Mutex::new(DownloadRing::default()),
            notify: Notify::new(),
        }
    }

    /// Record a completed download into the bounded FIFO ring and wake waiters.
    pub fn record(&self, input: DownloadInput<'_>) -> CapturedDownload {
        let truncated = input.body.len() > MAX_DOWNLOAD_FILE_BYTES;
        let slice = if truncated {
            &input.body[..MAX_DOWNLOAD_FILE_BYTES]
        } else {
            input.body
        };
        let suggested_filename = resolve_suggested_filename(
            input.suggested_filename,
            input.content_disposition,
            input.url,
        );
        let content_type = input
            .content_type
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let entry = CapturedDownload {
            seq: 0,
            tab_id: input.tab_id.to_string(),
            url: input.url.to_string(),
            suggested_filename,
            content_type,
            status: input.status,
            size_bytes: slice.len(),
            body: slice.to_vec(),
            body_base64: base64::engine::general_purpose::STANDARD.encode(slice),
            truncated,
            captured_at_ms: now_unix_ms(),
        };

        let recorded = {
            let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
            ring.push(entry)
        };
        self.notify.notify_waiters();
        recorded
    }

    /// Convenience helper recording a captured HTTP response download.
    pub fn record_http_response(
        &self,
        tab_id: &str,
        url: &str,
        status: u16,
        headers: &HashMap<String, String>,
        body: &[u8],
        explicit_filename: Option<&str>,
    ) -> CapturedDownload {
        let content_disposition = header_value_ci(headers, "content-disposition");
        let content_type = header_value_ci(headers, "content-type");
        self.record(DownloadInput {
            tab_id,
            url,
            suggested_filename: explicit_filename,
            content_disposition,
            content_type,
            status,
            body,
        })
    }

    /// Query retained downloads, optionally draining returned entries.
    pub fn query(&self, q: &DownloadQuery) -> Result<Vec<CapturedDownload>, CaptureError> {
        let compiled_name = match &q.filename_pattern {
            Some(p) => Some(p.compile()?),
            None => None,
        };
        let max_n = q.limit.unwrap_or(MAX_DOWNLOADS).min(MAX_DOWNLOADS);
        if max_n == 0 {
            return Ok(Vec::new());
        }
        let tab_filter = q.tab_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let matches = |e: &CapturedDownload| -> bool {
            q.since_seq.is_none_or(|since| e.seq > since)
                && tab_filter.is_none_or(|tid| e.tab_id == tid)
                && compiled_name
                    .as_ref()
                    .is_none_or(|pat| pat.is_match(&e.suggested_filename))
        };

        let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        if !q.drain {
            return Ok(ring
                .entries
                .iter()
                .filter(|e| matches(e))
                .take(max_n)
                .cloned()
                .collect());
        }

        let mut out = Vec::new();
        let mut kept = VecDeque::with_capacity(ring.entries.len());
        let mut kept_bytes = 0usize;
        while let Some(entry) = ring.entries.pop_front() {
            if out.len() < max_n && matches(&entry) {
                out.push(entry);
            } else {
                kept_bytes = kept_bytes.saturating_add(entry.body.len());
                kept.push_back(entry);
            }
        }
        ring.entries = kept;
        ring.total_bytes = kept_bytes;
        Ok(out)
    }

    /// Clear all retained downloads (preserving monotonic `seq`) and return the
    /// number of cleared entries.
    pub fn clear(&self) -> usize {
        let mut ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        let cleared = ring.entries.len();
        ring.entries.clear();
        ring.total_bytes = 0;
        cleared
    }

    /// Return the highest assigned download sequence number (`0` if none yet).
    pub fn latest_seq(&self) -> u64 {
        self.ring.lock().unwrap_or_else(|e| e.into_inner()).next_seq
    }

    /// Wait race-freely for a captured download matching `opts` with
    /// `seq > since_seq.unwrap_or(0)`.
    pub async fn wait_for_download(
        &self,
        opts: &WaitForDownloadOptions,
    ) -> Result<CapturedDownload, CaptureError> {
        let timeout_ms = match opts.timeout_ms {
            None => DEFAULT_WAIT_FOR_DOWNLOAD_TIMEOUT_MS,
            Some(0) => {
                return Err(CaptureError::InvalidConfig(
                    "timeout_ms must be greater than 0".to_string(),
                ));
            }
            Some(ms) if ms > MAX_WAIT_FOR_DOWNLOAD_TIMEOUT_MS => {
                return Err(CaptureError::InvalidConfig(format!(
                    "timeout_ms must not exceed {MAX_WAIT_FOR_DOWNLOAD_TIMEOUT_MS}"
                )));
            }
            Some(ms) => ms,
        };
        let compiled_filename = match &opts.filename_pattern {
            Some(p) => Some(p.compile()?),
            None => None,
        };
        let compiled_url = match &opts.url_pattern {
            Some(p) => Some(p.compile()?),
            None => None,
        };
        let since_seq = opts.since_seq.unwrap_or(0);
        let tab_filter = opts
            .tab_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let matches = |e: &CapturedDownload| -> bool {
            e.seq > since_seq
                && tab_filter.is_none_or(|tid| e.tab_id == tid)
                && compiled_filename
                    .as_ref()
                    .is_none_or(|pat| pat.is_match(&e.suggested_filename))
                && compiled_url.as_ref().is_none_or(|pat| pat.is_match(&e.url))
        };

        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            {
                let ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(hit) = ring.entries.iter().find(|e| matches(e)) {
                    return Ok(hit.clone());
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                let ring = self.ring.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(hit) = ring.entries.iter().find(|e| matches(e)) {
                    return Ok(hit.clone());
                }
                return Err(CaptureError::WaitTimeout(format!(
                    "wait_for_download timed out after {timeout_ms}ms"
                )));
            }
        }
    }
}

/// Returns `true` if a top-level document navigation response should be
/// captured as a download (`Content-Disposition: attachment` or binary
/// downloadable MIME type on a 2xx response).
pub fn is_download_response(status: u16, headers: &HashMap<String, String>) -> bool {
    if !(200..=299).contains(&status) {
        return false;
    }
    if let Some(cd) = header_value_ci(headers, "content-disposition") {
        let disp = cd.split(';').next().unwrap_or("").trim();
        if disp.eq_ignore_ascii_case("attachment") {
            return true;
        }
    }
    if let Some(ct) = header_value_ci(headers, "content-type") {
        let media = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if matches!(
            media.as_str(),
            "application/octet-stream"
                | "application/pdf"
                | "application/zip"
                | "application/x-zip-compressed"
                | "application/gzip"
                | "application/x-gzip"
                | "application/x-tar"
                | "application/x-7z-compressed"
                | "application/x-rar-compressed"
        ) || media.starts_with("application/vnd.")
        {
            return true;
        }
    }
    false
}

/// Resolve and sanitize a download filename from `<a download>`,
/// `Content-Disposition` (`filename*=` preferred over `filename=`), or URL
/// basename, falling back to `"download"`.
pub fn resolve_suggested_filename(
    explicit_download_attr: Option<&str>,
    content_disposition: Option<&str>,
    url: &str,
) -> String {
    if let Some(raw) = explicit_download_attr
        && !raw.trim().is_empty()
    {
        return sanitize_download_filename(raw);
    }
    if let Some(cd) = content_disposition
        && let Some(parsed) = parse_content_disposition_filename(cd)
    {
        return sanitize_download_filename(&parsed);
    }
    if let Some(base) = extract_url_basename(url) {
        return sanitize_download_filename(&base);
    }
    "download".to_string()
}

/// Sanitize a candidate filename by stripping path prefixes (`/`, `\`),
/// removing `..` traversal sequences and control characters, capping length,
/// and falling back to `"download"`.
pub fn sanitize_download_filename(raw: &str) -> String {
    let last_seg = raw
        .rsplit(['/', '\\'])
        .find(|seg| !seg.trim().is_empty())
        .unwrap_or("");
    let mut cleaned: String = last_seg
        .chars()
        .filter(|&c| !c.is_control() && c != '/' && c != '\\')
        .collect();
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", "");
    }
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        return "download".to_string();
    }
    if trimmed.len() <= MAX_FILENAME_BYTES {
        return trimmed.to_string();
    }
    let mut end = MAX_FILENAME_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let out = trimmed[..end].trim();
    if out.is_empty() {
        "download".to_string()
    } else {
        out.to_string()
    }
}

/// Parse RFC 5987 `filename*=` (preferred) or RFC 6266 `filename=` from a
/// `Content-Disposition` header value.
pub fn parse_content_disposition_filename(header: &str) -> Option<String> {
    let mut ext_filename: Option<String> = None;
    let mut plain_filename: Option<String> = None;

    for part in split_header_params(header).into_iter().skip(1) {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.eq_ignore_ascii_case("filename*") {
            if let Some(decoded) = decode_rfc5987_value(val) {
                ext_filename = Some(decoded);
            }
        } else if key.eq_ignore_ascii_case("filename") && plain_filename.is_none() {
            plain_filename = Some(unquote_header_value(val));
        }
    }

    ext_filename
        .filter(|s| !s.trim().is_empty())
        .or_else(|| plain_filename.filter(|s| !s.trim().is_empty()))
}

fn split_header_params(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

fn unquote_header_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\'
                && let Some(next) = chars.next()
            {
                out.push(next);
            } else {
                out.push(c);
            }
        }
        out
    } else {
        trimmed.to_string()
    }
}

fn decode_rfc5987_value(raw: &str) -> Option<String> {
    let unquoted = unquote_header_value(raw);
    let (_charset, rest) = unquoted.split_once('\'')?;
    let (_lang, encoded) = rest.split_once('\'')?;
    let bytes = percent_decode_bytes(encoded.as_bytes());
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn extract_url_basename(raw_url: &str) -> Option<String> {
    let parsed = url::Url::parse(raw_url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let seg = parsed.path_segments()?.rfind(|s| !s.is_empty())?;
    let decoded = percent_decode_bytes(seg.as_bytes());
    let name = String::from_utf8_lossy(&decoded).into_owned();
    (!name.trim().is_empty()).then_some(name)
}

/// Decode an RFC 2397 `data:` URL into `(content_type, bytes)` for native
/// `<a href="data:..." download>` capture with a bounded pre-decode size guard.
pub(crate) fn decode_data_url_for_download(raw: &str) -> Option<(String, Vec<u8>)> {
    let rest = raw
        .get(..5)
        .filter(|p| p.eq_ignore_ascii_case("data:"))
        .map(|_| &raw[5..])?;
    let (meta_raw, payload_raw) = rest.split_once(',')?;
    let payload = payload_raw.split('#').next().unwrap_or(payload_raw);

    let mut is_base64 = false;
    let mut mime = meta_raw.trim();
    if let Some((prefix, last)) = mime.rsplit_once(';')
        && last.trim().eq_ignore_ascii_case("base64")
    {
        is_base64 = true;
        mime = prefix.trim();
    }
    let content_type = if mime.is_empty() {
        "text/plain;charset=US-ASCII".to_string()
    } else if mime.starts_with(';') {
        format!("text/plain{mime}")
    } else {
        mime.to_string()
    };

    if is_base64 {
        let max_b64 = MAX_DATA_URL_DECODE_BYTES.div_ceil(3) * 4 + 4;
        let max_raw = max_b64.saturating_mul(3);
        let capped = if payload.len() > max_raw {
            &payload.as_bytes()[..max_raw]
        } else {
            payload.as_bytes()
        };
        let pct_decoded = percent_decode_bytes(capped);
        let cleaned: Vec<u8> = pct_decoded
            .into_iter()
            .filter(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C))
            .collect();
        let truncated_b64 = if cleaned.len() > max_b64 {
            let aligned = (max_b64 / 4) * 4;
            &cleaned[..aligned]
        } else {
            &cleaned[..]
        };
        let no_pad = truncated_b64
            .strip_suffix(b"==")
            .or_else(|| truncated_b64.strip_suffix(b"="))
            .unwrap_or(truncated_b64);
        let decoded = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(no_pad)
            .ok()?;
        Some((content_type, decoded))
    } else {
        let max_raw = MAX_DATA_URL_DECODE_BYTES * 3;
        let capped = if payload.len() > max_raw {
            &payload.as_bytes()[..max_raw]
        } else {
            payload.as_bytes()
        };
        let mut decoded = percent_decode_bytes(capped);
        if decoded.len() > MAX_DATA_URL_DECODE_BYTES {
            decoded.truncate(MAX_DATA_URL_DECODE_BYTES);
        }
        Some((content_type, decoded))
    }
}

fn percent_decode_bytes(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == b'%'
            && i + 2 < input.len()
            && let (Some(h), Some(l)) = (hex_nibble(input[i + 1]), hex_nibble(input[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
            continue;
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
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
    use std::sync::Arc;

    #[test]
    fn filename_extraction_and_sanitization_cover_rfc5987_and_traversal() {
        assert_eq!(
            resolve_suggested_filename(
                None,
                Some(
                    "attachment; filename=\"fallback.txt\"; filename*=UTF-8''caf%C3%A9%20report.csv"
                ),
                "https://example.test/raw"
            ),
            "café report.csv"
        );
        assert_eq!(
            resolve_suggested_filename(Some("custom/../../evil.bin"), None, "https://a.test/x"),
            "evil.bin"
        );
        assert_eq!(sanitize_download_filename("../../.."), "download");
        assert_eq!(
            sanitize_download_filename("C:\\Users\\a\\doc.pdf"),
            "doc.pdf"
        );
        assert_eq!(
            resolve_suggested_filename(None, None, "https://example.test/files/archive%201.zip"),
            "archive 1.zip"
        );
        assert_eq!(
            resolve_suggested_filename(None, None, "blob:https://a/123"),
            "download"
        );
    }

    #[test]
    fn download_ring_evicts_fifo_and_supports_drain_and_clear() {
        let ic = DownloadInterceptor::new();
        for i in 0..(MAX_DOWNLOADS + 5) {
            let rec = ic.record(DownloadInput {
                tab_id: "tab-1",
                url: &format!("https://dl.test/file-{i}.bin"),
                suggested_filename: Some(&format!("file-{i}.bin")),
                content_disposition: None,
                content_type: Some("application/octet-stream"),
                status: 200,
                body: &[i as u8; 16],
            });
            assert_eq!(rec.seq, (i + 1) as u64);
        }
        let all = ic.query(&DownloadQuery::default()).unwrap();
        assert_eq!(all.len(), MAX_DOWNLOADS);
        assert_eq!(all[0].seq, 6);

        let drained = ic
            .query(&DownloadQuery {
                filename_pattern: Some(UrlPattern::Glob("file-3*.bin".into())),
                drain: true,
                ..Default::default()
            })
            .unwrap();
        assert!(!drained.is_empty());
        assert_eq!(
            ic.query(&DownloadQuery::default()).unwrap().len(),
            MAX_DOWNLOADS - drained.len()
        );
        assert!(ic.clear() > 0);
        assert!(ic.query(&DownloadQuery::default()).unwrap().is_empty());
    }

    #[tokio::test]
    async fn wait_for_download_wakes_race_free_and_times_out() {
        let ic = Arc::new(DownloadInterceptor::new());
        let ic2 = Arc::clone(&ic);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            ic2.record(DownloadInput {
                tab_id: "tab-2",
                url: "https://dl.test/report.pdf",
                suggested_filename: Some("report.pdf"),
                content_disposition: None,
                content_type: Some("application/pdf"),
                status: 200,
                body: b"%PDF-1.7",
            });
        });

        let dl = ic
            .wait_for_download(&WaitForDownloadOptions {
                tab_id: Some(" tab-2 ".into()),
                filename_pattern: Some(UrlPattern::Substring("report".into())),
                timeout_ms: Some(2_000),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(dl.seq, 1);
        assert_eq!(dl.suggested_filename, "report.pdf");
        assert_eq!(dl.body, b"%PDF-1.7");
        assert_eq!(
            ic.query(&DownloadQuery {
                tab_id: Some("   ".into()),
                ..Default::default()
            })
            .unwrap()
            .len(),
            1
        );

        let err = ic
            .wait_for_download(&WaitForDownloadOptions {
                since_seq: Some(dl.seq),
                timeout_ms: Some(40),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(matches!(err, CaptureError::WaitTimeout(_)));
    }
}
