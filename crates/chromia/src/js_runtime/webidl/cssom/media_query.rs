//! Native V8 W3C CSSOM View `MediaQueryList`, `MediaQueryListEvent`,
//! `window.matchMedia(query)`, and Rust Media Queries Level 5 evaluator.
//!
//! - `MediaQueryList` inherits native `EventTarget` (`InterfaceId::EventTarget`),
//!   evaluates media features directly from `StealthState.profile` in `OpState`,
//!   and stores `onchange` in a `v8::Private` slot (zero `v8::Global` cycles).
//! - `MediaQueryListEvent` inherits native `Event` (`InterfaceId::Event`) and
//!   uses exception-preserving dictionary readers for `EventInit` + `media`/`matches`.

use crate::css_parser::MAX_NESTING;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, delete_private, get_private, get_prop, require_construct_call, set_private,
    throw_type_error, to_rust_string, try_get_opt_bool, try_get_opt_string, v8_str,
};
use crate::js_runtime::webidl::events::{EventExtra, EventState, current_timestamp};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{JsRuntime, v8};
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_MQL_ONCHANGE: &str = "__bo_mql_onchange__";
const PRIV_MQLE_MEDIA: &str = "__bo_mqle_media__";
const PRIV_MQLE_MATCHES: &str = "__bo_mqle_matches__";

/// Media environment snapshot used by both `window.matchMedia()` and CSS
/// `@media` / `<style media="...">` cascade evaluation.
pub(crate) struct MediaEnv {
    inner_width: f64,
    inner_height: f64,
    screen_width: f64,
    screen_height: f64,
    color_bits: f64,
    device_pixel_ratio: f64,
    prefers_color_scheme: String,
    pointer_type: String,
    hover_capability: String,
    color_gamut: String,
}

impl MediaEnv {
    /// Construct a [`MediaEnv`] from an optional [`crate::stealth::StealthProfile`].
    pub(crate) fn from_profile(profile: Option<&crate::stealth::StealthProfile>) -> Self {
        let mut env = Self {
            inner_width: 1920.0,
            inner_height: 1080.0,
            screen_width: 1920.0,
            screen_height: 1080.0,
            color_bits: 8.0,
            device_pixel_ratio: 1.0,
            prefers_color_scheme: "light".to_string(),
            pointer_type: "fine".to_string(),
            hover_capability: "hover".to_string(),
            color_gamut: "srgb".to_string(),
        };
        if let Some(p) = profile {
            if p.inner_width > 0 {
                env.inner_width = p.inner_width as f64;
            }
            if p.inner_height > 0 {
                env.inner_height = p.inner_height as f64;
            }
            if p.screen_width > 0 {
                env.screen_width = p.screen_width as f64;
            } else {
                env.screen_width = env.inner_width;
            }
            if p.screen_height > 0 {
                env.screen_height = p.screen_height as f64;
            } else {
                env.screen_height = env.inner_height;
            }
            if p.screen_color_depth >= 3 {
                env.color_bits = (p.screen_color_depth / 3) as f64;
            }
            if p.device_pixel_ratio > 0.0 && p.device_pixel_ratio.is_finite() {
                env.device_pixel_ratio = p.device_pixel_ratio;
            }
            if !p.prefers_color_scheme.is_empty() {
                env.prefers_color_scheme = p.prefers_color_scheme.to_ascii_lowercase();
            }
            if !p.pointer_type.is_empty() {
                env.pointer_type = p.pointer_type.to_ascii_lowercase();
            }
            if !p.hover_capability.is_empty() {
                env.hover_capability = p.hover_capability.to_ascii_lowercase();
            }
            if !p.color_gamut.is_empty() {
                env.color_gamut = p.color_gamut.to_ascii_lowercase();
            }
        }
        env
    }

    /// Read the active [`MediaEnv`] directly from an already-borrowed `OpState`.
    pub(crate) fn from_op_state(op_state: &deno_core::OpState) -> Self {
        let profile = op_state
            .try_borrow::<StealthState>()
            .and_then(|s| s.profile.as_ref())
            .or_else(|| {
                op_state
                    .try_borrow::<DomState>()
                    .and_then(|d| d.stealth_profile.as_ref())
            });
        Self::from_profile(profile)
    }

    pub(crate) fn from_scope(scope: &mut v8::PinScope) -> Self {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        Self::from_op_state(&op_state)
    }

    /// Deterministic FNV-1a cache signature covering every media feature value
    /// so per-document `@media` rule caches invalidate if profile/viewport
    /// settings change.
    pub(crate) fn cache_key(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mix = |h: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *h ^= u64::from(b);
                *h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        mix(&mut h, &self.inner_width.to_bits().to_le_bytes());
        mix(&mut h, &self.inner_height.to_bits().to_le_bytes());
        mix(&mut h, &self.screen_width.to_bits().to_le_bytes());
        mix(&mut h, &self.screen_height.to_bits().to_le_bytes());
        mix(&mut h, &self.color_bits.to_bits().to_le_bytes());
        mix(&mut h, &self.device_pixel_ratio.to_bits().to_le_bytes());
        mix(&mut h, self.prefers_color_scheme.as_bytes());
        mix(&mut h, &[0xff]);
        mix(&mut h, self.pointer_type.as_bytes());
        mix(&mut h, &[0xff]);
        mix(&mut h, self.hover_capability.as_bytes());
        mix(&mut h, &[0xff]);
        mix(&mut h, self.color_gamut.as_bytes());
        h
    }

    fn enum_feature(&self, name: &str) -> Option<&str> {
        match name {
            "prefers-color-scheme" => Some(self.prefers_color_scheme.as_str()),
            "prefers-reduced-motion"
            | "prefers-reduced-data"
            | "prefers-reduced-transparency"
            | "prefers-contrast" => Some("no-preference"),
            "inverted-colors" | "forced-colors" => Some("none"),
            "pointer" | "any-pointer" => Some(self.pointer_type.as_str()),
            "hover" | "any-hover" => Some(self.hover_capability.as_str()),
            "display-mode" => Some("browser"),
            "update" => Some("fast"),
            "overflow-block" | "overflow-inline" => Some("scroll"),
            "scripting" => Some("enabled"),
            "scan" => Some("progressive"),
            "grid" => Some("0"),
            "color-gamut" => Some(self.color_gamut.as_str()),
            "dynamic-range" | "video-dynamic-range" => Some("standard"),
            "orientation" => {
                if self.inner_width >= self.inner_height {
                    Some("landscape")
                } else {
                    Some("portrait")
                }
            }
            _ => None,
        }
    }

    fn numeric_feature(&self, name: &str) -> Option<f64> {
        match name {
            "width" => Some(self.inner_width),
            "height" => Some(self.inner_height),
            "device-width" => Some(self.screen_width),
            "device-height" => Some(self.screen_height),
            "color" => Some(self.color_bits),
            "monochrome" | "color-index" => Some(0.0),
            "resolution" | "device-pixel-ratio" | "-webkit-device-pixel-ratio" => {
                Some(self.device_pixel_ratio)
            }
            "aspect-ratio" => {
                if self.inner_height > 0.0 {
                    Some(self.inner_width / self.inner_height)
                } else {
                    Some(16.0 / 9.0)
                }
            }
            "device-aspect-ratio" => {
                if self.screen_height > 0.0 {
                    Some(self.screen_width / self.screen_height)
                } else {
                    Some(16.0 / 9.0)
                }
            }
            _ => None,
        }
    }
}

fn parse_media_number(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if let Some(n) = s.strip_suffix("dppx") {
        return n.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    }
    if let Some(n) = s.strip_suffix("dpi") {
        return n
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v / 96.0);
    }
    if let Some(n) = s.strip_suffix("dpcm") {
        return n
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v / (96.0 / 2.54));
    }
    if let Some(n) = s.strip_suffix("px") {
        return n.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    }
    if let Some(n) = s.strip_suffix("rem").or_else(|| s.strip_suffix("em")) {
        return n
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(|v| v * 16.0);
    }
    if let Some(n) = s.strip_suffix('x') {
        return n.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    }
    if let Some(slash) = s.find('/') {
        let a = s[..slash].trim().parse::<f64>().ok()?;
        let b = s[slash + 1..].trim().parse::<f64>().ok()?;
        if b > 0.0 && a.is_finite() && b.is_finite() {
            return Some(a / b);
        }
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn color_gamut_rank(gamut: &str) -> Option<u8> {
    match gamut {
        "srgb" => Some(1),
        "p3" => Some(2),
        "rec2020" => Some(3),
        _ => None,
    }
}

fn eval_range_predicate(env: &MediaEnv, feat: &str) -> Option<bool> {
    for (op, kind) in [(">=", 0u8), ("<=", 1), (">", 2), ("<", 3), ("=", 4)] {
        if let Some(pos) = feat.find(op) {
            let lhs = feat[..pos].trim();
            let rhs = feat[pos + op.len()..].trim();
            if let (Some(actual), Some(target)) =
                (env.numeric_feature(lhs), parse_media_number(rhs))
            {
                return Some(match kind {
                    0 => actual >= target,
                    1 => actual <= target,
                    2 => actual > target,
                    3 => actual < target,
                    _ => (actual - target).abs() < 1e-6,
                });
            }
            if let (Some(target), Some(actual)) =
                (parse_media_number(lhs), env.numeric_feature(rhs))
            {
                return Some(match kind {
                    0 => target >= actual,
                    1 => target <= actual,
                    2 => target > actual,
                    3 => target < actual,
                    _ => (target - actual).abs() < 1e-6,
                });
            }
            return Some(false);
        }
    }
    None
}

fn eval_single_feature(env: &MediaEnv, raw: &str) -> bool {
    let feat = raw.trim();
    if feat.is_empty() {
        return false;
    }
    if !feat.contains(':') {
        if let Some(r) = eval_range_predicate(env, feat) {
            return r;
        }
        if let Some(num) = env.numeric_feature(feat) {
            return num > 0.0;
        }
        if let Some(val) = env.enum_feature(feat) {
            return val != "none" && val != "no-preference" && val != "0";
        }
        return false;
    }

    let Some(colon) = feat.find(':') else {
        return false;
    };
    let mut name = feat[..colon].trim();
    let value_str = feat[colon + 1..].trim();

    let cmp = if let Some(rest) = name.strip_prefix("min-") {
        name = rest;
        "min"
    } else if let Some(rest) = name.strip_prefix("max-") {
        name = rest;
        "max"
    } else if let Some(rest) = name.strip_prefix("-webkit-min-") {
        name = rest;
        "min"
    } else if let Some(rest) = name.strip_prefix("-webkit-max-") {
        name = rest;
        "max"
    } else {
        "eq"
    };

    if let Some(num) = env.numeric_feature(name) {
        let Some(target) = parse_media_number(value_str) else {
            return false;
        };
        return match cmp {
            "min" => num >= target,
            "max" => num <= target,
            _ => (num - target).abs() < 1e-6,
        };
    }
    if name == "color-gamut" {
        if cmp != "eq" {
            return false;
        }
        return match (
            color_gamut_rank(env.color_gamut.as_str()),
            color_gamut_rank(value_str),
        ) {
            (Some(actual), Some(required)) => actual >= required,
            _ => false,
        };
    }
    if let Some(enum_val) = env.enum_feature(name) {
        return enum_val == value_str;
    }
    false
}

fn split_and_clauses(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut start = 0usize;
    let mut depth = 0u32;
    let mut i = 0usize;
    while i < len {
        match bytes[i] {
            b'(' => depth = depth.saturating_add(1),
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0
                && i >= 1
                && i + 4 <= len
                && bytes[i - 1].is_ascii_whitespace()
                && bytes[i..i + 3].eq_ignore_ascii_case(b"and")
                && bytes[i + 3].is_ascii_whitespace() =>
            {
                parts.push(&input[start..i - 1]);
                start = i + 4;
                i += 4;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&input[start..]);
    parts
}

fn has_balanced_outer_parens(s: &str) -> bool {
    if !(s.starts_with('(') && s.ends_with(')') && s.len() >= 2) {
        return false;
    }
    let mut depth = 0u32;
    let bytes = s.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => depth = depth.saturating_add(1),
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 && i + 1 < bytes.len() {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

/// Evaluate `raw`, in lower case, that lies inside of `nesting` others.
fn eval_single_query(env: &MediaEnv, raw: &str, nesting: usize) -> bool {
    let q = raw.trim();
    if q.is_empty() || q == "all" || q == "screen" {
        return true;
    }
    if nesting > MAX_NESTING {
        return false;
    }
    let stripped = q.strip_prefix("only ").map(str::trim).unwrap_or(q);
    if let Some(rest) = stripped.strip_prefix("not ") {
        return !eval_single_query(env, rest, nesting + 1);
    }
    split_and_clauses(stripped).into_iter().all(|tok| {
        let mut t = tok.trim();
        if t == "screen" || t == "all" {
            return true;
        }
        if t == "print" || t == "speech" {
            return false;
        }
        if let Some(rest) = t.strip_prefix("not ") {
            return !eval_single_query(env, rest, nesting + 1);
        }
        if has_balanced_outer_parens(t) {
            t = t[1..t.len() - 1].trim();
            if t.contains('(') {
                return eval_single_query(env, t, nesting + 1);
            }
        }
        eval_single_feature(env, t)
    })
}

fn eval_media_query(env: &MediaEnv, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let query = trimmed.to_ascii_lowercase();
    query.split(',').any(|alt| eval_single_query(env, alt, 0))
}

/// Evaluate a CSS Media Query list against `env` (used by `@media` and
/// `<style media="...">` cascade evaluation).
pub(crate) fn eval_media_query_with_env(env: &MediaEnv, query: &str) -> bool {
    eval_media_query(env, query)
}

// ---------------------------------------------------------------------------
// MediaQueryList
// ---------------------------------------------------------------------------

struct MediaQueryListState {
    media: String,
    matches: bool,
}

fn require_mql_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<MediaQueryListState>>> {
    match WebIdlStore::clone_rc::<MediaQueryListState>(
        scope,
        this.into(),
        InterfaceId::MediaQueryList,
    ) {
        Some(rc) => Some(rc),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn mql_get_media<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_mql_rc(scope, args.this()) else {
        return;
    };
    let s = rc.borrow().media.clone();
    if let Some(vs) = v8_str(scope, &s) {
        rv.set(vs.into());
    }
}

fn mql_get_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_mql_rc(scope, args.this()) else {
        return;
    };
    rv.set_bool(rc.borrow().matches);
}

fn mql_get_onchange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_mql_rc(scope, this).is_none() {
        return;
    }
    match get_private(scope, this, PRIV_MQL_ONCHANGE) {
        Some(v) if v.is_object() => rv.set(v),
        _ => rv.set_null(),
    }
}

fn mql_set_onchange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_mql_rc(scope, this).is_none() {
        return;
    }
    let val = args.get(0);
    if val.is_object() {
        set_private(scope, this, PRIV_MQL_ONCHANGE, val);
    } else {
        delete_private(scope, this, PRIV_MQL_ONCHANGE);
    }
}

fn delegate_mql_listener(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    cb_val: v8::Local<v8::Value>,
    method: &str,
) {
    if cb_val.is_null() || cb_val.is_undefined() {
        return;
    }
    let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::EventTarget) else {
        return;
    };
    let Some(fn_val) = get_prop(scope, proto, method) else {
        return;
    };
    let Ok(et_fn) = v8::Local::<v8::Function>::try_from(fn_val) else {
        return;
    };
    let Some(change_str) = v8_str(scope, "change") else {
        return;
    };
    let _ = et_fn.call(scope, this.into(), &[change_str.into(), cb_val]);
}

fn mql_add_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_mql_rc(scope, this).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'addListener' on 'MediaQueryList': 1 argument required, but only 0 present.",
        );
        return;
    }
    delegate_mql_listener(scope, this, args.get(0), "addEventListener");
}

fn mql_remove_listener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_mql_rc(scope, this).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'removeListener' on 'MediaQueryList': 1 argument required, but only 0 present.",
        );
        return;
    }
    delegate_mql_listener(scope, this, args.get(0), "removeEventListener");
}

// ---------------------------------------------------------------------------
// MediaQueryListEvent
// ---------------------------------------------------------------------------

fn mqle_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "MediaQueryListEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'MediaQueryListEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(event_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };

    let mut bubbles = false;
    let mut cancelable = false;
    let mut composed = false;
    let mut media = String::new();
    let mut matches = false;

    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to construct 'MediaQueryListEvent': The provided value is not of type 'MediaQueryListEventInit'.",
            );
            return;
        };
        let Ok(b) = try_get_opt_bool(scope, dict, "bubbles") else {
            return;
        };
        bubbles = b.unwrap_or(false);
        let Ok(c) = try_get_opt_bool(scope, dict, "cancelable") else {
            return;
        };
        cancelable = c.unwrap_or(false);
        let Ok(cmp) = try_get_opt_bool(scope, dict, "composed") else {
            return;
        };
        composed = cmp.unwrap_or(false);
        let Ok(m) = try_get_opt_string(scope, dict, "media") else {
            return;
        };
        if let Some(ms) = m {
            media = ms;
        }
        let Ok(mt) = try_get_opt_bool(scope, dict, "matches") else {
            return;
        };
        matches = mt.unwrap_or(false);
    }

    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        event_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::Base,
    )));
    let this = args.this();
    if let Some(ms) = v8_str(scope, &media) {
        set_private(scope, this, PRIV_MQLE_MEDIA, ms.into());
    }
    let mt_v = v8::Boolean::new(scope, matches);
    set_private(scope, this, PRIV_MQLE_MATCHES, mt_v.into());
    WebIdlStore::wrap(scope, this, InterfaceId::MediaQueryListEvent, state);
}

fn mqle_get_media<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::MediaQueryListEvent) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if let Some(v) = get_private(scope, this, PRIV_MQLE_MEDIA)
        && !v.is_undefined()
    {
        rv.set(v);
        return;
    }
    if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

fn mqle_get_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::MediaQueryListEvent) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let matched = get_private(scope, this, PRIV_MQLE_MATCHES)
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    rv.set_bool(matched);
}

/// Native `window.matchMedia(query)` callback (length 1).
pub(super) fn match_media_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'matchMedia' on 'Window': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(query) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let env = MediaEnv::from_scope(scope);
    let matches = eval_media_query(&env, &query);
    let state = Rc::new(RefCell::new(MediaQueryListState {
        media: query,
        matches,
    }));
    if let Some(mql) = WebIdlStore::new_instance(scope, InterfaceId::MediaQueryList, state) {
        rv.set(mql.into());
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaQueryList)
        .inherit(InterfaceId::EventTarget)
        .getter("media", mql_get_media)
        .getter("matches", mql_get_matches)
        .getter_setter("onchange", mql_get_onchange, mql_set_onchange)
        .method("addListener", mql_add_listener, 1)
        .method("removeListener", mql_remove_listener, 1)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::MediaQueryListEvent, mqle_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("media", mqle_get_media)
        .getter("matches", mqle_get_matches)
        .finish();
}

#[cfg(test)]
#[path = "media_query_tests.rs"]
mod tests;
