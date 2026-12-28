//! Defense-in-depth HTML sanitizer for `/api/v1/instances/{id}/preview` `sandbox_html`.
//!
//! Neutralizes active content before embedding scraped HTML into a sandboxed
//! `<iframe sandbox="allow-same-origin" referrerpolicy="no-referrer" srcdoc="...">`:
//! - Strips `<script ...>...</script>` elements (case-insensitive, including self-closing
//!   and unclosed tags running to EOF).
//! - Strips `<meta http-equiv="refresh" ...>` tags (quoted or unquoted, case-insensitive).
//! - Strips pre-existing `<base ...>` tags so scraped markup cannot override relative URL
//!   resolution or inject `javascript:` bases.
//! - Strips inline `on*` event handler attributes and `srcdoc` attributes from every tag.
//! - Strips `javascript:`, `vbscript:`, and `data:text/html` URLs (including HTML-entity
//!   and control-character obfuscated variants) from URL-bearing attributes.
//! - Injects `<base href="<escaped_url>">` into `<head>` (or prepends one when absent)
//!   whenever `base_url` is a valid `http://` or `https://` URL.

/// Escapes special HTML attribute characters so a string can be placed safely inside
/// double-quoted HTML attribute values (`href="..."`).
pub fn escape_html_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Validates that `raw` is a syntactically valid `http://` or `https://` URL with a host,
/// stripping any embedded `user:pass@` credentials so `<base href="...">` never leaks them.
pub fn valid_base_href(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let mut parsed = url::Url::parse(trimmed).ok()?;
    if matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some() {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
        Some(parsed.into())
    } else {
        None
    }
}

/// Best-effort extraction of the first `<title>...</title>` inner text from raw HTML.
pub fn extract_html_title(html: &str) -> Option<String> {
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(tag_end) = find_tag_end(bytes, i) {
                let inner = &html[i + 1..tag_end];
                let trimmed = inner.trim_start();
                if let Some((name, _rest)) = split_tag_name(trimmed) {
                    if name.eq_ignore_ascii_case("title") && !trimmed.ends_with('/') {
                        let content_start = tag_end + 1;
                        if let Some((close_start, _)) =
                            find_closing_tag(html, content_start, "title")
                        {
                            let raw_title = html[content_start..close_start].trim();
                            return Some(decode_basic_entities(raw_title));
                        }
                    }
                }
                i = tag_end + 1;
                continue;
            }
        }
        i += 1;
    }
    None
}

/// Produces a sanitized HTML string safe for preview inside `<iframe sandbox="allow-same-origin">`.
pub fn sanitize_preview_html(html: &str, base_url: Option<&str>) -> String {
    let base_tag = base_url
        .and_then(valid_base_href)
        .map(|u| format!(r#"<base href="{}">"#, escape_html_attr(&u)));

    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len() + 96);
    let mut i = 0;
    let mut base_injected = false;

    while i < bytes.len() {
        if bytes[i] != b'<' {
            let next_lt = bytes[i..]
                .iter()
                .position(|&b| b == b'<')
                .map(|rel| i + rel)
                .unwrap_or(bytes.len());
            out.push_str(&html[i..next_lt]);
            i = next_lt;
            continue;
        }

        // Preserve HTML comments verbatim following WHATWG HTML5 §13.2.5.42–52
        // comment termination rules (`<!-->`, `<!--->`, `-->`, and `--!>`) so
        // alternative/abrupt comment closes cannot smuggle active tags past sanitization.
        if html[i..].starts_with("<!--") {
            let end = find_html5_comment_end(bytes, i);
            out.push_str(&html[i..end]);
            i = end;
            continue;
        }

        // Preserve DOCTYPE and CDATA/processing instructions (`<!...>` / `<?...>`).
        if bytes.get(i + 1).is_some_and(|&b| b == b'!' || b == b'?') {
            let end = bytes[i + 1..]
                .iter()
                .position(|&b| b == b'>')
                .map(|rel| i + 1 + rel + 1)
                .unwrap_or(bytes.len());
            out.push_str(&html[i..end]);
            i = end;
            continue;
        }

        let Some(tag_end) = find_tag_end(bytes, i) else {
            // Unclosed `<` at EOF — escape as literal text rather than leaving broken markup.
            out.push_str("&lt;");
            i += 1;
            continue;
        };

        let raw_inside = &html[i + 1..tag_end];
        let trimmed = raw_inside.trim_start();

        // Closing tags (`</name>`)
        if let Some(after_slash) = trimmed.strip_prefix('/') {
            if let Some((name, _)) = split_tag_name(after_slash.trim_start()) {
                if !name.eq_ignore_ascii_case("script") && !name.eq_ignore_ascii_case("base") {
                    out.push_str(&html[i..=tag_end]);
                }
            } else {
                out.push_str(&html[i..=tag_end]);
            }
            i = tag_end + 1;
            continue;
        }

        let Some((tag_name, attr_slice)) = split_tag_name(trimmed) else {
            // Bare `<` followed by non-tag character (e.g. `< 5`).
            out.push_str("&lt;");
            i += 1;
            continue;
        };

        let self_closing = attr_slice.trim_end().ends_with('/');

        // 1. Strip `<script ...>...</script>` (including self-closing and unclosed-to-EOF).
        if tag_name.eq_ignore_ascii_case("script") {
            if self_closing {
                i = tag_end + 1;
            } else if let Some((_, close_end)) = find_closing_tag(html, tag_end + 1, "script") {
                i = close_end;
            } else {
                i = bytes.len();
            }
            continue;
        }

        // 2. Strip pre-existing `<base ...>` tags so our escaped `<base href>` is authoritative.
        if tag_name.eq_ignore_ascii_case("base") {
            i = tag_end + 1;
            continue;
        }

        let attrs = parse_attributes(attr_slice);

        // 3. Strip `<meta http-equiv="refresh" ...>` (case-insensitive, quoted or unquoted).
        if tag_name.eq_ignore_ascii_case("meta") && is_meta_refresh(&attrs) {
            i = tag_end + 1;
            continue;
        }

        // 4. Rebuild opening tag after stripping dangerous event-handler / URL / srcdoc attrs.
        out.push('<');
        out.push_str(tag_name);
        for attr in &attrs {
            if should_strip_attribute(attr) {
                continue;
            }
            out.push(' ');
            out.push_str(attr.raw);
        }
        if self_closing {
            out.push_str(" /");
        }
        out.push('>');

        // 5. Inject `<base href="...">` immediately inside `<head>` (never inside `<header>`).
        if !base_injected && !self_closing && tag_name.eq_ignore_ascii_case("head") {
            if let Some(ref base) = base_tag {
                out.push_str(base);
                base_injected = true;
            }
        }

        // 6. Copy RAWTEXT/RCDATA bodies (`<style>`, `<textarea>`, `<title>`) verbatim up to
        //    their matching closing tag so literal `<script>` text inside CSS or form values
        //    cannot trigger script stripping and truncate the rest of the document.
        //    (`<noscript>` is intentionally NOT rawtext here: when scripts are disabled in
        //    the sandboxed preview, browsers parse `<noscript>` children as live HTML.)
        if !self_closing && is_rawtext_or_rcdata_tag(tag_name) {
            if let Some((_, close_end)) = find_closing_tag(html, tag_end + 1, tag_name) {
                out.push_str(&html[tag_end + 1..close_end]);
                i = close_end;
            } else {
                out.push_str(&html[tag_end + 1..]);
                i = bytes.len();
            }
            continue;
        }

        i = tag_end + 1;
    }

    // If the document had no `<head>` tag, prepend `<base href="...">` so relative URLs resolve.
    if !base_injected {
        if let Some(base) = base_tag {
            let mut prefixed = String::with_capacity(base.len() + out.len());
            prefixed.push_str(&base);
            prefixed.push_str(&out);
            return prefixed;
        }
    }

    out
}

/// Returns true for HTML5 RAWTEXT/RCDATA elements whose inner body is literal character data
/// (not nested markup) until the matching `</tag>` end tag.
fn is_rawtext_or_rcdata_tag(tag_name: &str) -> bool {
    tag_name.eq_ignore_ascii_case("style")
        || tag_name.eq_ignore_ascii_case("textarea")
        || tag_name.eq_ignore_ascii_case("title")
}

/// Finds the byte index immediately past the end of an HTML5 comment starting with `<!--`
/// at `start`, implementing WHATWG HTML5 §13.2.5.42–52 (`<!-->`, `<!--->`, `-->`, `--!>`).
fn find_html5_comment_end(bytes: &[u8], start: usize) -> usize {
    let after = start + 4;
    if bytes.get(after) == Some(&b'>') {
        return after + 1;
    }
    if bytes.get(after) == Some(&b'-') && bytes.get(after + 1) == Some(&b'>') {
        return after + 2;
    }
    let mut j = after;
    while j < bytes.len() {
        if bytes[j..].starts_with(b"-->") {
            return j + 3;
        }
        if bytes[j..].starts_with(b"--!>") {
            return j + 4;
        }
        j += 1;
    }
    bytes.len()
}

/// HTML5 tag scanning states per WHATWG §13.2.5.32–38 so quotes inside unquoted attribute
/// values (e.g. `<p title=a"b>`) never erroneously enter quoted mode and swallow `>`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TagScanState {
    TagName,
    BeforeAttrName,
    AttrName,
    AfterAttrName,
    BeforeAttrValue,
    QuotedAttrValue(u8),
    UnquotedAttrValue,
}

/// Finds the index of the closing `>` for an HTML tag starting at `start` (`bytes[start] == b'<'`),
/// entering quoted mode ONLY immediately after `=` (plus optional whitespace) per HTML5 §13.2.5.35.
fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    let mut state = TagScanState::TagName;

    while i < bytes.len() {
        let b = bytes[i];
        match state {
            TagScanState::TagName => {
                if b == b'>' {
                    return Some(i);
                }
                if b.is_ascii_whitespace() || b == b'/' {
                    state = TagScanState::BeforeAttrName;
                }
            }
            TagScanState::BeforeAttrName => {
                if b == b'>' {
                    return Some(i);
                }
                if !(b.is_ascii_whitespace() || b == b'/') {
                    state = TagScanState::AttrName;
                }
            }
            TagScanState::AttrName => {
                if b == b'>' {
                    return Some(i);
                }
                if b == b'=' {
                    state = TagScanState::BeforeAttrValue;
                } else if b.is_ascii_whitespace() {
                    state = TagScanState::AfterAttrName;
                } else if b == b'/' {
                    state = TagScanState::BeforeAttrName;
                }
            }
            TagScanState::AfterAttrName => {
                if b == b'>' {
                    return Some(i);
                }
                if b == b'=' {
                    state = TagScanState::BeforeAttrValue;
                } else if b == b'/' {
                    state = TagScanState::BeforeAttrName;
                } else if !b.is_ascii_whitespace() {
                    state = TagScanState::AttrName;
                }
            }
            TagScanState::BeforeAttrValue => {
                if b == b'>' {
                    return Some(i);
                }
                if !b.is_ascii_whitespace() {
                    if b == b'"' || b == b'\'' {
                        state = TagScanState::QuotedAttrValue(b);
                    } else {
                        state = TagScanState::UnquotedAttrValue;
                    }
                }
            }
            TagScanState::QuotedAttrValue(q) => {
                if b == q {
                    state = TagScanState::BeforeAttrName;
                }
            }
            TagScanState::UnquotedAttrValue => {
                if b == b'>' {
                    return Some(i);
                }
                if b.is_ascii_whitespace() {
                    state = TagScanState::BeforeAttrName;
                }
            }
        }
        i += 1;
    }
    None
}

/// Splits an HTML tag name (`[A-Za-z][A-Za-z0-9:-]*`) from the remaining attribute slice.
fn split_tag_name(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    let mut end = 1;
    while end < bytes.len() {
        let b = bytes[end];
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b':' | b'_') {
            end += 1;
        } else {
            break;
        }
    }
    // Tag name must terminate at whitespace, `/`, or end of inner tag string.
    if end < bytes.len() && !(bytes[end].is_ascii_whitespace() || bytes[end] == b'/') {
        return None;
    }
    Some((&s[..end], &s[end..]))
}

/// Finds the next closing tag `</tag_name ...>` starting at `from`, returning
/// `(start_of_lt, index_after_gt)`.
fn find_closing_tag(html: &str, from: usize, tag_name: &str) -> Option<(usize, usize)> {
    let bytes = html.as_bytes();
    let mut i = from;
    while i + 2 + tag_name.len() <= bytes.len() {
        if bytes[i] == b'<' && bytes[i + 1] == b'/' {
            let name_start = i + 2;
            let name_end = name_start + tag_name.len();
            if html.is_char_boundary(name_end)
                && html[name_start..name_end].eq_ignore_ascii_case(tag_name)
            {
                // Ensure the tag name ends at whitespace, `/`, or `>`.
                let next = bytes.get(name_end).copied();
                if matches!(next, Some(b'>' | b'/') | None)
                    || next.is_some_and(|b| b.is_ascii_whitespace())
                {
                    if let Some(rel_gt) = bytes[name_end..].iter().position(|&b| b == b'>') {
                        return Some((i, name_end + rel_gt + 1));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

struct ParsedAttr<'a> {
    name: &'a str,
    value: Option<&'a str>,
    raw: &'a str,
}

/// Tokenizes attributes from the slice following the tag name up to (excluding) `>`.
fn parse_attributes(slice: &str) -> Vec<ParsedAttr<'_>> {
    let bytes = slice.as_bytes();
    let mut attrs = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let attr_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'/' | b'>')
        {
            i += 1;
        }
        let name = &slice[attr_start..i];
        if name.is_empty() {
            i += 1;
            continue;
        }

        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
            j += 1;
        }

        if j < bytes.len() && bytes[j] == b'=' {
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let (value, attr_end) = if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                let quote = bytes[j];
                let val_start = j + 1;
                let mut k = val_start;
                while k < bytes.len() && bytes[k] != quote {
                    k += 1;
                }
                let val_end = k;
                let after = if k < bytes.len() { k + 1 } else { k };
                (&slice[val_start..val_end], after)
            } else {
                let val_start = j;
                let mut k = val_start;
                while k < bytes.len() && !bytes[k].is_ascii_whitespace() && bytes[k] != b'>' {
                    k += 1;
                }
                // Strip trailing `/` on self-closing tag like `<img src=x/>`.
                let mut val_end = k;
                if k == bytes.len() && val_end > val_start && bytes[val_end - 1] == b'/' {
                    val_end -= 1;
                }
                (&slice[val_start..val_end], val_end)
            };

            attrs.push(ParsedAttr {
                name,
                value: Some(value),
                raw: &slice[attr_start..attr_end],
            });
            i = attr_end;
        } else {
            attrs.push(ParsedAttr {
                name,
                value: None,
                raw: &slice[attr_start..i],
            });
        }
    }

    attrs
}

fn is_meta_refresh(attrs: &[ParsedAttr<'_>]) -> bool {
    attrs.iter().any(|attr| {
        attr.name.eq_ignore_ascii_case("http-equiv")
            && attr.value.is_some_and(|v| {
                decode_basic_entities(v)
                    .trim()
                    .eq_ignore_ascii_case("refresh")
            })
    })
}

fn should_strip_attribute(attr: &ParsedAttr<'_>) -> bool {
    let lower = attr.name.to_ascii_lowercase();
    // Strip all inline DOM event handlers (`onclick`, `onload`, `onerror`, `ontoggle`, ...).
    if lower.len() > 2 && lower.starts_with("on") && lower.as_bytes()[2].is_ascii_alphabetic() {
        return true;
    }
    // Strip `srcdoc` on nested iframes so unsanitized HTML cannot be smuggled in.
    if lower == "srcdoc" {
        return true;
    }
    // Strip dangerous URL schemes on URL-bearing attributes.
    if matches!(
        lower.as_str(),
        "href" | "src" | "action" | "formaction" | "xlink:href" | "poster" | "data" | "background"
    ) {
        if let Some(val) = attr.value {
            return is_dangerous_url(val);
        }
    }
    false
}

/// Checks whether an attribute URL resolves to `javascript:`, `vbscript:`, or `data:text/html`
/// after decoding HTML entities and removing ASCII control/whitespace characters.
fn is_dangerous_url(raw: &str) -> bool {
    let decoded = decode_basic_entities(raw);
    let normalized: String = decoded
        .chars()
        .filter(|&c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    normalized.starts_with("javascript:")
        || normalized.starts_with("vbscript:")
        || normalized.starts_with("data:text/html")
        || normalized.starts_with("data:application/xhtml+xml")
}

/// Decodes HTML5 numeric character references (decimal `&#106;` / `&#106`, hex
/// `&#x6a;` / `&#x6a`, arbitrary leading zeros, optional trailing semicolon) and
/// common named HTML entities used in URL/text contexts.
fn decode_basic_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'&' {
            // Numeric character reference: `&#x[0-9a-fA-F]+;?` or `&#[0-9]+;?`
            if bytes.get(i + 1) == Some(&b'#') {
                if let Some((ch, next_i)) = decode_numeric_entity(input, i) {
                    out.push(ch);
                    i = next_i;
                    continue;
                }
            }
            // Named character reference (`&colon;`, `&tab;`, `&amp;`, ...)
            if let Some(rel_semi) = bytes[i + 1..].iter().take(12).position(|&b| b == b';') {
                let entity = &input[i + 1..i + 1 + rel_semi];
                if let Some(ch) = decode_named_entity(entity) {
                    out.push(ch);
                    i += rel_semi + 2;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Parses an HTML5 numeric character reference starting at `bytes[start] == b'&'` and
/// `bytes[start + 1] == b'#'`, allowing arbitrary leading zeros and an optional `;`.
fn decode_numeric_entity(input: &str, start: usize) -> Option<(char, usize)> {
    let bytes = input.as_bytes();
    let (radix, mut digit_start) = match bytes.get(start + 2) {
        Some(b'x' | b'X') => (16u32, start + 3),
        _ => (10u32, start + 2),
    };

    let mut digit_end = digit_start;
    while digit_end < bytes.len() {
        let is_digit = if radix == 16 {
            bytes[digit_end].is_ascii_hexdigit()
        } else {
            bytes[digit_end].is_ascii_digit()
        };
        if is_digit {
            digit_end += 1;
        } else {
            break;
        }
    }
    if digit_end == digit_start {
        return None;
    }

    // Consume optional trailing semicolon per HTML5 §13.2.5.75–80.
    let next_i = if bytes.get(digit_end) == Some(&b';') {
        digit_end + 1
    } else {
        digit_end
    };

    // Strip arbitrary leading zeros so `&#000000000000106;` decodes cleanly without u32 overflow.
    while digit_start + 1 < digit_end && bytes[digit_start] == b'0' {
        digit_start += 1;
    }
    let digits = &input[digit_start..digit_end];
    let ch = u32::from_str_radix(digits, radix)
        .ok()
        .and_then(char::from_u32)
        .unwrap_or('\u{FFFD}');
    Some((ch, next_i))
}

fn decode_named_entity(entity: &str) -> Option<char> {
    match entity.to_ascii_lowercase().as_str() {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "colon" => Some(':'),
        "tab" => Some('\t'),
        "newline" => Some('\n'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_mixed_case_self_closing_and_unclosed_scripts() {
        let html = r#"<html><head><title>Test</title><ScRiPt type="module">alert(1)</sCrIpT><script src="x.js"/></head><body><p>Hello</p><script>unclosed_payload()"#;
        let out = sanitize_preview_html(html, Some("https://example.com/page"));
        assert!(!out.to_ascii_lowercase().contains("<script"));
        assert!(!out.contains("alert(1)"));
        assert!(!out.contains("unclosed_payload"));
        assert!(out.contains("<p>Hello</p>"));
        assert!(out.contains(r#"<head><base href="https://example.com/page">"#));
    }

    #[test]
    fn strips_meta_refresh_quoted_and_unquoted() {
        let html = r#"<head><meta charset="utf-8"><META HTTP-EQUIV=Refresh CONTENT="0;url=https://evil.test"><meta http-equiv='refresh' content="1"></head><body>ok</body>"#;
        let out = sanitize_preview_html(html, Some("https://example.com/"));
        assert!(out.contains(r#"<meta charset="utf-8">"#));
        assert!(!out.to_ascii_lowercase().contains("refresh"));
        assert!(out.contains("<body>ok</body>"));
    }

    #[test]
    fn strips_event_handlers_srcdoc_and_dangerous_urls() {
        let html = r#"<body onload=alert(1)><a href="javascript:alert(1)" onClick="steal()">bad</a><a href="java&#x09;script:alert(2)">entity</a><a href="&#106;avascript:alert(3)">dec</a><form action="vbscript:msgbox(1)"><button formaction="data:text/html,<script>1</script>">go</button></form><iframe srcdoc="<script>x</script>" src="https://safe.example/embed"></iframe><a href="https://safe.example/ok">safe</a></body>"#;
        let out = sanitize_preview_html(html, Some("https://example.com/"));
        let lower = out.to_ascii_lowercase();
        assert!(!lower.contains("onload"));
        assert!(!lower.contains("onclick"));
        assert!(!lower.contains("javascript:"));
        assert!(!lower.contains("vbscript:"));
        assert!(!lower.contains("data:text/html"));
        assert!(!lower.contains("srcdoc"));
        assert!(out.contains(r#"href="https://safe.example/ok""#));
        assert!(out.contains(r#"src="https://safe.example/embed""#));
    }

    #[test]
    fn escapes_base_href_and_ignores_header_tag_and_existing_base() {
        let html = r#"<html><header>Top</header><head><base href="javascript:alert(1)"><title>Hi</title></head><body>Main</body></html>"#;
        let tricky_url = r#"https://example.com/a"><script>alert(1)</script>"#;
        let out = sanitize_preview_html(html, Some(tricky_url));
        assert!(!out.contains("javascript:alert(1)"));
        assert!(!out.contains("<script>"));
        // Must NOT inject <base> into <header>
        assert!(out.contains("<header>Top</header>"));
        assert!(out.contains(r#"<head><base href="https://example.com/a"#));
        // Double quotes and angle brackets must be escaped inside attribute value
        assert!(!out.contains(r#"href="https://example.com/a">"#));
    }

    #[test]
    fn prepends_base_when_no_head_and_skips_invalid_base() {
        let out = sanitize_preview_html("<div>fragment</div>", Some("https://example.com/dir/"));
        assert_eq!(
            out,
            r#"<base href="https://example.com/dir/"><div>fragment</div>"#
        );

        let no_base = sanitize_preview_html("<div>ok</div>", Some("javascript:alert(1)"));
        assert_eq!(no_base, "<div>ok</div>");
    }

    #[test]
    fn extract_html_title_decodes_entities() {
        assert_eq!(
            extract_html_title("<html><head><TITLE>A &amp; B</TITLE></head></html>").as_deref(),
            Some("A & B")
        );
    }

    #[test]
    fn handles_abrupt_and_bang_html5_comment_terminators() {
        let html = concat!(
            "<!--><script>alert(1)</script><!-- -->",
            "<!---><script>alert(2)</script><!-- -->",
            "<!-- x --!><img src=\"/ok.png\" onerror=\"alert(3)\"><!-- -->",
            "<p>safe</p>",
        );
        let out = sanitize_preview_html(html, None);
        let lower = out.to_ascii_lowercase();
        assert!(!lower.contains("<script"));
        assert!(!lower.contains("alert("));
        assert!(!lower.contains("onerror"));
        assert!(out.contains(r#"<img src="/ok.png">"#));
        assert!(out.contains("<p>safe</p>"));
    }

    #[test]
    fn strips_semicolonless_and_zero_padded_numeric_entity_urls() {
        let html = concat!(
            r#"<a href="&#106avascript:alert(1)">no-semi-dec</a>"#,
            r#"<a href="&#x6a&#x61vascript:alert(2)">no-semi-hex</a>"#,
            r#"<a href="&#000000000000106;avascript:alert(3)">padded-dec</a>"#,
            r#"<a href="&#x0000000000006A;avascript:alert(4)">padded-hex</a>"#,
            r#"<a href="https://safe.example/ok">safe</a>"#,
        );
        let out = sanitize_preview_html(html, None);
        let lower = out.to_ascii_lowercase();
        assert!(!lower.contains("alert("));
        assert!(!lower.contains("vascript"));
        assert!(out.contains(r#"href="https://safe.example/ok""#));
    }

    #[test]
    fn preserves_rawtext_style_textarea_title_without_truncating_page() {
        let html = concat!(
            r#"<html><head><title>a &lt;script&gt; b</title>"#,
            r#"<style>body::before{content:"<script>"}</style></head>"#,
            r#"<body><textarea><script>foo</textarea>"#,
            r#"<noscript><img src="/x.png" onerror="alert(1)"></noscript>"#,
            r#"<p>Body intact</p></body></html>"#,
        );
        let out = sanitize_preview_html(html, Some("https://example.com/"));
        assert!(out.contains(r#"<style>body::before{content:"<script>"}</style>"#));
        assert!(out.contains("<textarea><script>foo</textarea>"));
        assert!(out.contains("<p>Body intact</p>"));
        // `<noscript>` MUST still be sanitized when scripts are disabled!
        assert!(!out.to_ascii_lowercase().contains("onerror"));
        assert!(out.contains(r#"<noscript><img src="/x.png"></noscript>"#));
    }

    #[test]
    fn unquoted_attribute_quote_does_not_swallow_following_script() {
        let html = r#"<p title=a"b><script>alert(1)</script><span title="c>d">ok</span>"#;
        let out = sanitize_preview_html(html, None);
        assert!(!out.to_ascii_lowercase().contains("<script"));
        assert!(!out.contains("alert(1)"));
        assert!(out.contains(r#"<span title="c>d">ok</span>"#));
    }

    #[test]
    fn valid_base_href_strips_embedded_userinfo() {
        assert_eq!(
            valid_base_href("https://alice:SuperSecret@example.com:8443/app/page?x=1").as_deref(),
            Some("https://example.com:8443/app/page?x=1")
        );
    }
}
