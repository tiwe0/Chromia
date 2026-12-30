//! Bounded, zero-dependency Thompson NFA regular expression matcher for URL
//! filtering and response capture rules.
//!
//! Runs in guaranteed linear time $O(S \cdot N)$ in input length $N$ and state
//! count $S \le 256$ (100% immune to ReDoS catastrophic backtracking, zero
//! external crates, zero `unsafe`). Supports the full practical URL regex
//! subset: `^`, `$`, `.`, `*`, `+`, `?`, `{m,n}`, `|`, `(...)` / `(?:...)`,
//! `[a-z0-9._-]`, `[^...]`, `\d`, `\w`, `\s`, `\D`, `\W`, `\S`, escaped
//! literals, and leading `(?i)` case-insensitive flag.

/// Maximum accepted regex pattern length in bytes.
pub(crate) const MAX_REGEX_PATTERN_LEN: usize = 512;
/// Hard ceiling on compiled NFA states to bound per-character work.
const MAX_NFA_STATES: usize = 256;
/// Maximum bounded repetition count `{m,n}` to prevent state blowup.
const MAX_REPEAT_COUNT: usize = 32;
/// Maximum parenthesized group nesting depth to prevent stack overflow.
const MAX_GROUP_DEPTH: usize = 32;

#[derive(Debug, Clone)]
enum ClassItem {
    Range(char, char),
    Digit,
    NotDigit,
    Word,
    NotWord,
    Space,
    NotSpace,
}

impl ClassItem {
    fn matches(&self, ch: char, case_insensitive: bool) -> bool {
        match *self {
            Self::Range(lo, hi) => {
                (ch >= lo && ch <= hi)
                    || (case_insensitive
                        && ((ch.to_ascii_lowercase() >= lo && ch.to_ascii_lowercase() <= hi)
                            || (ch.to_ascii_uppercase() >= lo && ch.to_ascii_uppercase() <= hi)))
            }
            Self::Digit => ch.is_ascii_digit(),
            Self::NotDigit => !ch.is_ascii_digit(),
            Self::Word => ch.is_ascii_alphanumeric() || ch == '_',
            Self::NotWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
            Self::Space => ch.is_whitespace(),
            Self::NotSpace => !ch.is_whitespace(),
        }
    }
}

enum ClassAtom {
    Char(char),
    Shorthand(ClassItem),
}

#[derive(Debug, Clone)]
enum CharMatcher {
    Any,
    Literal(char),
    Digit,
    Word,
    Space,
    NotDigit,
    NotWord,
    NotSpace,
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
}

impl CharMatcher {
    fn matches(&self, ch: char, case_insensitive: bool) -> bool {
        let eq = |a: char, b: char| {
            if case_insensitive {
                a.eq_ignore_ascii_case(&b)
            } else {
                a == b
            }
        };
        match self {
            Self::Any => ch != '\n',
            Self::Literal(c) => eq(ch, *c),
            Self::Digit => ch.is_ascii_digit(),
            Self::Word => ch.is_ascii_alphanumeric() || ch == '_',
            Self::Space => ch.is_whitespace(),
            Self::NotDigit => !ch.is_ascii_digit(),
            Self::NotWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
            Self::NotSpace => !ch.is_whitespace(),
            Self::Class { negated, items } => {
                let hit = items.iter().any(|item| item.matches(ch, case_insensitive));
                if *negated { !hit } else { hit }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Inst {
    Match,
    Char(CharMatcher, usize),
    Split(usize, usize),
    Jump(usize),
    StartAnchor(usize),
    EndAnchor(usize),
}

/// Compiled linear-time Thompson NFA URL regex.
#[derive(Debug, Clone)]
pub(crate) struct CompiledRegex {
    insts: Vec<Inst>,
    start: usize,
    case_insensitive: bool,
    anchored_start: bool,
}

impl CompiledRegex {
    /// Compile a bounded URL regex pattern into a Thompson NFA.
    pub(crate) fn compile(pattern: &str) -> Result<Self, String> {
        if pattern.len() > MAX_REGEX_PATTERN_LEN {
            return Err(format!(
                "regex pattern exceeds {MAX_REGEX_PATTERN_LEN} bytes"
            ));
        }
        let (case_insensitive, body) = match pattern.strip_prefix("(?i)") {
            Some(rest) => (true, rest),
            None => (false, pattern),
        };
        let chars: Vec<char> = body.chars().collect();
        let mut parser = Parser {
            chars: &chars,
            pos: 0,
            insts: Vec::new(),
            group_depth: 0,
        };
        let frag = parser.parse_alt()?;
        if parser.pos < chars.len() {
            return Err(format!(
                "unexpected token '{}' at byte offset {}",
                chars[parser.pos], parser.pos
            ));
        }
        let match_id = parser.push(Inst::Match)?;
        parser.patch(frag.outs, match_id);
        let anchored_start = matches!(parser.insts.get(frag.start), Some(Inst::StartAnchor(_)));
        Ok(Self {
            insts: parser.insts,
            start: frag.start,
            case_insensitive,
            anchored_start,
        })
    }

    /// Return `true` if the regex matches anywhere inside `haystack` (honoring
    /// `^` and `$` anchors). Runs strictly in $O(\text{states} \cdot \text{len})$
    /// via a single left-to-right Thompson NFA pass.
    pub(crate) fn is_match(&self, haystack: &str) -> bool {
        let chars: Vec<char> = haystack.chars().collect();
        let n_states = self.insts.len();
        let mut current = vec![false; n_states];
        let mut next = vec![false; n_states];
        let mut stack = Vec::with_capacity(n_states);

        self.add_state(self.start, 0, chars.len(), &mut current, &mut stack);
        if self.has_match(&current) {
            return true;
        }

        for (pos, &ch) in chars.iter().enumerate() {
            let pos_after = pos + 1;
            next.fill(false);
            let mut any = false;
            for (i, &active) in current.iter().enumerate() {
                if !active {
                    continue;
                }
                if let Inst::Char(ref matcher, target) = self.insts[i]
                    && matcher.matches(ch, self.case_insensitive)
                {
                    self.add_state(target, pos_after, chars.len(), &mut next, &mut stack);
                    any = true;
                }
            }
            if !self.anchored_start {
                self.add_state(self.start, pos_after, chars.len(), &mut next, &mut stack);
                any = true;
            }
            if self.has_match(&next) {
                return true;
            }
            if !any {
                break;
            }
            std::mem::swap(&mut current, &mut next);
        }
        false
    }

    fn has_match(&self, active: &[bool]) -> bool {
        active
            .iter()
            .enumerate()
            .any(|(i, &on)| on && matches!(self.insts[i], Inst::Match))
    }

    fn add_state(
        &self,
        initial: usize,
        pos: usize,
        len: usize,
        visited: &mut [bool],
        stack: &mut Vec<usize>,
    ) {
        stack.clear();
        stack.push(initial);
        while let Some(id) = stack.pop() {
            if visited[id] {
                continue;
            }
            visited[id] = true;
            match self.insts[id] {
                Inst::Jump(t) => stack.push(t),
                Inst::Split(a, b) => {
                    stack.push(b);
                    stack.push(a);
                }
                Inst::StartAnchor(t) => {
                    if pos == 0 {
                        stack.push(t);
                    }
                }
                Inst::EndAnchor(t) => {
                    if pos == len {
                        stack.push(t);
                    }
                }
                Inst::Char(_, _) | Inst::Match => {}
            }
        }
    }
}

#[derive(Clone)]
struct Frag {
    start: usize,
    outs: Vec<PatchSlot>,
}

#[derive(Clone, Copy)]
enum PatchSlot {
    Single(usize),
    SplitRight(usize),
}

struct Parser<'a> {
    chars: &'a [char],
    pos: usize,
    insts: Vec<Inst>,
    group_depth: usize,
}

impl<'a> Parser<'a> {
    fn push(&mut self, inst: Inst) -> Result<usize, String> {
        if self.insts.len() >= MAX_NFA_STATES {
            return Err(format!(
                "regex exceeds complexity limit ({MAX_NFA_STATES} states)"
            ));
        }
        let id = self.insts.len();
        self.insts.push(inst);
        Ok(id)
    }

    fn patch(&mut self, outs: Vec<PatchSlot>, target: usize) {
        for slot in outs {
            match slot {
                PatchSlot::Single(i) => match &mut self.insts[i] {
                    Inst::Char(_, t)
                    | Inst::Jump(t)
                    | Inst::StartAnchor(t)
                    | Inst::EndAnchor(t) => *t = target,
                    _ => {}
                },
                PatchSlot::SplitRight(i) => {
                    if let Inst::Split(_, b) = &mut self.insts[i] {
                        *b = target;
                    }
                }
            }
        }
    }

    fn empty_frag(&mut self) -> Result<Frag, String> {
        let id = self.push(Inst::Jump(0))?;
        Ok(Frag {
            start: id,
            outs: vec![PatchSlot::Single(id)],
        })
    }

    fn parse_alt(&mut self) -> Result<Frag, String> {
        let mut left = self.parse_concat()?;
        while self.peek() == Some('|') {
            self.pos += 1;
            let right = self.parse_concat()?;
            let s = self.push(Inst::Split(left.start, right.start))?;
            let mut outs = left.outs;
            outs.extend(right.outs);
            left = Frag { start: s, outs };
        }
        Ok(left)
    }

    fn parse_concat(&mut self) -> Result<Frag, String> {
        let mut parts: Vec<Frag> = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            parts.push(self.parse_quantified()?);
        }
        let mut iter = parts.into_iter();
        let Some(mut acc) = iter.next() else {
            return self.empty_frag();
        };
        for part in iter {
            self.patch(acc.outs, part.start);
            acc.outs = part.outs;
        }
        Ok(acc)
    }

    fn parse_quantified(&mut self) -> Result<Frag, String> {
        let atom_start_pos = self.pos;
        let frag = self.parse_atom()?;
        let Some(q) = self.peek() else {
            return Ok(frag);
        };
        match q {
            '*' => {
                self.pos += 1;
                self.consume_lazy_qmark();
                let s = self.push(Inst::Split(frag.start, 0))?;
                self.patch(frag.outs, s);
                Ok(Frag {
                    start: s,
                    outs: vec![PatchSlot::SplitRight(s)],
                })
            }
            '+' => {
                self.pos += 1;
                self.consume_lazy_qmark();
                let s = self.push(Inst::Split(frag.start, 0))?;
                self.patch(frag.outs, s);
                Ok(Frag {
                    start: frag.start,
                    outs: vec![PatchSlot::SplitRight(s)],
                })
            }
            '?' => {
                self.pos += 1;
                self.consume_lazy_qmark();
                let s = self.push(Inst::Split(frag.start, 0))?;
                let mut outs = frag.outs;
                outs.push(PatchSlot::SplitRight(s));
                Ok(Frag { start: s, outs })
            }
            '{' => self.parse_counted_repeat(atom_start_pos, frag),
            _ => Ok(frag),
        }
    }

    fn consume_lazy_qmark(&mut self) {
        if self.peek() == Some('?') {
            self.pos += 1;
        }
    }

    fn parse_counted_repeat(&mut self, atom_start: usize, first: Frag) -> Result<Frag, String> {
        let atom_end = self.pos;
        self.pos += 1; // skip '{'
        let min = self.parse_uint()?;
        let max = if self.peek() == Some(',') {
            self.pos += 1;
            if self.peek() == Some('}') {
                None
            } else {
                Some(self.parse_uint()?)
            }
        } else {
            Some(min)
        };
        if self.peek() != Some('}') {
            return Err("unterminated '{m,n}' quantifier".to_string());
        }
        self.pos += 1;
        self.consume_lazy_qmark();
        if min > MAX_REPEAT_COUNT || max.is_some_and(|m| m > MAX_REPEAT_COUNT || m < min) {
            return Err(format!(
                "invalid or oversized quantifier bounds (max {MAX_REPEAT_COUNT})"
            ));
        }
        let after_quant = self.pos;
        let mut pieces: Vec<Frag> = Vec::new();
        if min > 0 {
            pieces.push(first);
            for _ in 1..min {
                pieces.push(self.reparse_atom(atom_start, atom_end)?);
            }
        }
        match max {
            Some(m) => {
                for _ in min..m {
                    let f = self.reparse_atom(atom_start, atom_end)?;
                    let s = self.push(Inst::Split(f.start, 0))?;
                    let mut outs = f.outs;
                    outs.push(PatchSlot::SplitRight(s));
                    pieces.push(Frag { start: s, outs });
                }
            }
            None => {
                let f = self.reparse_atom(atom_start, atom_end)?;
                let s = self.push(Inst::Split(f.start, 0))?;
                self.patch(f.outs, s);
                pieces.push(Frag {
                    start: s,
                    outs: vec![PatchSlot::SplitRight(s)],
                });
            }
        }
        self.pos = after_quant;
        let mut iter = pieces.into_iter();
        let Some(mut acc) = iter.next() else {
            return self.empty_frag();
        };
        for p in iter {
            self.patch(acc.outs, p.start);
            acc.outs = p.outs;
        }
        Ok(acc)
    }

    fn reparse_atom(&mut self, start: usize, end: usize) -> Result<Frag, String> {
        let saved = self.pos;
        self.pos = start;
        let frag = self.parse_atom()?;
        if self.pos != end {
            return Err("internal quantifier replay mismatch".to_string());
        }
        self.pos = saved;
        Ok(frag)
    }

    fn parse_uint(&mut self) -> Result<usize, String> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err("expected integer in quantifier".to_string());
        }
        let s: String = self.chars[start..self.pos].iter().collect();
        s.parse::<usize>()
            .map_err(|_| "quantifier integer overflow".to_string())
    }

    fn parse_atom(&mut self) -> Result<Frag, String> {
        let Some(c) = self.peek() else {
            return Err("unexpected end of regex".to_string());
        };
        match c {
            '(' => {
                if self.group_depth >= MAX_GROUP_DEPTH {
                    return Err(format!(
                        "regex group nesting exceeds limit ({MAX_GROUP_DEPTH})"
                    ));
                }
                self.group_depth += 1;
                let res = (|| {
                    self.pos += 1;
                    if self.peek() == Some('?') {
                        if self.chars.get(self.pos + 1) == Some(&':') {
                            self.pos += 2;
                        } else {
                            return Err("unsupported group modifier '(?...'".to_string());
                        }
                    }
                    let inner = self.parse_alt()?;
                    if self.peek() != Some(')') {
                        return Err("unclosed '(' group".to_string());
                    }
                    self.pos += 1;
                    Ok(inner)
                })();
                self.group_depth -= 1;
                res
            }
            '[' => self.parse_char_class(),
            '^' => {
                self.pos += 1;
                let id = self.push(Inst::StartAnchor(0))?;
                Ok(Frag {
                    start: id,
                    outs: vec![PatchSlot::Single(id)],
                })
            }
            '$' => {
                self.pos += 1;
                let id = self.push(Inst::EndAnchor(0))?;
                Ok(Frag {
                    start: id,
                    outs: vec![PatchSlot::Single(id)],
                })
            }
            '.' => {
                self.pos += 1;
                let id = self.push(Inst::Char(CharMatcher::Any, 0))?;
                Ok(Frag {
                    start: id,
                    outs: vec![PatchSlot::Single(id)],
                })
            }
            '\\' => {
                self.pos += 1;
                let m = self.parse_escape()?;
                let id = self.push(Inst::Char(m, 0))?;
                Ok(Frag {
                    start: id,
                    outs: vec![PatchSlot::Single(id)],
                })
            }
            '*' | '+' | '?' | '{' | ')' | '|' => Err(format!("unexpected metacharacter '{c}'")),
            lit => {
                self.pos += 1;
                let id = self.push(Inst::Char(CharMatcher::Literal(lit), 0))?;
                Ok(Frag {
                    start: id,
                    outs: vec![PatchSlot::Single(id)],
                })
            }
        }
    }

    fn parse_escape(&mut self) -> Result<CharMatcher, String> {
        let Some(esc) = self.peek() else {
            return Err("trailing backslash in regex".to_string());
        };
        self.pos += 1;
        Ok(match esc {
            'd' => CharMatcher::Digit,
            'D' => CharMatcher::NotDigit,
            'w' => CharMatcher::Word,
            'W' => CharMatcher::NotWord,
            's' => CharMatcher::Space,
            'S' => CharMatcher::NotSpace,
            'n' => CharMatcher::Literal('\n'),
            'r' => CharMatcher::Literal('\r'),
            't' => CharMatcher::Literal('\t'),
            other => CharMatcher::Literal(other),
        })
    }

    fn parse_char_class(&mut self) -> Result<Frag, String> {
        self.pos += 1; // skip '['
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == ']' && !items.is_empty() {
                self.pos += 1;
                let id = self.push(Inst::Char(CharMatcher::Class { negated, items }, 0))?;
                return Ok(Frag {
                    start: id,
                    outs: vec![PatchSlot::Single(id)],
                });
            }
            let lo = self.parse_class_atom()?;
            if self.peek() == Some('-') && self.chars.get(self.pos + 1) != Some(&']') {
                self.pos += 1;
                let hi = self.parse_class_atom()?;
                match (lo, hi) {
                    (ClassAtom::Char(a), ClassAtom::Char(b)) => {
                        if a > b {
                            return Err(format!("invalid character range '{a}-{b}'"));
                        }
                        items.push(ClassItem::Range(a, b));
                    }
                    _ => {
                        return Err(
                            "shorthand escape cannot be used in a character range".to_string()
                        );
                    }
                }
            } else {
                match lo {
                    ClassAtom::Char(a) => items.push(ClassItem::Range(a, a)),
                    ClassAtom::Shorthand(item) => items.push(item),
                }
            }
        }
        Err("unclosed '[' character class".to_string())
    }

    fn parse_class_atom(&mut self) -> Result<ClassAtom, String> {
        let Some(c) = self.peek() else {
            return Err("unclosed '[' character class".to_string());
        };
        self.pos += 1;
        if c == '\\' {
            let Some(esc) = self.peek() else {
                return Err("trailing backslash in character class".to_string());
            };
            self.pos += 1;
            Ok(match esc {
                'd' => ClassAtom::Shorthand(ClassItem::Digit),
                'D' => ClassAtom::Shorthand(ClassItem::NotDigit),
                'w' => ClassAtom::Shorthand(ClassItem::Word),
                'W' => ClassAtom::Shorthand(ClassItem::NotWord),
                's' => ClassAtom::Shorthand(ClassItem::Space),
                'S' => ClassAtom::Shorthand(ClassItem::NotSpace),
                'n' => ClassAtom::Char('\n'),
                'r' => ClassAtom::Char('\r'),
                't' => ClassAtom::Char('\t'),
                other => ClassAtom::Char(other),
            })
        } else {
            Ok(ClassAtom::Char(c))
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_url_regex_features_and_rejects_invalid() {
        let re = CompiledRegex::compile(r"^https://api\.example\.com/v[12]/(users|items)/\d{2,4}$")
            .unwrap();
        assert!(re.is_match("https://api.example.com/v2/users/123"));
        assert!(re.is_match("https://api.example.com/v1/items/42"));
        assert!(!re.is_match("https://api.example.com/v3/users/123"));
        assert!(!re.is_match("https://api.example.com/v1/users/1"));

        let ci = CompiledRegex::compile(r"(?i)/graphql\?op=feed").unwrap();
        assert!(ci.is_match("https://site.test/GraphQL?OP=Feed&x=1"));

        assert!(CompiledRegex::compile("(unclosed").is_err());
        assert!(CompiledRegex::compile("[z-a]").is_err());
        assert!(CompiledRegex::compile(&"a".repeat(MAX_REGEX_PATTERN_LEN + 1)).is_err());
    }

    #[test]
    fn catastrophic_backtracking_pattern_finishes_in_linear_time() {
        // Classic ReDoS input that hangs naive backtracking regex engines.
        let re = CompiledRegex::compile(r"^(a+)+$").unwrap();
        let evil = format!("{}!", "a".repeat(64));
        assert!(!re.is_match(&evil));

        // Unanchored worst-case input on a 32 KiB URL must stay strictly O(S*N).
        let unanchored = CompiledRegex::compile(r"a+z").unwrap();
        let big = "a".repeat(32 * 1024);
        let started = std::time::Instant::now();
        assert!(!unanchored.is_match(&big));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "unanchored match took {:?} (expected linear time)",
            started.elapsed()
        );
        assert!(unanchored.is_match(&format!("{big}z")));
    }

    #[test]
    fn supports_shorthand_escapes_in_char_classes_and_guards_depth() {
        let slug = CompiledRegex::compile(r"^/api/[\w-]+/[\d]+$").unwrap();
        assert!(slug.is_match("/api/user_profile-v2/4096"));
        assert!(!slug.is_match("/api/bad/path/4096"));
        assert!(!slug.is_match("/api/user/abc"));

        let no_ws = CompiledRegex::compile(r"^[^\s]+$").unwrap();
        assert!(no_ws.is_match("https://site.test/a?b=1"));
        assert!(!no_ws.is_match("https://site.test/a b"));

        // Shorthand escapes cannot act as range endpoints.
        assert!(CompiledRegex::compile(r"[\d-z]").is_err());
        assert!(CompiledRegex::compile(r"[a-\d]").is_err());
        assert!(CompiledRegex::compile(r"[\w-9]").is_err());

        // Alternation with leading start anchor only anchors the first branch.
        let alt_anchor = CompiledRegex::compile(r"^foo|bar$").unwrap();
        assert!(alt_anchor.is_match("foobar"));
        assert!(alt_anchor.is_match("xxxbar"));
        assert!(!alt_anchor.is_match("xxxfoo"));

        // Excessive parenthesized nesting is rejected cleanly.
        let deep = format!(
            "{}a{}",
            "(".repeat(MAX_GROUP_DEPTH + 1),
            ")".repeat(MAX_GROUP_DEPTH + 1)
        );
        assert!(CompiledRegex::compile(&deep).is_err());
    }
}
