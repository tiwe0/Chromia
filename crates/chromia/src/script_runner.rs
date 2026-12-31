use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};

/// Information about a <script> element found in the DOM.
pub struct ScriptInfo {
    pub code: String,
    pub src: Option<String>,
    /// Value of the `nonce` attribute, if any. Required by CSP3
    /// `'nonce-...'` source matching — when the active policy uses
    /// `'strict-dynamic'`, only nonce-tagged parser-inserted scripts
    /// are authorized to load. Captured here at HTML-walk time so the
    /// fetch path (`page.rs::navigate_with_init`) can pass it to
    /// `crate::net::csp::CheckCtx`.
    pub nonce: Option<String>,
    /// `<script type="module">` — must be executed via the ES-module path
    /// (`load_side_es_module` + `mod_evaluate`) NOT classic `execute_script`,
    /// which throws `SyntaxError: Cannot use import statement outside a module`
    /// and silently drops modern Vite/React/Vue bundles. (P2 / thin-render fix.)
    pub is_module: bool,
    /// `<script nomodule>` — per HTML §4.12.1.1, user agents that support
    /// ES modules MUST NOT execute classic scripts carrying the boolean
    /// `nomodule` attribute (legacy fallback bundles).
    pub is_nomodule: bool,
    /// Raw `NodeId` of the `<script>` element in the arena DOM. Used to set
    /// `document.currentScript` to this element's wrapper for the duration of
    /// the script's execution (the standard web-API contract). Scripts that
    /// locate their own `<script>` element via `document.currentScript` (e.g.
    /// to read a `data-*` attribute or resolve a relative path) depend on it;
    /// without it set, `currentScript` is `null` and such scripts stall.
    pub node_id: u32,
}

/// Find all `<script>` elements in the DOM and extract their content.
/// Returns both inline scripts (code) and external scripts (src URL).
/// Pure traversal with zero thread-local or global side effects.
pub fn find_scripts(dom: &Dom) -> Vec<ScriptInfo> {
    let mut scripts = Vec::new();
    collect_scripts(dom, NodeId::DOCUMENT, &mut scripts);
    for (i, s) in scripts.iter().enumerate() {
        if let Some(src) = &s.src {
            tracing::debug!(index = i, src = %src, "Found external script");
        } else {
            tracing::debug!(index = i, code_len = s.code.len(), "Found inline script");
        }
    }
    scripts
}

/// Purely extract all inline `<script type="importmap">` JSON payloads in
/// document order (skipping external `src` import maps per WHATWG HTML).
pub(crate) fn find_import_maps(dom: &Dom) -> Vec<String> {
    let mut import_maps = Vec::new();
    collect_import_maps(dom, NodeId::DOCUMENT, &mut import_maps);
    import_maps
}

fn collect_import_maps(dom: &Dom, node_id: NodeId, import_maps: &mut Vec<String>) {
    for child_id in dom.children(node_id) {
        if let Some(node) = dom.get(child_id) {
            if let NodeData::Element(elem) = &node.data
                && elem.name.local.eq_ignore_ascii_case("script")
            {
                let is_importmap = elem
                    .attrs
                    .iter()
                    .find(|a| a.name.local == "type")
                    .is_some_and(|a| a.value.eq_ignore_ascii_case("importmap"));
                let has_src = elem.attrs.iter().any(|a| a.name.local == "src");
                if is_importmap && !has_src {
                    let raw_json = dom.text_content(child_id);
                    if !raw_json.trim().is_empty() {
                        import_maps.push(raw_json);
                    }
                }
            }
            collect_import_maps(dom, child_id, import_maps);
        }
    }
}

fn collect_scripts(dom: &Dom, node_id: NodeId, scripts: &mut Vec<ScriptInfo>) {
    let children = dom.children(node_id);
    for child_id in children {
        if let Some(node) = dom.get(child_id) {
            if let NodeData::Element(elem) = &node.data
                && elem.name.local.eq_ignore_ascii_case("script")
            {
                // Skip non-JS script types (JSON-LD, templates, etc.)
                let script_type = elem
                    .attrs
                    .iter()
                    .find(|a| a.name.local == "type")
                    .map(|a| a.value.as_str());
                match script_type {
                    Some("application/ld+json")
                    | Some("application/json")
                    | Some("text/template")
                    | Some("text/html")
                    | Some("text/x-template") => {
                        collect_scripts(dom, child_id, scripts);
                        continue;
                    }
                    _ => {}
                }

                let src = elem
                    .attrs
                    .iter()
                    .find(|a| a.name.local == "src")
                    .map(|a| decode_html_entities(a.value.as_str()));

                let nonce = elem
                    .attrs
                    .iter()
                    .find(|a| a.name.local == "nonce")
                    .map(|a| a.value.to_string())
                    .filter(|n| !n.is_empty());

                // `type="module"` routes to the ES-module path (ASCII case-
                // insensitive per HTML spec). `type="importmap"` is extracted
                // purely via `find_import_maps(&dom)` during runtime setup;
                // both `importmap` and `speculationrules` are non-executable.
                let is_module = script_type.is_some_and(|t| t.eq_ignore_ascii_case("module"));
                if script_type.is_some_and(|t| {
                    t.eq_ignore_ascii_case("importmap")
                        || t.eq_ignore_ascii_case("speculationrules")
                }) {
                    collect_scripts(dom, child_id, scripts);
                    continue;
                }
                // Per WHATWG HTML §4.12.1.1, `nomodule` applies ONLY to
                // classic scripts and must be ignored on `type="module"`.
                let is_nomodule = !is_module
                    && elem
                        .attrs
                        .iter()
                        .any(|a| a.name.local.eq_ignore_ascii_case("nomodule"));

                if src.is_some() {
                    // External script — store the URL for fetching
                    scripts.push(ScriptInfo {
                        code: String::new(),
                        src,
                        nonce,
                        is_module,
                        is_nomodule,
                        node_id: child_id.to_raw(),
                    });
                } else {
                    // Inline script
                    let code = dom.text_content(child_id);
                    if !code.trim().is_empty() {
                        scripts.push(ScriptInfo {
                            code,
                            src: None,
                            nonce,
                            is_module,
                            is_nomodule,
                            node_id: child_id.to_raw(),
                        });
                    }
                }
            }
            collect_scripts(dom, child_id, scripts);
        }
    }
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

/// Maximum decoded size (16 MiB) accepted for an inline `<script src="data:...">`
/// payload to guard against memory exhaustion from malformed data URIs.
const MAX_DATA_SCRIPT_BYTES: usize = 16 * 1024 * 1024;

/// Special non-HTTP(S) schemes that must never be fetched over HTTP/HTTPS or
/// accepted as a mis-joined path segment (e.g. `https://host/r/rust/data:...`
/// or `https://host/about:blank`).
const SPECIAL_PATH_SCHEMES: &[&str] = &[
    "about:",
    "data:",
    "javascript:",
    "blob:",
    "mailto:",
    "tel:",
    "view-source:",
];

/// Result of inspecting a `<script src="...">` attribute for an inline `data:` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataScriptResolution {
    /// Not a `data:` URI — proceed with normal HTTP(S) URL resolution and fetch.
    NotDataUri,
    /// Valid JavaScript `data:` URI decoded inline (no HTTP request should be made).
    Decoded(String),
    /// `data:` URI blocked by the active Content Security Policy.
    BlockedByCsp(String),
    /// `data:` URI was malformed, oversized, or carried a non-JavaScript MIME type
    /// — skip without issuing an HTTP request.
    Rejected,
}

/// Returns `true` if `src` (ignoring leading/trailing ASCII whitespace) starts
/// with the `data:` URI scheme (case-insensitive).
pub fn is_data_uri(src: &str) -> bool {
    let trimmed = src.trim();
    trimmed
        .as_bytes()
        .get(..5)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"data:"))
}

/// Returns `true` if `mime` is either empty (RFC 2397 default) or a WHATWG
/// JavaScript MIME type essence (ASCII case-insensitive).
fn is_js_data_mime(mime: &str) -> bool {
    if mime.is_empty() {
        return true;
    }
    matches!(
        mime.to_ascii_lowercase().as_str(),
        "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript"
    )
}

/// Decoded inline `data:` URI payload (for `fetch("data:...")` and
/// `<script src="data:...">`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedDataUri {
    /// MIME media type (defaults to `"text/plain;charset=US-ASCII"` per RFC 2397
    /// when omitted before `,`).
    pub content_type: String,
    /// Decoded UTF-8 body text.
    pub body: String,
}

/// Core bounded `data:` URI decoder per RFC 2397 and WHATWG Fetch §6.1.
///
/// Enforces `max_bytes` before allocating the decoded payload so oversized or
/// pathological `data:` URIs cannot trigger unbounded allocations.
fn decode_data_uri_bounded(
    src: &str,
    max_bytes: usize,
    require_js_mime: bool,
) -> Option<DecodedDataUri> {
    let trimmed = src.trim();
    if !trimmed
        .as_bytes()
        .get(..5)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"data:"))
    {
        return None;
    }
    let rest = &trimmed[5..];
    let (meta, raw_payload) = rest.split_once(',')?;

    let mut meta_parts = meta.split(';').map(str::trim);
    let mime = meta_parts.next().unwrap_or("");
    if require_js_mime && !is_js_data_mime(mime) {
        return None;
    }
    let mut is_base64 = false;
    let mut params = Vec::new();
    for tok in meta_parts {
        if tok.eq_ignore_ascii_case("base64") {
            is_base64 = true;
        } else if !tok.is_empty() {
            params.push(tok);
        }
    }

    let content_type = if mime.is_empty() {
        if params.is_empty() {
            "text/plain;charset=US-ASCII".to_string()
        } else {
            format!("text/plain;{}", params.join(";"))
        }
    } else if params.is_empty() {
        mime.to_ascii_lowercase()
    } else {
        format!("{};{}", mime.to_ascii_lowercase(), params.join(";"))
    };

    // Strip URL fragment per WHATWG Fetch §6.1 data: URL processing.
    let payload_body = raw_payload
        .split_once('#')
        .map_or(raw_payload, |(body, _)| body);

    let bytes = if is_base64 {
        use base64::Engine as _;
        use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

        // Maximum non-whitespace base64 chars that can decode to <= max_bytes.
        let max_b64_chars = (max_bytes / 3).saturating_mul(4).saturating_add(4);
        // Reject pathological raw payloads (e.g. huge whitespace or percent-encoding
        // padding) before iterating or allocating.
        let max_raw_b64 = max_b64_chars.saturating_mul(3).saturating_add(1024);
        if payload_body.len() > max_raw_b64 {
            return None;
        }
        let mut compact = Vec::with_capacity(payload_body.len().min(max_b64_chars));
        for b in percent_encoding::percent_decode_str(payload_body) {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C) {
                continue;
            }
            if compact.len() >= max_b64_chars {
                return None;
            }
            compact.push(b);
        }
        let engine = GeneralPurpose::new(
            &base64::alphabet::STANDARD,
            GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
        );
        let decoded = engine.decode(&compact).ok()?;
        if decoded.len() > max_bytes {
            return None;
        }
        decoded
    } else {
        // Every `%XX` sequence is 3 raw bytes -> 1 decoded byte, so raw input
        // longer than `max_bytes * 3` is guaranteed to exceed `max_bytes`.
        if payload_body.len() > max_bytes.saturating_mul(3) {
            return None;
        }
        let mut decoded = Vec::with_capacity(payload_body.len().min(max_bytes));
        for b in percent_encoding::percent_decode_str(payload_body) {
            if decoded.len() >= max_bytes {
                return None;
            }
            decoded.push(b);
        }
        decoded
    };

    let body = String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    Some(DecodedDataUri { content_type, body })
}

/// Decode any inline `data:` URI (any MIME type) per RFC 2397 / WHATWG Fetch
/// §6.1 with the 16 MiB pre-allocation safety cap. Used by `fetch("data:...")`.
pub fn decode_data_uri(src: &str) -> Option<DecodedDataUri> {
    decode_data_uri_bounded(src, MAX_DATA_SCRIPT_BYTES, false)
}

/// Decode an inline JavaScript `data:` URI (`<script src="data:...">`) per
/// RFC 2397 and WHATWG Fetch §6.1 without issuing any network request.
///
/// Supports:
/// - case-insensitive `data:` prefix with optional surrounding whitespace;
/// - JS MIME types (`text/javascript`, `application/javascript`, etc.) or empty
///   MIME (`data:,code`, `data:;base64,...`, `data:;charset=utf-8,...`), with
///   optional parameters such as `;charset=utf-8`;
/// - `;base64` payloads (percent-decoded, whitespace-stripped, padded or unpadded);
/// - percent-encoded UTF-8 payloads (stripping any `#fragment` suffix).
///
/// Returns `None` if `src` is not a `data:` URI, is malformed (missing `,` or
/// invalid base64), exceeds the safety size cap, or carries a non-JS MIME type.
pub fn decode_data_script_uri(src: &str) -> Option<String> {
    decode_data_uri_bounded(src, MAX_DATA_SCRIPT_BYTES, true).map(|d| d.body)
}

/// Resolve an inline `data:` `<script src="...">` into JavaScript source code,
/// enforcing active Content Security Policy (`script-src-elem`) when present
/// with caller-specified `parser_inserted` context.
pub fn resolve_data_script_with_csp(
    src: &str,
    nonce: Option<&str>,
    parser_inserted: bool,
) -> DataScriptResolution {
    if !is_data_uri(src) {
        return DataScriptResolution::NotDataUri;
    }
    let trimmed = src.trim();
    // Parse for CSP check; fallback to `data:,` so CSP always sees scheme `data`
    // even if the raw URI contains unusual unescaped characters.
    let csp_url = url::Url::parse(trimmed)
        .or_else(|_| url::Url::parse("data:,"))
        .expect("static data:, URL is valid");
    if let Err(violated) = crate::js_runtime::extensions::fetch_ext::check_csp(
        crate::net::csp::Directive::ScriptSrcElem,
        &csp_url,
        nonce,
        parser_inserted,
    ) {
        return DataScriptResolution::BlockedByCsp(violated.to_string());
    }
    match decode_data_script_uri(trimmed) {
        Some(code) => DataScriptResolution::Decoded(code),
        None => DataScriptResolution::Rejected,
    }
}

/// Resolve a parser-inserted `<script src="data:...">` into JavaScript source
/// code, enforcing active Content Security Policy (`script-src-elem`).
pub fn resolve_data_script(src: &str, nonce: Option<&str>) -> DataScriptResolution {
    resolve_data_script_with_csp(src, nonce, true)
}

/// Handle a `<script src="...">` if it is a `data:` URI by inserting its
/// decoded source directly into `prefetched`.
///
/// Returns `true` when `src` was a `data:` URI (decoded, CSP-blocked, or
/// rejected) so the caller must NOT issue an HTTP request; returns `false`
/// when `src` is not a `data:` URI and normal HTTP resolution should proceed.
pub(crate) fn handle_data_script_prefetch(
    index: usize,
    src: &str,
    nonce: Option<&str>,
    prefetched: &mut std::collections::HashMap<usize, String>,
    log_csp: bool,
) -> bool {
    match resolve_data_script(src, nonce) {
        DataScriptResolution::Decoded(code) => {
            prefetched.insert(index, code);
            true
        }
        DataScriptResolution::BlockedByCsp(violated) => {
            if log_csp {
                tracing::debug!(src = %src, directive = %violated, "[csp] refused data script");
            }
            true
        }
        DataScriptResolution::Rejected => {
            tracing::debug!(
                script_index = index,
                "Rejected non-JS or malformed data: script URI"
            );
            true
        }
        DataScriptResolution::NotDataUri => false,
    }
}

/// Resolve and load a single `<script src="...">` for `Page::from_html_with_url`:
/// decodes `data:` URIs inline (with CSP enforcement) and fetches HTTP(S) scripts
/// via `client` (with CSP enforcement).
pub(crate) async fn load_script_src_for_html(
    page_url: &str,
    script: &ScriptInfo,
    src: &str,
    client: &crate::net::HttpClient,
) -> Option<String> {
    match resolve_data_script(src, script.nonce.as_deref()) {
        DataScriptResolution::Decoded(code) => return Some(code),
        DataScriptResolution::BlockedByCsp(violated) => {
            tracing::debug!(src = %src, directive = %violated, "[csp] refused data script");
            return None;
        }
        DataScriptResolution::Rejected => return None,
        DataScriptResolution::NotDataUri => {}
    }
    let full_url = resolve_http_url(page_url, src)?;
    if let Ok(parsed_url) = url::Url::parse(&full_url)
        && let Err(violated) = crate::js_runtime::extensions::fetch_ext::check_csp(
            crate::net::csp::Directive::ScriptSrcElem,
            &parsed_url,
            script.nonce.as_deref(),
            true,
        )
    {
        tracing::debug!(url = %full_url, directive = %violated, "[csp] refused script");
        return None;
    }
    match client
        .get_follow_as(&full_url, 10, crate::net::ResourceType::Script)
        .await
    {
        Ok(resp) => Some(resp.text()),
        Err(e) => {
            tracing::warn!(script_src = %src, error = %e, "Failed to fetch script");
            None
        }
    }
}

/// Extract an RFC 3986 scheme prefix (e.g. `"data"`, `"http"`, `"view-source"`)
/// if `input` begins with `<scheme>:`.
fn leading_scheme(input: &str) -> Option<&str> {
    let colon = input.find(':')?;
    let scheme = &input[..colon];
    let mut chars = scheme.bytes();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if chars.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        Some(scheme)
    } else {
        None
    }
}

/// Returns `true` if `segment` starts (case-insensitively) with any special
/// non-HTTP(S) scheme literal (`data:`, `about:`, `javascript:`, etc.).
fn starts_with_special_scheme(segment: &str) -> bool {
    let seg_bytes = segment.as_bytes();
    SPECIAL_PATH_SCHEMES.iter().any(|sch| {
        seg_bytes
            .get(..sch.len())
            .is_some_and(|b| b.eq_ignore_ascii_case(sch.as_bytes()))
    })
}

/// Resolve a potentially-relative URL against `base`, returning `Some(url)`
/// only for network-fetchable `http://` and `https://` URLs.
///
/// Rejects (returns `None`):
/// - any non-HTTP(S) scheme (`data:`, `javascript:`, `blob:`, `about:`,
///   `mailto:`, `tel:`, `view-source:`, `ftp:`, `file:`, etc., case-insensitive
///   and ignoring surrounding ASCII whitespace);
/// - any path segment beginning with a special-scheme literal (defence against
///   mis-joined URLs such as `https://host/about:blank` or
///   `https://www.reddit.com/r/rust/data:text/javascript,...`).
pub fn resolve_http_url(base: &str, relative: &str) -> Option<String> {
    let rel = relative.trim();
    if let Some(scheme) = leading_scheme(rel)
        && !scheme.eq_ignore_ascii_case("http")
        && !scheme.eq_ignore_ascii_case("https")
    {
        return None;
    }
    if rel.split('/').any(starts_with_special_scheme) {
        return None;
    }

    // If `rel` is already an absolute http(s) URL, parse directly so callers
    // with an empty or opaque referer/base (e.g. `op_fetch`, `op_net_fetch_sync`)
    // still resolve cleanly.
    let joined = if leading_scheme(rel).is_some() {
        url::Url::parse(rel).ok()?
    } else {
        let base_url = url::Url::parse(base).ok()?;
        base_url.join(rel).ok()?
    };

    if joined.path().split('/').any(starts_with_special_scheme) {
        return None;
    }

    match joined.scheme() {
        "http" | "https" => Some(joined.to_string()),
        _ => None,
    }
}

/// Resolve a `<script type="module" src="...">` specifier without joining
/// `data:` URIs onto the document base URL.
pub fn resolve_module_specifier(doc_url: &str, src: &str, index: usize) -> String {
    let trimmed = src.trim();
    if is_data_uri(trimmed) {
        return url::Url::parse(trimmed)
            .map(|u| u.to_string())
            .unwrap_or_else(|_| format!("{doc_url}#oxide-data-mod-{index}"));
    }
    url::Url::parse(doc_url)
        .ok()
        .and_then(|base| base.join(trimmed).ok())
        .map(|u| u.to_string())
        .unwrap_or_else(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_data_script_percent_encoded_and_utf8() {
        let code = decode_data_script_uri(
            "data:text/javascript,window.__val%20%3D%20%22hello%20%E2%9C%93%22%3B",
        )
        .expect("should decode percent-encoded JS");
        assert_eq!(code, "window.__val = \"hello ✓\";");

        let with_charset =
            decode_data_script_uri("  DATA:application/javascript;charset=utf-8,window.x=1+2;  ")
                .expect("should decode uppercase scheme with charset");
        assert_eq!(with_charset, "window.x=1+2;");

        let empty_mime =
            decode_data_script_uri("data:,window.bare=42;").expect("empty MIME allowed");
        assert_eq!(empty_mime, "window.bare=42;");

        let with_fragment = decode_data_script_uri("data:text/javascript,window.a=1;#ignored-frag")
            .expect("fragment stripped");
        assert_eq!(with_fragment, "window.a=1;");
    }

    #[test]
    fn decode_data_script_base64_variants() {
        // "window.__b64 = 'ok';" -> d2luZG93Ll9fYjY0ID0gJ29rJzs=
        let padded =
            decode_data_script_uri("data:text/javascript;base64,d2luZG93Ll9fYjY0ID0gJ29rJzs=")
                .expect("padded base64");
        assert_eq!(padded, "window.__b64 = 'ok';");

        // Unpadded + charset + whitespace + percent-encoded padding
        let unpadded = decode_data_script_uri(
            "data:text/javascript;charset=utf-8;BASE64, d2luZG93Ll9fYjY0ID0gJ29rJzs ",
        )
        .expect("unpadded base64 with charset");
        assert_eq!(unpadded, "window.__b64 = 'ok';");

        let pct_padded = decode_data_script_uri("data:;base64,d2luZG93Ll9fYjY0ID0gJ29rJzs%3D")
            .expect("empty MIME + percent-encoded base64 padding");
        assert_eq!(pct_padded, "window.__b64 = 'ok';");
    }

    #[test]
    fn decode_data_script_rejects_non_js_and_malformed() {
        assert_eq!(decode_data_script_uri("https://example.com/a.js"), None);
        assert_eq!(decode_data_script_uri("data:text/javascript"), None);
        assert_eq!(decode_data_script_uri("data:image/png;base64,AAAA"), None);
        assert_eq!(
            decode_data_script_uri("data:text/html,<script>1</script>"),
            None
        );
        assert_eq!(decode_data_script_uri("data:text/plain,hello"), None);
        assert_eq!(
            decode_data_script_uri("data:text/javascript;base64,!!!not-b64!!!"),
            None
        );
    }

    #[test]
    fn resolve_http_url_rejects_non_http_and_embedded_schemes() {
        let base = "https://www.reddit.com/r/rust/";
        assert_eq!(
            resolve_http_url(base, "data:text/javascript,alert(1)"),
            None
        );
        assert_eq!(
            resolve_http_url(base, "  DATA:text/javascript;base64,Cg== "),
            None
        );
        assert_eq!(resolve_http_url(base, "javascript:void(0)"), None);
        assert_eq!(resolve_http_url(base, "JAVASCRIPT:alert(1)"), None);
        assert_eq!(
            resolve_http_url(base, "blob:https://www.reddit.com/123"),
            None
        );
        assert_eq!(resolve_http_url(base, "about:blank"), None);
        assert_eq!(resolve_http_url(base, "mailto:test@example.com"), None);
        assert_eq!(resolve_http_url(base, "tel:+15551234567"), None);
        assert_eq!(
            resolve_http_url(base, "view-source:https://example.com"),
            None
        );
        assert_eq!(resolve_http_url(base, "ftp://example.com/a.js"), None);
        assert_eq!(
            resolve_http_url(base, "https://www.reddit.com/r/rust/data:text/javascript,1"),
            None
        );
        assert_eq!(
            resolve_http_url(base, "/r/rust/DATA:text/javascript,1"),
            None
        );
        // Legitimate URLs (including Wikipedia-style `File:` segments and ports) pass.
        assert_eq!(
            resolve_http_url(base, "/r/rust/comments/abc"),
            Some("https://www.reddit.com/r/rust/comments/abc".to_string())
        );
        assert_eq!(
            resolve_http_url("https://en.wikipedia.org/wiki/Rust", "/wiki/File:Rust.svg"),
            Some("https://en.wikipedia.org/wiki/File:Rust.svg".to_string())
        );
        assert_eq!(
            resolve_http_url(base, "//cdn.example.com:8443/app.js"),
            Some("https://cdn.example.com:8443/app.js".to_string())
        );
        // Absolute HTTP(S) URLs succeed even with empty base/referer, while
        // mis-joined special schemes are still rejected.
        assert_eq!(
            resolve_http_url("", "https://example.com/app.js"),
            Some("https://example.com/app.js".to_string())
        );
        assert_eq!(
            resolve_http_url("", "https://www.reddit.com/r/rust/data:text/javascript,1"),
            None
        );
    }

    #[test]
    fn decode_data_uri_enforces_size_cap_and_general_mimes() {
        let json = decode_data_uri("data:application/json;charset=utf-8,%7B%22ok%22%3Atrue%7D")
            .expect("json data URI");
        assert_eq!(json.content_type, "application/json;charset=utf-8");
        assert_eq!(json.body, r#"{"ok":true}"#);

        let default_mime = decode_data_uri("data:,hello").expect("default RFC 2397 MIME");
        assert_eq!(default_mime.content_type, "text/plain;charset=US-ASCII");
        assert_eq!(default_mime.body, "hello");

        // Exact boundary passes; +1 byte exceeds pre-allocation cap on both paths.
        assert_eq!(
            decode_data_uri_bounded("data:text/javascript,12345", 5, true)
                .unwrap()
                .body,
            "12345"
        );
        assert_eq!(
            decode_data_uri_bounded("data:text/javascript,123456", 5, true),
            None
        );
        // "hello" = aGVsbG8= (5 bytes); "hello!" = aGVsbG8h (6 bytes)
        assert_eq!(
            decode_data_uri_bounded("data:text/javascript;base64,aGVsbG8=", 5, true)
                .unwrap()
                .body,
            "hello"
        );
        assert_eq!(
            decode_data_uri_bounded("data:text/javascript;base64,aGVsbG8h", 5, true),
            None
        );
    }

    #[test]
    fn find_scripts_detects_nomodule_and_module_case_insensitively() {
        let html = r#"<html><head>
            <script nomodule src="/legacy.js"></script>
            <script NOMODULE>window.old = 1;</script>
            <script type="MODULE" src="/modern.js"></script>
            <script type="module" nomodule src="/modern-both.js"></script>
            <script>window.classic = 1;</script>
        </head><body></body></html>"#;
        let dom = crate::html_parser::parse_html(html);
        let found = find_scripts(&dom);
        assert_eq!(found.len(), 5);
        assert!(found[0].is_nomodule && !found[0].is_module);
        assert!(found[1].is_nomodule && !found[1].is_module);
        assert!(!found[2].is_nomodule && found[2].is_module);
        assert!(!found[3].is_nomodule && found[3].is_module);
        assert!(!found[4].is_nomodule && !found[4].is_module);
    }

    #[test]
    fn non_ascii_urls_never_panic_on_utf8_boundaries() {
        assert!(!is_data_uri("a中文"));
        assert!(!is_data_uri("图片.png"));
        assert_eq!(decode_data_script_uri("a中文"), None);
        assert_eq!(
            resolve_http_url("https://example.com/", "a中文"),
            Some("https://example.com/a%E4%B8%AD%E6%96%87".to_string())
        );
        assert_eq!(
            resolve_http_url("https://example.com/", "图片.png"),
            Some("https://example.com/%E5%9B%BE%E7%89%87.png".to_string())
        );
    }
}
