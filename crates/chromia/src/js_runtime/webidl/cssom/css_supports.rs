//! Pure-Rust CSSOM §2.1 `CSS.escape()`, CSS Properties & Values Level 1
//! syntax/name validators, and real CSS Conditional Rules Level 3/4
//! `CSS.supports()` evaluator (1-arg condition grammar + 2-arg declaration
//! validation + `selector(...)` / `font-tech(...)` / `font-format(...)`).

use super::blink_props::is_blink_computed_property;
use super::css_props::is_known_css_property;
use super::css_supports_values::validate_property_value;

/// W3C CSSOM §2.1 `serialize an identifier` (`CSS.escape(ident)`).
pub(super) fn css_escape_ident(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    let char_count = input.chars().count();
    let first_char = input.chars().next();

    for (idx, ch) in input.chars().enumerate() {
        let code = ch as u32;
        if code == 0 {
            out.push('\u{FFFD}');
        } else if (0x0001..=0x001F).contains(&code)
            || code == 0x007F
            || (idx == 0 && ch.is_ascii_digit())
            || (idx == 1 && ch.is_ascii_digit() && first_char == Some('-'))
        {
            out.push('\\');
            out.push_str(&format!("{code:x}"));
            out.push(' ');
        } else if idx == 0 && ch == '-' && char_count == 1 {
            out.push_str("\\-");
        } else if code >= 0x0080 || ch == '-' || ch == '_' || ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else {
            out.push('\\');
            out.push(ch);
        }
    }
    out
}

/// Validate a CSS custom property name (`--*`) for `CSS.registerProperty`,
/// `@property`, and `CSS.supports("--x", ...)`.
pub(super) fn validate_custom_property_name(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix("--") else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    !rest.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(
                c,
                ':' | ';' | '{' | '}' | '(' | ')' | '[' | ']' | ',' | '\'' | '"' | '!'
            )
    })
}

/// Validate a CSS Properties & Values Level 1 `syntax` descriptor string.
/// Returns the canonical trimmed syntax string on success.
pub(super) fn validate_property_syntax(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("The syntax provided is empty.");
    }
    if trimmed == "*" {
        return Ok("*".to_string());
    }

    let mut count = 0usize;
    for part in trimmed.split('|') {
        let comp = part.trim();
        if comp.is_empty() {
            return Err("Invalid empty syntax component.");
        }
        count += 1;

        let (base, has_mult) =
            if let Some(b) = comp.strip_suffix('+').or_else(|| comp.strip_suffix('#')) {
                (b, true)
            } else {
                (comp, false)
            };

        if base.starts_with('<') || base.ends_with('>') {
            let Some(inner) = base.strip_prefix('<').and_then(|s| s.strip_suffix('>')) else {
                return Err("Malformed syntax data type.");
            };
            if inner == "transform-list" && has_mult {
                return Err("<transform-list> cannot take a multiplier.");
            }
            let valid_type = matches!(
                inner,
                "length"
                    | "number"
                    | "percentage"
                    | "length-percentage"
                    | "color"
                    | "image"
                    | "url"
                    | "integer"
                    | "angle"
                    | "time"
                    | "resolution"
                    | "transform-function"
                    | "custom-ident"
                    | "transform-list"
                    | "string"
            );
            if !valid_type {
                return Err("Unknown syntax data type.");
            }
        } else {
            if !is_valid_custom_ident(base) {
                return Err("Invalid custom identifier in syntax.");
            }
        }
    }

    if count == 0 {
        return Err("The syntax provided is empty.");
    }
    Ok(trimmed.to_string())
}

fn is_valid_custom_ident(s: &str) -> bool {
    if s.is_empty() || is_css_wide_keyword(s) || s.eq_ignore_ascii_case("default") {
        return false;
    }
    if s.starts_with("--") {
        return false;
    }
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first.is_ascii_digit() {
        return false;
    }
    if first == '-' && chars.next().is_some_and(|c| c.is_ascii_digit()) {
        return false;
    }
    s.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || (c as u32) >= 0x80)
}

#[inline]
pub(super) fn is_css_wide_keyword(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "initial" | "inherit" | "unset" | "revert" | "revert-layer"
    )
}

/// Check balanced `()`, `[]`, `{}`, and quotes, plus absence of unquoted `;`.
pub(super) fn has_balanced_css_tokens(s: &str, allow_semicolon: bool) -> bool {
    let mut stack: Vec<char> = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' => stack.push(')'),
            '[' => stack.push(']'),
            '{' => stack.push('}'),
            ')' | ']' | '}' => {
                if stack.pop() != Some(ch) {
                    return false;
                }
            }
            ';' if !allow_semicolon && stack.is_empty() => return false,
            _ => {}
        }
    }
    quote.is_none() && stack.is_empty()
}

/// Validate a registered custom property's `initial-value` (must be balanced,
/// non-empty for non-universal syntax, and computationally independent).
pub(super) fn validate_property_initial_value(syntax: &str, initial_value: &str) -> bool {
    let trimmed = initial_value.trim();
    if !has_balanced_css_tokens(trimmed, false) {
        return false;
    }
    if syntax == "*" {
        return true;
    }
    if trimmed.is_empty() || is_css_wide_keyword(trimmed) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("var(") || lower.contains("env(") {
        return false;
    }
    true
}

/// Strip a trailing top-level unquoted `!important` priority from a standard
/// CSS value. Returns `Err(())` only if an unquoted top-level `!` appears with
/// something other than `important` after it (e.g. `grid !bogus`).
fn strip_top_level_important(val: &str) -> Result<&str, ()> {
    let mut depth = 0u32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut last_bang: Option<usize> = None;

    for (idx, ch) in val.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            '!' if depth == 0 => last_bang = Some(idx),
            _ => {}
        }
    }

    if let Some(bang) = last_bang {
        let after = val[bang + 1..].trim();
        if after.eq_ignore_ascii_case("important") {
            return Ok(val[..bang].trim_end());
        }
        return Err(());
    }
    Ok(val)
}

/// Evaluate the 2-argument form `CSS.supports(property, value)`.
pub(super) fn eval_css_supports_pair(prop: &str, value: &str) -> bool {
    let prop = prop.trim();
    let raw_val = value.trim();
    if prop.is_empty() || raw_val.is_empty() || !has_balanced_css_tokens(raw_val, false) {
        return false;
    }

    if prop.starts_with("--") {
        return validate_custom_property_name(prop);
    }

    let Ok(val) = strip_top_level_important(raw_val) else {
        return false;
    };
    if val.is_empty() {
        return false;
    }
    if !prop.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return false;
    }
    let lower_prop = prop.to_ascii_lowercase();
    if !is_known_css_property(&lower_prop) && !is_blink_computed_property(&lower_prop) {
        return false;
    }

    let lower_val = val.to_ascii_lowercase();
    if is_css_wide_keyword(&lower_val)
        || lower_val.contains("var(")
        || lower_val.contains("env(")
        || lower_val.contains("if(")
    {
        return true;
    }

    validate_property_value(&lower_prop, &lower_val)
}

// ---------------------------------------------------------------------------
// 1-arg `CSS.supports(conditionText)` & `@supports` recursive-descent parser
// ---------------------------------------------------------------------------

/// Evaluate a CSS `@supports` / 1-arg `CSS.supports(conditionText)` expression.
pub(super) fn eval_css_supports_condition(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return false;
    }
    // CSSOM §6.2: 1-arg `CSS.supports("display: grid")` also accepts a bare
    // declaration when it is not a parenthesized / negated / functional
    // supports-condition.
    let mut parser = SupportsParser::new(s);
    if let Some(res) = parser.parse_condition() {
        parser.skip_ws();
        if parser.is_eof() {
            return res;
        }
    }
    if let Some((prop, val)) = split_top_level_declaration(s) {
        return eval_css_supports_pair(prop, val);
    }
    false
}

#[inline]
fn starts_with_ascii_ci(s: &str, prefix: &[u8]) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn split_top_level_declaration(s: &str) -> Option<(&str, &str)> {
    let mut depth = 0u32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => {
                let prop = s[..i].trim();
                let val = s[i + 1..].trim();
                if !prop.is_empty() && !val.is_empty() {
                    return Some((prop, val));
                }
                return None;
            }
            _ => {}
        }
    }
    None
}

struct SupportsParser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> SupportsParser<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.rest().chars().next() {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn consume_keyword(&mut self, kw: &str) -> bool {
        self.skip_ws();
        let rest = self.rest();
        if !starts_with_ascii_ci(rest, kw.as_bytes()) {
            return false;
        }
        let after = &rest[kw.len()..];
        let boundary = after
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || c == '(');
        if boundary {
            self.pos += kw.len();
            true
        } else {
            false
        }
    }

    fn consume_paren_group(&mut self) -> Option<&'a str> {
        self.skip_ws();
        if !self.rest().starts_with('(') {
            return None;
        }
        let start = self.pos + 1;
        let mut depth = 0u32;
        let mut quote: Option<char> = None;
        let mut escaped = false;
        for (offset, ch) in self.rest().char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
                continue;
            }
            match ch {
                '\'' | '"' => quote = Some(ch),
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        let end = self.pos + offset;
                        self.pos = end + 1;
                        return Some(&self.src[start..end]);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn parse_condition(&mut self) -> Option<bool> {
        self.skip_ws();
        if self.consume_keyword("not") {
            let inner = self.parse_in_parens()?;
            return Some(!inner);
        }
        let mut acc = self.parse_in_parens()?;
        let mut mode: Option<&str> = None;
        loop {
            let saved = self.pos;
            if self.consume_keyword("and") {
                if mode == Some("or") {
                    return None;
                }
                mode = Some("and");
                let rhs = self.parse_in_parens()?;
                acc = acc && rhs;
            } else if self.consume_keyword("or") {
                if mode == Some("and") {
                    return None;
                }
                mode = Some("or");
                let rhs = self.parse_in_parens()?;
                acc = acc || rhs;
            } else {
                self.pos = saved;
                break;
            }
        }
        Some(acc)
    }

    fn parse_in_parens(&mut self) -> Option<bool> {
        self.skip_ws();
        let rest = self.rest();
        if rest.starts_with('(') {
            let inner = self.consume_paren_group()?.trim();
            if inner.is_empty() {
                return Some(false);
            }
            let mut sub = SupportsParser::new(inner);
            if let Some(cond) = sub.parse_condition() {
                sub.skip_ws();
                if sub.is_eof() {
                    return Some(cond);
                }
            }
            if let Some((prop, val)) = split_top_level_declaration(inner) {
                return Some(eval_css_supports_pair(prop, val));
            }
            return Some(false);
        }
        if starts_with_ascii_ci(rest, b"selector(") {
            self.pos += 8;
            let inner = self.consume_paren_group()?;
            return Some(eval_supports_selector(inner));
        }
        if starts_with_ascii_ci(rest, b"font-tech(") {
            self.pos += 9;
            let inner = self.consume_paren_group()?.trim().to_ascii_lowercase();
            return Some(matches!(
                inner.as_str(),
                "features-opentype"
                    | "variations"
                    | "palettes"
                    | "color-colrv0"
                    | "color-colrv1"
                    | "color-svg"
                    | "color-sbix"
                    | "color-cbdt"
                    | "incremental"
            ));
        }
        if starts_with_ascii_ci(rest, b"font-format(") {
            self.pos += 11;
            let inner = self
                .consume_paren_group()?
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .to_ascii_lowercase();
            return Some(matches!(
                inner.as_str(),
                "woff"
                    | "woff2"
                    | "truetype"
                    | "opentype"
                    | "embedded-opentype"
                    | "svg"
                    | "collection"
            ));
        }
        None
    }
}

fn eval_supports_selector(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || !has_balanced_css_tokens(s, false) {
        return false;
    }
    if s.contains(":::")
        || s.contains('{')
        || s.contains('}')
        || s.contains(';')
        || s.contains('!')
        || s.contains('@')
        || s.ends_with(['>', '+', '~', ','])
    {
        return false;
    }
    // Reject top-level commas (`selector()` accepts a single complex selector).
    let mut depth = 0u32;
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => return false,
            _ => {}
        }
    }
    matches!(crate::css_selectors::parse_selector_list(s), Ok(list) if list.len() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_escape_matches_w3c_cssom() {
        assert_eq!(css_escape_ident(""), "");
        assert_eq!(css_escape_ident("-"), "\\-");
        assert_eq!(css_escape_ident("--"), "--");
        assert_eq!(css_escape_ident("1a"), "\\31 a");
        assert_eq!(css_escape_ident("-1a"), "-\\31 a");
        assert_eq!(css_escape_ident("foo.bar#baz"), "foo\\.bar\\#baz");
        assert_eq!(css_escape_ident("\0"), "\u{FFFD}");
        assert_eq!(css_escape_ident("\u{0001}x"), "\\1 x");
        assert_eq!(css_escape_ident("日本語"), "日本語");
    }

    #[test]
    fn css_supports_rejects_bogus_and_accepts_modern_css() {
        assert!(eval_css_supports_pair("display", "grid"));
        assert!(eval_css_supports_pair("display", "flex"));
        assert!(!eval_css_supports_pair("display", "nonsense"));
        assert!(!eval_css_supports_pair("not-a-real-prop", "bogus-xyz"));
        assert!(eval_css_supports_pair("--custom", "anything 123"));
        assert!(eval_css_supports_pair("color", "oklch(0.7 0.15 180)"));
        assert!(!eval_css_supports_pair("color", "bogus-color-xyz"));
        assert!(eval_css_supports_condition("display: grid"));
        assert!(!eval_css_supports_condition("not-a-real-prop: bogus-xyz"));
        assert!(eval_css_supports_condition(
            "(display: grid) and (not (display: nonsense))"
        ));
        assert!(eval_css_supports_condition("selector(:has(*))"));
        assert!(eval_css_supports_condition("selector(:is(div, span))"));
        assert!(!eval_css_supports_condition("selector(:::bad)"));
        assert!(!eval_css_supports_condition("selector(div, span)"));
        assert!(!eval_css_supports_condition(
            "(display: grid) and (display: flex) or (display: block)"
        ));
        // Non-ASCII UTF-8 inputs must never panic on byte-index slicing.
        assert!(!eval_css_supports_condition("a中"));
        assert!(!eval_css_supports_condition("a中文中文"));
        assert!(!eval_css_supports_condition("日本語テスト文字列"));
        assert!(eval_css_supports_pair("--日本語", "值!"));
        // Quoted `!` and valid `!important` handling.
        assert!(eval_css_supports_pair("content", "\"hello!\""));
        assert!(eval_css_supports_pair("--msg", "\"ok!\""));
        assert!(eval_css_supports_pair("display", "grid !important"));
        assert!(!eval_css_supports_pair("display", "grid !bogus"));
    }
}
