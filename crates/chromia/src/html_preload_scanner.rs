//! Zero-dependency streaming HTML `<head>` preload scanner.
//!
//! Incrementally tokenizes arbitrary byte chunks (including 1-byte splits
//! across UTF-8 multibyte characters, tag names, quotes, comments, and rawtext
//! end-tags) to discover `<link rel="preconnect|stylesheet|preload|modulepreload">`,
//! `<script src>`, `<base href>`, and `<meta http-equiv="Content-Security-Policy">`
//! as soon as `<head>` bytes arrive — without waiting for full `html5ever` parse.
//!
//! Pair with [`StreamingPreloadController`] for Wave-2 chunk-streaming
//! speculative prefetch dispatch with a strict `<head>`-complete CSP barrier.

pub use super::StreamingPreloadController;

const MAX_TAG_NAME_BYTES: usize = 32;
const MAX_ATTR_NAME_BYTES: usize = 64;
const MAX_ATTR_VAL_BYTES: usize = 16 * 1024;
const MAX_SCANNED_RESOURCES: usize = 128;

const HEAD_ALLOWED_TAGS: &[&[u8]] = &[
    b"html",
    b"head",
    b"base",
    b"basefont",
    b"bgsound",
    b"link",
    b"meta",
    b"title",
    b"noscript",
    b"noframes",
    b"style",
    b"script",
    b"template",
];

/// The elements whose attributes are read.
const TAGS_WITH_ATTRS: &[&[u8]] = &[b"base", b"link", b"meta", b"script"];

// Scripting is enabled in Chromia (`html5ever` default): HTML5 §13.2.6.4.4
// parses `<noscript>` as RAWTEXT in both `<head>` and `<body>`.
const RAW_TEXT_TAGS: &[&[u8]] = &[
    b"script",
    b"style",
    b"textarea",
    b"title",
    b"xmp",
    b"iframe",
    b"noembed",
    b"noframes",
    b"noscript",
];

const JS_MIME_TYPES: &[&str] = &[
    "text/javascript",
    "application/javascript",
    "application/x-javascript",
    "text/ecmascript",
    "application/ecmascript",
    "text/javascript1.0",
    "text/javascript1.1",
    "text/javascript1.2",
    "text/javascript1.3",
    "text/javascript1.4",
    "text/javascript1.5",
    "text/jscript",
    "text/livescript",
    "text/x-ecmascript",
    "text/x-javascript",
];

/// Kind of speculative subresource discovered by [`HtmlPreloadScanner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScannedResourceKind {
    Preconnect,
    Stylesheet,
    ModulePreload,
    PreloadScript,
    PreloadStyle,
    ClassicScript,
    ModuleScript,
}

/// A resource hint or external subresource discovered from the HTML stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedResource {
    pub kind: ScannedResourceKind,
    /// Entity-decoded raw `href` / `src` attribute value.
    pub raw_url: String,
    /// HTTP(S) URL resolved against the active base URL (honoring `<base href>`).
    pub resolved_url: Option<String>,
    /// Optional trimmed non-empty `nonce` attribute value for CSP matching.
    pub nonce: Option<String>,
    /// `true` if discovered before `</head>` / `<body>` (or implicit body start).
    pub in_head: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanState {
    Data,
    TagOpen,
    EndTagOpen,
    EndTagName,
    EndTagDrain,
    MarkupDeclOpen,
    MarkupDeclDash,
    CommentStart,
    CommentStartDash,
    Comment,
    CommentEndDash,
    CommentEnd,
    CommentEndBang,
    BogusComment,
    TagName,
    BeforeAttrName,
    AttrName,
    AfterAttrName,
    BeforeAttrValue,
    AttrValQuoted(u8),
    AttrValUnquoted,
    SelfClosingStartTag,
    RawText,
    RawTextLessThan,
    RawTextEndTagOpen,
    RawTextEndTagName,
    PlainText,
}

/// Streaming, chunk-boundary-safe HTML `<head>` preload scanner.
pub struct HtmlPreloadScanner {
    doc_url: String,
    base_url: String,
    base_href_seen: bool,
    state: ScanState,
    tag_buf: Vec<u8>,
    attr_name: Vec<u8>,
    attr_val: Vec<u8>,
    attrs: Vec<(String, String)>,
    raw_end_tag: &'static [u8],
    raw_match_buf: Vec<u8>,
    template_depth: usize,
    in_head: bool,
    head_ended: bool,
    finished: bool,
    meta_csps: Vec<String>,
    resources: Vec<ScannedResource>,
    drained_idx: usize,
}

impl HtmlPreloadScanner {
    /// Create a new scanner initialized with the document URL `doc_url`.
    pub fn new(doc_url: &str) -> Self {
        Self {
            doc_url: doc_url.to_string(),
            base_url: doc_url.to_string(),
            base_href_seen: false,
            state: ScanState::Data,
            tag_buf: Vec::with_capacity(16),
            attr_name: Vec::with_capacity(24),
            attr_val: Vec::with_capacity(128),
            attrs: Vec::with_capacity(8),
            raw_end_tag: b"",
            raw_match_buf: Vec::with_capacity(16),
            template_depth: 0,
            in_head: true,
            head_ended: false,
            finished: false,
            meta_csps: Vec::new(),
            resources: Vec::new(),
            drained_idx: 0,
        }
    }

    /// Feed an arbitrary slice of raw HTML bytes into the streaming scanner.
    pub fn push_bytes(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while let Some((&first, after_first)) = rest.split_first() {
            let Some(end) = self.end_of_state() else {
                self.feed_byte(first);
                rest = after_first;
                continue;
            };
            let length = memchr::memchr(end, rest).unwrap_or(rest.len());
            let (passed, others) = rest.split_at(length);
            if let ScanState::AttrValQuoted(_) = self.state {
                self.extend_attr_value(passed);
            }
            rest = match others.split_first() {
                Some((&end, after_end)) => {
                    self.feed_byte(end);
                    after_end
                }
                None => others,
            };
        }
    }

    /// The one byte that ends the present state, if there is only one. Text, code, comments and
    /// values make up most of a page, and can be passed over up to there.
    fn end_of_state(&self) -> Option<u8> {
        match self.state {
            ScanState::Data | ScanState::RawText => Some(b'<'),
            ScanState::EndTagDrain | ScanState::BogusComment => Some(b'>'),
            ScanState::Comment => Some(b'-'),
            ScanState::AttrValQuoted(quote) => Some(quote),
            _ => None,
        }
    }

    /// Convenience wrapper around [`Self::push_bytes`] for UTF-8 `&str` slices.
    pub fn push_str(&mut self, s: &str) {
        self.push_bytes(s.as_bytes());
    }

    /// Signal EOF on the HTML byte stream.
    pub fn finish(&mut self) {
        self.finished = true;
    }

    /// `true` once `</head>`, `<body>`, or an implicit body-opening element arrived.
    pub fn head_ended(&self) -> bool {
        self.head_ended
    }

    /// Active URL base (updated on the first valid `<base href="...">`).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// All `<meta http-equiv="Content-Security-Policy">` policies discovered in `<head>`.
    pub fn meta_csp_policies(&self) -> &[String] {
        &self.meta_csps
    }

    /// All resources discovered so far in document order.
    pub fn resources(&self) -> &[ScannedResource] {
        &self.resources
    }

    /// Drain newly discovered resources since the previous drain call.
    pub fn take_ready_resources(&mut self) -> Vec<ScannedResource> {
        if self.drained_idx >= self.resources.len() {
            return Vec::new();
        }
        let slice = self.resources[self.drained_idx..].to_vec();
        self.drained_idx = self.resources.len();
        slice
    }

    /// Strict-CSP-barrier drain: buffers resources until `head_ended()` or `finish()`
    /// so every `<meta http-equiv="Content-Security-Policy">` anywhere in `<head>`
    /// (before or after `<link>`/`<script>`) is captured before dispatching fetches.
    pub fn take_post_head_resources(&mut self) -> Vec<ScannedResource> {
        if !self.head_ended && !self.finished {
            return Vec::new();
        }
        self.take_ready_resources()
    }

    fn feed_byte(&mut self, b: u8) {
        use ScanState as S;
        match self.state {
            S::Data => {
                if b == b'<' {
                    self.state = S::TagOpen;
                }
            }
            S::TagOpen => match b {
                b'!' => self.state = S::MarkupDeclOpen,
                b'/' => {
                    self.tag_buf.clear();
                    self.state = S::EndTagOpen;
                }
                b'?' => self.state = S::BogusComment,
                b'<' => {}
                _ if b.is_ascii_alphabetic() => {
                    self.tag_buf.clear();
                    self.attrs.clear();
                    self.tag_buf.push(b.to_ascii_lowercase());
                    self.state = S::TagName;
                }
                _ => self.state = S::Data,
            },
            S::EndTagOpen => {
                if b.is_ascii_alphabetic() {
                    self.tag_buf.push(b.to_ascii_lowercase());
                    self.state = S::EndTagName;
                } else {
                    self.state = if b == b'>' { S::Data } else { S::BogusComment };
                }
            }
            S::EndTagName => {
                if b == b'>' {
                    self.emit_end_tag();
                    self.state = S::Data;
                } else if b.is_ascii_whitespace() || b == b'/' {
                    self.emit_end_tag();
                    self.state = S::EndTagDrain;
                } else if self.tag_buf.len() < MAX_TAG_NAME_BYTES {
                    self.tag_buf.push(b.to_ascii_lowercase());
                }
            }
            S::EndTagDrain | S::BogusComment => {
                if b == b'>' {
                    self.state = S::Data;
                }
            }
            S::MarkupDeclOpen => {
                self.state = match b {
                    b'-' => S::MarkupDeclDash,
                    b'>' => S::Data,
                    _ => S::BogusComment,
                };
            }
            S::MarkupDeclDash => {
                self.state = match b {
                    b'-' => S::CommentStart,
                    b'>' => S::Data,
                    _ => S::BogusComment,
                };
            }
            S::CommentStart => {
                self.state = match b {
                    b'-' => S::CommentStartDash,
                    b'>' => S::Data,
                    _ => S::Comment,
                };
            }
            S::CommentStartDash => {
                self.state = match b {
                    b'-' => S::CommentEnd,
                    b'>' => S::Data,
                    _ => S::Comment,
                };
            }
            S::Comment => {
                if b == b'-' {
                    self.state = S::CommentEndDash;
                }
            }
            S::CommentEndDash => {
                self.state = if b == b'-' { S::CommentEnd } else { S::Comment };
            }
            S::CommentEnd => match b {
                b'>' => self.state = S::Data,
                b'!' => self.state = S::CommentEndBang,
                b'-' => {}
                _ => self.state = S::Comment,
            },
            S::CommentEndBang => {
                self.state = match b {
                    b'>' => S::Data,
                    b'-' => S::CommentEndDash,
                    _ => S::Comment,
                };
            }
            S::TagName => {
                if b.is_ascii_whitespace() {
                    self.state = S::BeforeAttrName;
                } else if b == b'/' {
                    self.state = S::SelfClosingStartTag;
                } else if b == b'>' {
                    self.emit_start_tag();
                } else if self.tag_buf.len() < MAX_TAG_NAME_BYTES {
                    self.tag_buf.push(b.to_ascii_lowercase());
                }
            }
            S::BeforeAttrName if b.is_ascii_whitespace() => {}
            S::BeforeAttrName => match b {
                b'/' => self.state = S::SelfClosingStartTag,
                b'>' => self.emit_start_tag(),
                _ => self.begin_attr(b),
            },
            S::AttrName => match b {
                _ if b.is_ascii_whitespace() => self.state = S::AfterAttrName,
                b'=' => self.state = S::BeforeAttrValue,
                b'/' => {
                    self.push_current_attr();
                    self.state = S::SelfClosingStartTag;
                }
                b'>' => {
                    self.push_current_attr();
                    self.emit_start_tag();
                }
                _ if self.attr_name.len() < MAX_ATTR_NAME_BYTES => {
                    self.attr_name.push(b.to_ascii_lowercase());
                }
                _ => {}
            },
            S::AfterAttrName if b.is_ascii_whitespace() => {}
            S::AfterAttrName => match b {
                b'=' => self.state = S::BeforeAttrValue,
                b'/' => {
                    self.push_current_attr();
                    self.state = S::SelfClosingStartTag;
                }
                b'>' => {
                    self.push_current_attr();
                    self.emit_start_tag();
                }
                _ => {
                    self.push_current_attr();
                    self.begin_attr(b);
                }
            },
            S::BeforeAttrValue if b.is_ascii_whitespace() => {}
            S::BeforeAttrValue => match b {
                b'"' | b'\'' => self.state = S::AttrValQuoted(b),
                b'>' => {
                    self.push_current_attr();
                    self.emit_start_tag();
                }
                _ => {
                    if self.attr_val.len() < MAX_ATTR_VAL_BYTES {
                        self.attr_val.push(b);
                    }
                    self.state = S::AttrValUnquoted;
                }
            },
            S::AttrValQuoted(q) => {
                if b == q {
                    self.push_current_attr();
                    self.state = S::BeforeAttrName;
                } else {
                    self.extend_attr_value(&[b]);
                }
            }
            S::AttrValUnquoted => {
                if b.is_ascii_whitespace() {
                    self.push_current_attr();
                    self.state = S::BeforeAttrName;
                } else if b == b'>' {
                    self.push_current_attr();
                    self.emit_start_tag();
                } else if self.attr_val.len() < MAX_ATTR_VAL_BYTES {
                    self.attr_val.push(b);
                }
            }
            S::SelfClosingStartTag => {
                if b == b'>' {
                    self.emit_start_tag();
                } else {
                    self.state = S::BeforeAttrName;
                    self.feed_byte(b);
                }
            }
            S::RawText => {
                if b == b'<' {
                    self.state = S::RawTextLessThan;
                }
            }
            S::RawTextLessThan => match b {
                b'/' => {
                    self.raw_match_buf.clear();
                    self.state = S::RawTextEndTagOpen;
                }
                b'<' => {}
                _ => self.state = S::RawText,
            },
            S::RawTextEndTagOpen => {
                if b.is_ascii_alphabetic() {
                    self.raw_match_buf.push(b.to_ascii_lowercase());
                    self.state = S::RawTextEndTagName;
                } else {
                    self.state = if b == b'<' {
                        S::RawTextLessThan
                    } else {
                        S::RawText
                    };
                }
            }
            S::RawTextEndTagName => {
                if b.is_ascii_alphabetic() {
                    if self.raw_match_buf.len() < 16 {
                        self.raw_match_buf.push(b.to_ascii_lowercase());
                    }
                } else if self.raw_match_buf.as_slice() == self.raw_end_tag
                    && (b == b'>' || b == b'/' || b.is_ascii_whitespace())
                {
                    self.state = if b == b'>' { S::Data } else { S::EndTagDrain };
                } else {
                    self.state = if b == b'<' {
                        S::RawTextLessThan
                    } else {
                        S::RawText
                    };
                }
            }
            S::PlainText => {}
        }
    }

    fn begin_attr(&mut self, first_byte: u8) {
        self.attr_name.clear();
        self.attr_val.clear();
        self.attr_name.push(first_byte.to_ascii_lowercase());
        self.state = ScanState::AttrName;
    }

    /// Adds to the value of the current attribute what still fits.
    fn extend_attr_value(&mut self, bytes: &[u8]) {
        let room = MAX_ATTR_VAL_BYTES.saturating_sub(self.attr_val.len());
        self.attr_val
            .extend_from_slice(&bytes[..bytes.len().min(room)]);
    }

    /// Keeps the current attribute if its element is one whose attributes matter.
    fn push_current_attr(&mut self) {
        if self.attr_name.is_empty() {
            return;
        }
        if !TAGS_WITH_ATTRS.contains(&self.tag_buf.as_slice()) {
            self.attr_name.clear();
            self.attr_val.clear();
            return;
        }
        let name = String::from_utf8_lossy(&self.attr_name).into_owned();
        let val = decode_html_entities(&String::from_utf8_lossy(&self.attr_val));
        // HTML5 §13.2.5.33: first attribute occurrence wins on duplicates.
        if !self.attrs.iter().any(|(k, _)| k == &name) {
            self.attrs.push((name, val));
        }
        self.attr_name.clear();
        self.attr_val.clear();
    }

    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn attr_trimmed(&self, name: &str) -> Option<String> {
        self.attr(name)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    }

    fn emit_end_tag(&mut self) {
        match self.tag_buf.as_slice() {
            b"template" => self.template_depth = self.template_depth.saturating_sub(1),
            b"head" if self.template_depth == 0 => {
                self.in_head = false;
                self.head_ended = true;
            }
            _ => {}
        }
        self.tag_buf.clear();
    }

    fn emit_start_tag(&mut self) {
        let tag = self.tag_buf.as_slice();
        let next_state = if let Some(&end) = RAW_TEXT_TAGS.iter().find(|&&t| t == tag) {
            self.raw_end_tag = end;
            ScanState::RawText
        } else if tag == b"plaintext" {
            ScanState::PlainText
        } else {
            ScanState::Data
        };

        if tag == b"template" {
            self.template_depth += 1;
        } else if self.template_depth == 0 {
            if self.in_head && !HEAD_ALLOWED_TAGS.contains(&tag) {
                self.in_head = false;
                self.head_ended = true;
            }
            match tag {
                b"base" => self.handle_base_tag(),
                b"meta" if self.in_head => self.handle_meta_tag(),
                b"link" => self.handle_link_tag(),
                b"script" => self.handle_script_tag(),
                _ => {}
            }
        }

        self.tag_buf.clear();
        self.attrs.clear();
        self.state = next_state;
    }

    fn handle_base_tag(&mut self) {
        if self.base_href_seen {
            return;
        }
        if let Some(href) = self.attr_trimmed("href")
            && let Some(resolved) = crate::script_runner::resolve_http_url(&self.doc_url, &href)
        {
            self.base_url = resolved;
            self.base_href_seen = true;
        }
    }

    fn handle_meta_tag(&mut self) {
        if self
            .attr("http-equiv")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("content-security-policy"))
            && let Some(content) = self.attr("content")
        {
            self.meta_csps.push(content.to_string());
        }
    }

    fn push_resource(&mut self, kind: ScannedResourceKind, raw_url: &str, nonce: Option<String>) {
        if self.resources.len() >= MAX_SCANNED_RESOURCES {
            return;
        }
        let trimmed = raw_url.trim();
        if trimmed.is_empty() || crate::script_runner::is_data_uri(trimmed) {
            return;
        }
        let resolved_url = crate::script_runner::resolve_http_url(&self.base_url, trimmed);
        self.resources.push(ScannedResource {
            kind,
            raw_url: trimmed.to_string(),
            resolved_url,
            nonce,
            in_head: self.in_head,
        });
    }

    fn handle_link_tag(&mut self) {
        let Some(rel_raw) = self.attr("rel") else {
            return;
        };
        let Some(href) = self.attr_trimmed("href") else {
            return;
        };
        let nonce = self.attr_trimmed("nonce");
        let as_val = self.attr("as").map(|v| v.trim().to_ascii_lowercase());
        let (mut css, mut alt, mut pc, mut mp, mut pl) = (false, false, false, false, false);
        for tok in rel_raw.split_ascii_whitespace() {
            match tok.to_ascii_lowercase().as_str() {
                "stylesheet" => css = true,
                "alternate" => alt = true,
                "preconnect" => pc = true,
                "modulepreload" => mp = true,
                "preload" => pl = true,
                _ => {}
            }
        }
        if pc {
            self.push_resource(ScannedResourceKind::Preconnect, &href, None);
        }
        if css && !alt {
            self.push_resource(ScannedResourceKind::Stylesheet, &href, nonce.clone());
        }
        if mp {
            self.push_resource(ScannedResourceKind::ModulePreload, &href, nonce.clone());
        }
        if pl {
            match as_val.as_deref() {
                Some("script") => {
                    self.push_resource(ScannedResourceKind::PreloadScript, &href, nonce)
                }
                Some("style") => {
                    self.push_resource(ScannedResourceKind::PreloadStyle, &href, nonce)
                }
                _ => {}
            }
        }
    }

    fn handle_script_tag(&mut self) {
        if self.attrs.iter().any(|(k, _)| k == "nomodule") {
            return;
        }
        let Some(src) = self.attr_trimmed("src") else {
            return;
        };
        let nonce = self.attr_trimmed("nonce");
        let kind = match self.attr("type").map(str::trim) {
            None | Some("") => Some(ScannedResourceKind::ClassicScript),
            Some(t) if t.eq_ignore_ascii_case("module") => Some(ScannedResourceKind::ModuleScript),
            Some(t) if is_js_mime_type(t) => Some(ScannedResourceKind::ClassicScript),
            Some(_) => None,
        };
        if let Some(k) = kind {
            self.push_resource(k, &src, nonce);
        }
    }
}

fn is_js_mime_type(raw: &str) -> bool {
    let mime = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    JS_MIME_TYPES.contains(&mime.as_str())
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(rel_semi) = bytes[i + 1..].iter().take(12).position(|&c| c == b';')
            && let Some(ch) = decode_single_entity(&input[i + 1..i + 1 + rel_semi])
        {
            out.push(ch);
            i += rel_semi + 2;
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or('\u{FFFD}');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_single_entity(entity: &str) -> Option<char> {
    if let Some(rest) = entity.strip_prefix('#') {
        let code = if let Some(hex) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            rest.parse::<u32>().ok()?
        };
        return if code == 0 {
            Some('\u{FFFD}')
        } else {
            char::from_u32(code)
        };
    }
    match entity.to_ascii_lowercase().as_str() {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => None,
    }
}
