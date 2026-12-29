//! Native V8 implementations of `Keyboard` (`483`, inherits `Object` per Chrome
//! 148!) and `KeyboardLayoutMap` (`484`, backed by a `v8::Private` `v8::Map` of
//! the standard US-QWERTY key codes).

use super::shared::{reject_type_error, resolve_undef, resolve_val};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, throw_type_error, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_KLM_MAP: &str = "__bo_klm_map__";

struct KeyboardState;
struct KeyboardLayoutMapState;

/// Standard US-QWERTY layout table matching real Chrome's
/// `navigator.keyboard.getLayoutMap()`.
const QWERTY_LAYOUT: &[(&str, &str)] = &[
    ("Backquote", "`"),
    ("Digit1", "1"),
    ("Digit2", "2"),
    ("Digit3", "3"),
    ("Digit4", "4"),
    ("Digit5", "5"),
    ("Digit6", "6"),
    ("Digit7", "7"),
    ("Digit8", "8"),
    ("Digit9", "9"),
    ("Digit0", "0"),
    ("Minus", "-"),
    ("Equal", "="),
    ("KeyQ", "q"),
    ("KeyW", "w"),
    ("KeyE", "e"),
    ("KeyR", "r"),
    ("KeyT", "t"),
    ("KeyY", "y"),
    ("KeyU", "u"),
    ("KeyI", "i"),
    ("KeyO", "o"),
    ("KeyP", "p"),
    ("BracketLeft", "["),
    ("BracketRight", "]"),
    ("Backslash", "\\"),
    ("KeyA", "a"),
    ("KeyS", "s"),
    ("KeyD", "d"),
    ("KeyF", "f"),
    ("KeyG", "g"),
    ("KeyH", "h"),
    ("KeyJ", "j"),
    ("KeyK", "k"),
    ("KeyL", "l"),
    ("Semicolon", ";"),
    ("Quote", "'"),
    ("KeyZ", "z"),
    ("KeyX", "x"),
    ("KeyC", "c"),
    ("KeyV", "v"),
    ("KeyB", "b"),
    ("KeyN", "n"),
    ("KeyM", "m"),
    ("Comma", ","),
    ("Period", "."),
    ("Slash", "/"),
    ("Space", " "),
    ("F1", "F1"),
    ("F2", "F2"),
    ("F3", "F3"),
    ("F4", "F4"),
    ("F5", "F5"),
    ("F6", "F6"),
    ("F7", "F7"),
    ("F8", "F8"),
    ("F9", "F9"),
    ("F10", "F10"),
    ("F11", "F11"),
    ("F12", "F12"),
    ("Numpad0", "0"),
    ("Numpad1", "1"),
    ("Numpad2", "2"),
    ("Numpad3", "3"),
    ("Numpad4", "4"),
    ("Numpad5", "5"),
    ("Numpad6", "6"),
    ("Numpad7", "7"),
    ("Numpad8", "8"),
    ("Numpad9", "9"),
    ("NumpadAdd", "+"),
    ("NumpadSubtract", "-"),
    ("NumpadMultiply", "*"),
    ("NumpadDivide", "/"),
    ("NumpadDecimal", "."),
];

pub(super) fn new_keyboard<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::Keyboard, KeyboardState)
}

fn new_keyboard_layout_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::KeyboardLayoutMap,
        KeyboardLayoutMapState,
    )?;
    let map = v8::Map::new(scope);
    for &(code, ch) in QWERTY_LAYOUT {
        if let (Some(k), Some(v)) = (v8_str(scope, code), v8_str(scope, ch)) {
            let _ = map.set(scope, k.into(), v.into());
        }
    }
    set_private(scope, obj, PRIV_KLM_MAP, map.into());
    Some(obj)
}

fn kb_get_layout_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Keyboard) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(klm) = new_keyboard_layout_map(scope) {
        if let Some(p) = resolve_val(scope, klm.into()) {
            rv.set(p.into());
        }
    }
}

fn kb_lock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Keyboard) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = resolve_undef(scope) {
        rv.set(p.into());
    }
}

fn kb_unlock<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn klm_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    get_private(scope, this, PRIV_KLM_MAP).and_then(|v| v8::Local::<v8::Map>::try_from(v).ok())
}

fn klm_get_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(klm_map(scope, args.this()).map(|m| m.size()).unwrap_or(0) as u32);
}

fn klm_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'get' on 'KeyboardLayoutMap': 1 argument required.",
        );
        return;
    }
    let Some(key_str) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if let (Some(map), Some(k)) = (klm_map(scope, args.this()), v8_str(scope, &key_str)) {
        if let Some(v) = map.get(scope, k.into()) {
            rv.set(v);
            return;
        }
    }
    rv.set_undefined();
}

fn klm_has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'has' on 'KeyboardLayoutMap': 1 argument required.",
        );
        return;
    }
    let Some(key_str) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let present = klm_map(scope, args.this())
        .and_then(|m| v8_str(scope, &key_str).and_then(|k| m.has(scope, k.into())))
        .unwrap_or(false);
    rv.set_bool(present);
}

fn klm_delegate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    method: &str,
    mut rv: v8::ReturnValue,
) {
    let Some(map) = klm_map(scope, this) else {
        return;
    };
    let map_obj: v8::Local<v8::Object> = map.into();
    let Some(func) =
        get_prop(scope, map_obj, method).and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    if let Some(res) = func.call(scope, map_obj.into(), &[]) {
        rv.set(res);
    }
}

fn klm_entries<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    klm_delegate(s, a.this(), "entries", rv);
}
fn klm_keys<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    klm_delegate(s, a.this(), "keys", rv);
}
fn klm_values<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    klm_delegate(s, a.this(), "values", rv);
}

fn klm_for_each<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'forEach' on 'KeyboardLayoutMap': 1 argument required.",
        );
        return;
    }
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'forEach' on 'KeyboardLayoutMap': parameter 1 is not of type 'Function'.",
        );
        return;
    };
    let this_arg = if args.length() >= 2 {
        args.get(1)
    } else {
        v8::undefined(scope).into()
    };
    let Some(map) = klm_map(scope, args.this()) else {
        return;
    };
    let arr = map.as_array(scope);
    let len = arr.length();
    let mut i = 0;
    while i + 1 < len {
        let Some(k) = arr.get_index(scope, i) else {
            break;
        };
        let Some(v) = arr.get_index(scope, i + 1) else {
            break;
        };
        if cb
            .call(scope, this_arg, &[v, k, args.this().into()])
            .is_none()
        {
            return;
        }
        i += 2;
    }
}

pub(super) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Keyboard)
        .method_unchecked("getLayoutMap", kb_get_layout_map, 0)
        .method_unchecked("lock", kb_lock, 0)
        .method("unlock", kb_unlock, 0)
        .finish();

    let sym_iter = v8::Symbol::get_iterator(scope);
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::KeyboardLayoutMap)
        .getter("size", klm_get_size)
        .method("entries", klm_entries, 0)
        .method("forEach", klm_for_each, 1)
        .method("get", klm_get, 1)
        .method("has", klm_has, 1)
        .method("keys", klm_keys, 0)
        .method("values", klm_values, 0)
        .symbol_method(sym_iter, "entries", klm_entries, 0)
        .finish();
}
