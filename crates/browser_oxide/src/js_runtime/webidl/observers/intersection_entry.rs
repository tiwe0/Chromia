//! Native V8 W3C `IntersectionObserverEntry` interface (non-constructable)
//! and W3C Intersection Observer §2.2 margin/threshold parsers.
//!
//! All JS object references (`target`, `rootBounds`, `boundingClientRect`,
//! `intersectionRect`) live in `v8::Private` slots on the JS wrapper (zero
//! `v8::Global` strong roots).

use super::{dict_get, dict_opt_bool, new_dom_rect_readonly, read_rect_from_target};
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_range_error, throw_type_error, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_IOE_TARGET: &str = "__bo_ioe_target__";
const PRIV_IOE_ROOT_BOUNDS: &str = "__bo_ioe_root_bounds__";
const PRIV_IOE_BOUNDING_RECT: &str = "__bo_ioe_bounding_rect__";
const PRIV_IOE_INTERSECTION_RECT: &str = "__bo_ioe_intersection_rect__";

struct IntersectionObserverEntryData {
    time: f64,
    is_intersecting: bool,
    is_visible: bool,
    intersection_ratio: f64,
}

fn ioe_require_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<IntersectionObserverEntryData>>> {
    match WebIdlStore::clone_rc::<IntersectionObserverEntryData>(
        scope,
        this.into(),
        InterfaceId::IntersectionObserverEntry,
    ) {
        Some(rc) => Some(rc),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn ioe_get_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = ioe_require_rc(scope, args.this()) else {
        return;
    };
    let v = rc.borrow().time;
    rv.set(v8::Number::new(scope, v).into());
}

fn ioe_get_is_intersecting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = ioe_require_rc(scope, args.this()) else {
        return;
    };
    let v = rc.borrow().is_intersecting;
    rv.set(v8::Boolean::new(scope, v).into());
}

fn ioe_get_is_visible<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = ioe_require_rc(scope, args.this()) else {
        return;
    };
    let v = rc.borrow().is_visible;
    rv.set(v8::Boolean::new(scope, v).into());
}

fn ioe_get_intersection_ratio<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = ioe_require_rc(scope, args.this()) else {
        return;
    };
    let v = rc.borrow().intersection_ratio;
    rv.set(v8::Number::new(scope, v).into());
}

fn ioe_get_private<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    key: &str,
) {
    let this = args.this();
    if ioe_require_rc(scope, this).is_none() {
        return;
    }
    match get_private(scope, this, key) {
        Some(v) if !v.is_undefined() => rv.set(v),
        _ => rv.set(v8::null(scope).into()),
    }
}

fn ioe_get_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    ioe_get_private(scope, args, rv, PRIV_IOE_TARGET);
}

fn ioe_get_root_bounds<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    ioe_get_private(scope, args, rv, PRIV_IOE_ROOT_BOUNDS);
}

fn ioe_get_bounding_client_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    ioe_get_private(scope, args, rv, PRIV_IOE_BOUNDING_RECT);
}

fn ioe_get_intersection_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    ioe_get_private(scope, args, rv, PRIV_IOE_INTERSECTION_RECT);
}

/// Construct a genuine native `IntersectionObserverEntry` with native
/// `DOMRectReadOnly` rects (call with ZERO `RefCell` borrows held).
pub(super) fn build_intersection_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<v8::Object>,
    root_bounds: v8::Local<v8::Value>,
    now_ms: f64,
    track_visibility: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let (x, y, w, h) = read_rect_from_target(scope, target);
    let bounding = new_dom_rect_readonly(scope, x, y, w, h)?;
    let intersection = new_dom_rect_readonly(scope, x, y, w, h)?;

    let entry = WebIdlStore::new_instance(
        scope,
        InterfaceId::IntersectionObserverEntry,
        Rc::new(RefCell::new(IntersectionObserverEntryData {
            time: now_ms,
            is_intersecting: true,
            is_visible: track_visibility,
            intersection_ratio: 1.0,
        })),
    )?;
    set_private(scope, entry, PRIV_IOE_TARGET, target.into());
    set_private(scope, entry, PRIV_IOE_ROOT_BOUNDS, root_bounds);
    set_private(scope, entry, PRIV_IOE_BOUNDING_RECT, bounding.into());
    set_private(
        scope,
        entry,
        PRIV_IOE_INTERSECTION_RECT,
        intersection.into(),
    );
    Some(entry)
}

fn parse_margin_token(tok: &str) -> Option<String> {
    let (num_part, unit) = if let Some(n) = tok.strip_suffix("px") {
        (n, "px")
    } else if let Some(n) = tok.strip_suffix('%') {
        (n, "%")
    } else {
        return None;
    };
    if num_part.is_empty() {
        return None;
    }
    let val = num_part.parse::<f64>().ok()?;
    if !val.is_finite() {
        return None;
    }
    let clean = if val == 0.0 { 0.0 } else { val };
    if clean.fract() == 0.0 {
        Some(format!("{}{unit}", clean as i64))
    } else {
        Some(format!("{clean}{unit}"))
    }
}

/// Normalize a CSS `rootMargin` / `scrollMargin` string (1–4 `px` or `%`
/// tokens) into its canonical 4-component Chrome form.
pub(super) fn normalize_margin(raw: &str) -> Result<String, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok("0px 0px 0px 0px".to_string());
    }
    let tokens: Vec<&str> = trimmed.split_ascii_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 4 {
        return Err(());
    }
    let mut parsed = Vec::with_capacity(tokens.len());
    for tok in tokens {
        parsed.push(parse_margin_token(tok).ok_or(())?);
    }
    let expanded = match parsed.len() {
        1 => [&parsed[0], &parsed[0], &parsed[0], &parsed[0]],
        2 => [&parsed[0], &parsed[1], &parsed[0], &parsed[1]],
        3 => [&parsed[0], &parsed[1], &parsed[2], &parsed[1]],
        _ => [&parsed[0], &parsed[1], &parsed[2], &parsed[3]],
    };
    Ok(format!(
        "{} {} {} {}",
        expanded[0], expanded[1], expanded[2], expanded[3]
    ))
}

fn push_checked_threshold(scope: &mut v8::PinScope, out: &mut Vec<f64>, n: f64) -> bool {
    if !n.is_finite() || !(0.0..=1.0).contains(&n) {
        throw_range_error(
            scope,
            "Failed to construct 'IntersectionObserver': Thresholds must be in the range [0.0, 1.0].",
        );
        return false;
    }
    out.push(if n == 0.0 { 0.0 } else { n });
    true
}

/// Parse & validate `IntersectionObserverInit.threshold` (single number or
/// iterable of numbers in `[0.0, 1.0]`, sorted ascending, defaulting to `[0]`).
///
/// Propagates any JS exception thrown by `ToNumber` (e.g. `Symbol`, `BigInt`,
/// throwing `valueOf()`) or custom iterators untouched instead of overwriting
/// it with `RangeError`.
pub(super) fn parse_thresholds(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Vec<f64>> {
    if val.is_undefined() {
        return Some(vec![0.0]);
    }
    let mut out = Vec::new();
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(val) {
        for i in 0..arr.length() {
            let item = arr.get_index(scope, i)?;
            let n = item.number_value(scope)?;
            if !push_checked_threshold(scope, &mut out, n) {
                return None;
            }
        }
    } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
        let sym_iter = v8::Symbol::get_iterator(scope);
        let iter_fn_val = obj.get(scope, sym_iter.into())?;
        if !iter_fn_val.is_undefined() && !iter_fn_val.is_null() {
            let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_fn_val) else {
                throw_type_error(
                    scope,
                    "Failed to construct 'IntersectionObserver': Failed to read the 'threshold' property from 'IntersectionObserverInit': The object must have a callable @@iterator property.",
                );
                return None;
            };
            let iter = iter_fn.call(scope, obj.into(), &[])?;
            let Ok(iter_o) = v8::Local::<v8::Object>::try_from(iter) else {
                throw_type_error(
                    scope,
                    "Failed to construct 'IntersectionObserver': Result of the Symbol.iterator method is not an object.",
                );
                return None;
            };
            let next_val = dict_get(scope, iter_o, "next").ok()?;
            let Some(Ok(next_fn)) = next_val.map(v8::Local::<v8::Function>::try_from) else {
                throw_type_error(
                    scope,
                    "Failed to construct 'IntersectionObserver': Iterator 'next' property is not callable.",
                );
                return None;
            };
            for _ in 0..4096 {
                let step = next_fn.call(scope, iter_o.into(), &[])?;
                let Ok(step_o) = v8::Local::<v8::Object>::try_from(step) else {
                    throw_type_error(
                        scope,
                        "Failed to construct 'IntersectionObserver': Iterator result is not an object.",
                    );
                    return None;
                };
                if dict_opt_bool(scope, step_o, "done").ok()?.unwrap_or(false) {
                    break;
                }
                let v = dict_get(scope, step_o, "value")
                    .ok()?
                    .unwrap_or_else(|| v8::undefined(scope).into());
                let n = v.number_value(scope)?;
                if !push_checked_threshold(scope, &mut out, n) {
                    return None;
                }
            }
        } else {
            let n = val.number_value(scope)?;
            if !push_checked_threshold(scope, &mut out, n) {
                return None;
            }
        }
    } else {
        // Primitives including numbers, strings, booleans, null, Symbol, BigInt:
        // `number_value(scope)?` throws `TypeError` for Symbol/BigInt and returns `None`.
        let n = val.number_value(scope)?;
        if !push_checked_threshold(scope, &mut out, n) {
            return None;
        }
    }

    if out.is_empty() {
        out.push(0.0);
    } else {
        out.sort_by(f64::total_cmp);
    }
    Some(out)
}

/// Register the non-constructable `IntersectionObserverEntry` interface.
pub(super) fn install_intersection_entry(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IntersectionObserverEntry)
        .getter("time", ioe_get_time)
        .getter("rootBounds", ioe_get_root_bounds)
        .getter("boundingClientRect", ioe_get_bounding_client_rect)
        .getter("intersectionRect", ioe_get_intersection_rect)
        .getter("isIntersecting", ioe_get_is_intersecting)
        .getter("isVisible", ioe_get_is_visible)
        .getter("intersectionRatio", ioe_get_intersection_ratio)
        .getter("target", ioe_get_target)
        .finish();
}
