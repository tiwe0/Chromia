//! Shared V8 private-slot accessors, dictionary parsers, modifier-state
//! bitmasks, and WebIDL brand validators for native Wave 5 `Event` subclasses.
//!
//! Every JS-valued or subclass-specific field lives in a `v8::Private` slot on
//! the JS wrapper object itself (zero `v8::Global` strong roots) so V8's GC
//! traces and reclaims arbitrary cyclic graphs (`ev.relatedTarget`, `ev.view`,
//! `ev.state`, `ev.touches`, `ev.dataTransfer`, `ev.submitter`, etc.) cleanly.

use crate::js_runtime::webidl::builder::{
    delete_private, get_private, set_private, throw_type_error, to_rust_string, try_get_opt_bool,
    try_get_prop, v8_str,
};
use crate::js_runtime::webidl::events::{
    EventExtra, EventState, PRIV_EV_TARGET, current_timestamp,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

// ---------------------------------------------------------------------------
// Shared private-slot keys
// ---------------------------------------------------------------------------

pub(super) const PRIV_UI_VIEW: &str = "__bo_ui_view__";
pub(super) const PRIV_UI_DETAIL: &str = "__bo_ui_detail__";
pub(super) const PRIV_UI_SOURCE_CAPS: &str = "__bo_ui_source_caps__";
pub(super) const PRIV_UI_WHICH: &str = "__bo_ui_which__";
pub(super) const PRIV_MOD_MASK: &str = "__bo_ev_mod_mask__";
pub(super) const PRIV_MOUSE_BUTTON: &str = "__bo_me_button__";

// Modifier bitmask constants (EventModifierInit / W3C UI Events).
pub(super) const MOD_CTRL: u32 = 1 << 0;
pub(super) const MOD_SHIFT: u32 = 1 << 1;
pub(super) const MOD_ALT: u32 = 1 << 2;
pub(super) const MOD_META: u32 = 1 << 3;
pub(super) const MOD_ALT_GRAPH: u32 = 1 << 4;
pub(super) const MOD_CAPS_LOCK: u32 = 1 << 5;
pub(super) const MOD_FN: u32 = 1 << 6;
pub(super) const MOD_FN_LOCK: u32 = 1 << 7;
pub(super) const MOD_HYPER: u32 = 1 << 8;
pub(super) const MOD_NUM_LOCK: u32 = 1 << 9;
pub(super) const MOD_SCROLL_LOCK: u32 = 1 << 10;
pub(super) const MOD_SUPER: u32 = 1 << 11;
pub(super) const MOD_SYMBOL: u32 = 1 << 12;
pub(super) const MOD_SYMBOL_LOCK: u32 = 1 << 13;

const MODIFIER_DICT_KEYS: &[(&str, u32)] = &[
    ("ctrlKey", MOD_CTRL),
    ("shiftKey", MOD_SHIFT),
    ("altKey", MOD_ALT),
    ("metaKey", MOD_META),
    ("modifierAltGraph", MOD_ALT_GRAPH),
    ("modifierCapsLock", MOD_CAPS_LOCK),
    ("modifierFn", MOD_FN),
    ("modifierFnLock", MOD_FN_LOCK),
    ("modifierHyper", MOD_HYPER),
    ("modifierNumLock", MOD_NUM_LOCK),
    ("modifierScrollLock", MOD_SCROLL_LOCK),
    ("modifierSuper", MOD_SUPER),
    ("modifierSymbol", MOD_SYMBOL),
    ("modifierSymbolLock", MOD_SYMBOL_LOCK),
];

/// Maximum sequence elements accepted from JS iterables (DoS bound).
const MAX_SEQ_ITEMS: usize = 10_000;

// ---------------------------------------------------------------------------
// Constructor argument & EventInit parsing
// ---------------------------------------------------------------------------

/// Validate `new` invocation, minimum argument count, `type` string argument,
/// and optional `eventInitDict` object argument (`null`/`undefined` -> `None`).
pub(super) fn parse_ctor_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    iface_name: &str,
    min_args: i32,
) -> Option<(String, Option<v8::Local<'s, v8::Object>>)> {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': Please use the 'new' operator, \
                 this DOM object constructor cannot be called as a function."
            ),
        );
        return None;
    }
    if args.length() < min_args {
        let plural = if min_args == 1 { "" } else { "s" };
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': {min_args} argument{plural} required, \
                 but only {} present.",
                args.length()
            ),
        );
        return None;
    }
    let event_type = to_rust_string(scope, args.get(0))?;
    let init_val = args.get(1);
    if init_val.is_undefined() || init_val.is_null() {
        return Some((event_type, None));
    }
    let Ok(dict) = v8::Local::<v8::Object>::try_from(init_val) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': The provided value is not of type \
                 '{iface_name}Init'."
            ),
        );
        return None;
    };
    Some((event_type, Some(dict)))
}

/// Read standard `EventInit` (`bubbles`, `cancelable`, `composed`) from an
/// optional dictionary with exception propagation.
pub(super) fn parse_event_init_flags(
    scope: &mut v8::PinScope,
    dict: Option<v8::Local<v8::Object>>,
) -> Result<(bool, bool, bool), ()> {
    let Some(d) = dict else {
        return Ok((false, false, false));
    };
    let bubbles = try_get_opt_bool(scope, d, "bubbles")?.unwrap_or(false);
    let cancelable = try_get_opt_bool(scope, d, "cancelable")?.unwrap_or(false);
    let composed = try_get_opt_bool(scope, d, "composed")?.unwrap_or(false);
    Ok((bubbles, cancelable, composed))
}

/// Attach a fresh [`EventState`] to `this` under `id` after all dictionary
/// fields have been validated and stored.
pub(super) fn wrap_event_state(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    id: InterfaceId,
    event_type: String,
    bubbles: bool,
    cancelable: bool,
    composed: bool,
) {
    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        event_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::Base,
    )));
    WebIdlStore::wrap(scope, this, id, state);
}

/// An event that neither bubbles nor can be cancelled.
pub(super) fn new_event_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: InterfaceId,
    event_type: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let now = current_timestamp(scope);
    let event_type = event_type.to_string();
    let state = EventState::new(event_type, false, false, false, now, EventExtra::Base);
    WebIdlStore::new_instance(scope, id, Rc::new(RefCell::new(state)))
}

/// Update base `EventState` fields for legacy `init*Event` methods when the
/// event is not currently dispatching, clearing `target`.
pub(super) fn reinit_event_base(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    id: InterfaceId,
    ev_type: String,
    bubbles: bool,
    cancelable: bool,
) -> bool {
    let mut updated = false;
    if let Some(rc) = WebIdlStore::clone_rc::<EventState>(scope, this.into(), id) {
        let mut s = rc.borrow_mut();
        if !s.dispatching {
            s.event_type = ev_type;
            s.bubbles = bubbles;
            s.cancelable = cancelable;
            s.default_prevented = false;
            s.stop_propagation = false;
            s.stop_immediate_propagation = false;
            updated = true;
        }
    }
    if updated {
        delete_private(scope, this, PRIV_EV_TARGET);
    }
    updated
}

// ---------------------------------------------------------------------------
// EventModifierInit helpers
// ---------------------------------------------------------------------------

pub(super) fn parse_modifier_mask(
    scope: &mut v8::PinScope,
    dict: Option<v8::Local<v8::Object>>,
) -> Result<u32, ()> {
    let Some(d) = dict else {
        return Ok(0);
    };
    let mut mask = 0u32;
    for &(prop, bit) in MODIFIER_DICT_KEYS {
        if try_get_opt_bool(scope, d, prop)?.unwrap_or(false) {
            mask |= bit;
        }
    }
    Ok(mask)
}

pub(super) fn modifier_state_for_key(mask: u32, key: &str) -> bool {
    let bit = match key {
        "Control" => MOD_CTRL,
        "Shift" => MOD_SHIFT,
        "Alt" => MOD_ALT,
        "Meta" => MOD_META,
        "AltGraph" => MOD_ALT_GRAPH,
        "CapsLock" => MOD_CAPS_LOCK,
        "Fn" => MOD_FN,
        "FnLock" => MOD_FN_LOCK,
        "Hyper" => MOD_HYPER,
        "NumLock" => MOD_NUM_LOCK,
        "ScrollLock" => MOD_SCROLL_LOCK,
        "Super" => MOD_SUPER,
        "Symbol" => MOD_SYMBOL,
        "SymbolLock" => MOD_SYMBOL_LOCK,
        _ => return false,
    };
    (mask & bit) != 0
}

// ---------------------------------------------------------------------------
// Typed private-slot readers & writers (filtering `undefined`)
// ---------------------------------------------------------------------------

pub(super) fn set_priv_f64(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    key: &str,
    val: f64,
) {
    let n = v8::Number::new(scope, val);
    set_private(scope, this, key, n.into());
}

pub(super) fn set_priv_i32(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    key: &str,
    val: i32,
) {
    let n = v8::Integer::new(scope, val);
    set_private(scope, this, key, n.into());
}

pub(super) fn set_priv_u32(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    key: &str,
    val: u32,
) {
    let n = v8::Integer::new_from_unsigned(scope, val);
    set_private(scope, this, key, n.into());
}

pub(super) fn set_priv_bool(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    key: &str,
    val: bool,
) {
    let b = v8::Boolean::new(scope, val);
    set_private(scope, this, key, b.into());
}

pub(super) fn set_priv_str(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    key: &str,
    val: &str,
) {
    if let Some(s) = v8_str(scope, val) {
        set_private(scope, this, key, s.into());
    }
}

pub(super) fn get_priv_f64(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    key: &str,
    default: f64,
) -> f64 {
    get_private(scope, this, key)
        .filter(|v| !v.is_undefined())
        .and_then(|v| v.number_value(scope))
        .unwrap_or(default)
}

pub(super) fn get_priv_i32(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    key: &str,
    default: i32,
) -> i32 {
    get_private(scope, this, key)
        .filter(|v| !v.is_undefined())
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(default)
}

pub(super) fn get_priv_u32(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    key: &str,
    default: u32,
) -> u32 {
    get_private(scope, this, key)
        .filter(|v| !v.is_undefined())
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(default)
}

pub(super) fn get_priv_bool(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    key: &str,
    default: bool,
) -> bool {
    get_private(scope, this, key)
        .filter(|v| !v.is_undefined())
        .map(|v| v.boolean_value(scope))
        .unwrap_or(default)
}

pub(super) fn get_priv_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    key: &str,
    default: &str,
) -> v8::Local<'s, v8::Value> {
    if let Some(v) = get_private(scope, this, key).filter(|v| !v.is_undefined()) {
        return v;
    }
    v8_str(scope, default)
        .map(Into::into)
        .unwrap_or_else(|| v8::undefined(scope).into())
}

pub(super) fn get_priv_nullable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    key: &str,
) -> v8::Local<'s, v8::Value> {
    get_private(scope, this, key)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into())
}

// ---------------------------------------------------------------------------
// WebIDL type validators & dictionary property readers
// ---------------------------------------------------------------------------

/// Returns `true` iff `obj` is the current realm's `Window` (or another
/// realm's global `Window` object, e.g. `iframe.contentWindow`).
pub(super) fn is_window_obj(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> bool {
    let cur_global = scope.get_current_context().global(scope);
    if obj == cur_global {
        return true;
    }
    if let Some(ctx) = obj.get_creation_context(scope) {
        return ctx.global(scope) == obj;
    }
    false
}

/// Returns `true` iff `val` is a genuine `EventTarget` (native `EventTarget`
/// or subtype, host-branded `EventTarget`, or a `Window` global object).
pub(super) fn is_event_target_val(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> bool {
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return false;
    };
    WebIdlStore::is_instance(scope, val, InterfaceId::EventTarget)
        || WebIdlStore::is_host_event_target(scope, obj)
        || is_window_obj(scope, obj)
}

/// Validate a nullable `Window` value (`undefined`/`null` -> JS `null`).
pub(super) fn validate_window_opt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    err_ctx: &str,
) -> Result<v8::Local<'s, v8::Value>, ()> {
    if val.is_undefined() || val.is_null() {
        return Ok(v8::null(scope).into());
    }
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(val)
        && is_window_obj(scope, obj)
    {
        return Ok(val);
    }
    throw_type_error(
        scope,
        &format!("{err_ctx}: Failed to convert value to 'Window'."),
    );
    Err(())
}

/// Validate a nullable `EventTarget` value (`undefined`/`null` -> JS `null`).
pub(super) fn validate_event_target_opt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    err_ctx: &str,
) -> Result<v8::Local<'s, v8::Value>, ()> {
    if val.is_undefined() || val.is_null() {
        return Ok(v8::null(scope).into());
    }
    if is_event_target_val(scope, val) {
        return Ok(val);
    }
    throw_type_error(
        scope,
        &format!("{err_ctx}: Failed to convert value to 'EventTarget'."),
    );
    Err(())
}

/// Validate a nullable native WebIDL interface value (`undefined`/`null` -> JS
/// `null`).
pub(super) fn validate_interface_opt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    expected: InterfaceId,
    err_ctx: &str,
) -> Result<v8::Local<'s, v8::Value>, ()> {
    if val.is_undefined() || val.is_null() {
        return Ok(v8::null(scope).into());
    }
    if WebIdlStore::is_instance(scope, val, expected) {
        return Ok(val);
    }
    throw_type_error(
        scope,
        &format!(
            "{err_ctx}: Failed to convert value to '{}'.",
            expected.name()
        ),
    );
    Err(())
}

/// Validate a nullable JS object value (e.g. `DataTransfer`,
/// `InputDeviceCapabilities`) — `undefined`/`null` -> JS `null`, non-object ->
/// `TypeError`.
pub(super) fn validate_object_opt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    type_name: &str,
    err_ctx: &str,
) -> Result<v8::Local<'s, v8::Value>, ()> {
    if val.is_undefined() || val.is_null() {
        return Ok(v8::null(scope).into());
    }
    if val.is_object() {
        return Ok(val);
    }
    throw_type_error(
        scope,
        &format!("{err_ctx}: Failed to convert value to '{type_name}'."),
    );
    Err(())
}

/// Read an optional nullable `DOMString?` property (`undefined`/`null` -> JS
/// `null`, else `ToString`).
pub(super) fn try_get_opt_nullable_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: v8::Local<v8::Object>,
    key: &str,
) -> Result<v8::Local<'s, v8::Value>, ()> {
    let val = try_get_prop(scope, dict, key)?;
    if val.is_undefined() || val.is_null() {
        return Ok(v8::null(scope).into());
    }
    let s = val.to_string(scope).ok_or(())?;
    Ok(s.into())
}

/// Read an optional nullable finite `double?` property (`undefined`/`null` ->
/// `None`, non-finite -> `TypeError`).
pub(super) fn try_get_opt_nullable_finite_f64(
    scope: &mut v8::PinScope,
    dict: v8::Local<v8::Object>,
    key: &str,
    err_ctx: &str,
) -> Result<Option<f64>, ()> {
    let val = try_get_prop(scope, dict, key)?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    let n = val.number_value(scope).ok_or(())?;
    if !n.is_finite() {
        throw_type_error(
            scope,
            &format!("{err_ctx}: The provided double value is non-finite."),
        );
        return Err(());
    }
    Ok(Some(n))
}

/// Read a required finite `double` (WebIDL `double`) or default if `undefined`.
pub(super) fn try_get_opt_finite_f64(
    scope: &mut v8::PinScope,
    dict: v8::Local<v8::Object>,
    key: &str,
    default: f64,
    err_ctx: &str,
) -> Result<f64, ()> {
    let val = try_get_prop(scope, dict, key)?;
    if val.is_undefined() {
        return Ok(default);
    }
    let n = val.number_value(scope).ok_or(())?;
    if !n.is_finite() {
        throw_type_error(
            scope,
            &format!("{err_ctx}: The provided double value is non-finite."),
        );
        return Err(());
    }
    Ok(n)
}

/// Read a WebIDL `sequence<T>` from an object with `[Symbol.iterator]` (rejects
/// primitive strings/numbers per WebIDL §3.2.21) with a DoS item bound.
pub(super) fn read_webidl_sequence<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    err_ctx: &str,
) -> Result<Vec<v8::Local<'s, v8::Value>>, ()> {
    if val.is_undefined() {
        return Ok(Vec::new());
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        throw_type_error(
            scope,
            &format!("{err_ctx}: The provided value cannot be converted to a sequence."),
        );
        return Err(());
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    let iter_method_val = obj.get(scope, sym_iter.into()).ok_or(())?;
    let Ok(iter_method) = v8::Local::<v8::Function>::try_from(iter_method_val) else {
        throw_type_error(
            scope,
            &format!("{err_ctx}: The object must have a callable @@iterator property."),
        );
        return Err(());
    };
    let iter_val = iter_method.call(scope, obj.into(), &[]).ok_or(())?;
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
        throw_type_error(
            scope,
            &format!("{err_ctx}: Iterator result is not an object."),
        );
        return Err(());
    };
    let next_val = try_get_prop(scope, iter_obj, "next")?;
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        throw_type_error(
            scope,
            &format!("{err_ctx}: Iterator 'next' is not callable."),
        );
        return Err(());
    };
    let mut items = Vec::new();
    for _ in 0..MAX_SEQ_ITEMS {
        let step_val = next_fn.call(scope, iter_obj.into(), &[]).ok_or(())?;
        let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step_val) else {
            throw_type_error(
                scope,
                &format!("{err_ctx}: Iterator result is not an object."),
            );
            return Err(());
        };
        let done = try_get_prop(scope, step_obj, "done")?.boolean_value(scope);
        if done {
            break;
        }
        let item = try_get_prop(scope, step_obj, "value")?;
        items.push(item);
    }
    Ok(items)
}

/// Clone a `v8::Array` stored in a private slot into a fresh JS array (returns
/// an empty array if the slot is absent).
pub(super) fn clone_priv_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    key: &str,
) -> v8::Local<'s, v8::Array> {
    if let Some(val) = get_private(scope, this, key).filter(|v| !v.is_undefined())
        && let Ok(src) = v8::Local::<v8::Array>::try_from(val)
    {
        let len = src.length();
        let copy = v8::Array::new(scope, len as i32);
        for i in 0..len {
            if let Some(el) = src.get_index(scope, i) {
                copy.set_index(scope, i, el);
            }
        }
        return copy;
    }
    v8::Array::new(scope, 0)
}
