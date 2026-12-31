//! `CSS.highlights` (`HighlightRegistry` Map-like) and `CSS.paintWorklet`
//! (`Worklet` with `addModule`) lazy `[SameObject]` singletons.
//!
//! Zero `v8::Global` GC-cycle roots: per-context singletons and backing
//! `v8::Map`s live in `v8::Private` slots and clear cleanly on warm reuse.

use super::css_namespace::{define_getter, define_obj_method};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, make_rejected_promise, make_resolved_promise,
    set_private, throw_type_error, to_rust_string, v8_str,
};
use deno_core::v8;

const PRIV_CSS_HIGHLIGHTS: &str = "__bo_css_highlights__";
const PRIV_CSS_PAINT_WORKLET: &str = "__bo_css_paint_worklet__";
const PRIV_HIGHLIGHTS_MAP: &str = "__bo_highlights_map__";
const PRIV_HIGHLIGHT_PROTO_WIRED: &str = "__bo_highlight_proto_wired__";
const PRIV_WORKLET_PROTO_WIRED: &str = "__bo_worklet_proto_wired__";

fn require_highlights_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    match get_private(scope, this, PRIV_HIGHLIGHTS_MAP)
        .and_then(|v| v8::Local::<v8::Map>::try_from(v).ok())
    {
        Some(m) => Some(m),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn hl_get_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(map) = require_highlights_map(scope, args.this()) else {
        return;
    };
    rv.set_uint32(map.size() as u32);
}

fn hl_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(map) = require_highlights_map(scope, args.this()) else {
        return;
    };
    let Some(key) = to_rust_string(scope, args.get(0)).and_then(|s| v8_str(scope, &s)) else {
        return;
    };
    if let Some(val) = map.get(scope, key.into()) {
        rv.set(val);
    }
}

fn hl_has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(map) = require_highlights_map(scope, args.this()) else {
        return;
    };
    let Some(key) = to_rust_string(scope, args.get(0)).and_then(|s| v8_str(scope, &s)) else {
        return;
    };
    rv.set_bool(map.has(scope, key.into()).unwrap_or(false));
}

fn hl_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(map) = require_highlights_map(scope, this) else {
        return;
    };
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'set' on 'HighlightRegistry': 2 arguments required.",
        );
        return;
    }
    let Some(key) = to_rust_string(scope, args.get(0)).and_then(|s| v8_str(scope, &s)) else {
        return;
    };
    let _ = map.set(scope, key.into(), args.get(1));
    rv.set(this.into());
}

fn hl_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(map) = require_highlights_map(scope, args.this()) else {
        return;
    };
    let Some(key) = to_rust_string(scope, args.get(0)).and_then(|s| v8_str(scope, &s)) else {
        return;
    };
    rv.set_bool(map.delete(scope, key.into()).unwrap_or(false));
}

fn hl_clear<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(map) = require_highlights_map(scope, args.this()) else {
        return;
    };
    map.clear();
}

fn hl_delegate_map_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(map) = require_highlights_map(scope, args.this()) else {
        return;
    };
    let method = args.data().to_rust_string_lossy(scope);
    let Some(fn_val) = get_prop(scope, map.into(), &method)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let mut call_args = Vec::with_capacity(args.length() as usize);
    for i in 0..args.length() {
        call_args.push(args.get(i));
    }
    if let Some(res) = fn_val.call(scope, map.into(), &call_args) {
        rv.set(res);
    }
}

fn ensure_highlight_registry_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let ctor = get_prop(scope, global, "HighlightRegistry")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let proto = get_prop(scope, ctor, "prototype")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    if !get_private(scope, proto, PRIV_HIGHLIGHT_PROTO_WIRED).is_some_and(|v| v.is_true()) {
        define_getter(scope, proto, "size", hl_get_size);
        define_obj_method(scope, proto, "get", 1, hl_get);
        define_obj_method(scope, proto, "has", 1, hl_has);
        define_obj_method(scope, proto, "set", 2, hl_set);
        define_obj_method(scope, proto, "delete", 1, hl_delete);
        define_obj_method(scope, proto, "clear", 0, hl_clear);
        for (name, len) in [("keys", 0), ("values", 0), ("entries", 0), ("forEach", 1)] {
            if let Some(data) = v8_str(scope, name)
                && let Some(func) = v8::Function::builder(hl_delegate_map_method)
                    .length(len)
                    .data(data.into())
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .build(scope)
            {
                func.set_name(data);
                let _ = proto.define_own_property(
                    scope,
                    data.into(),
                    func.into(),
                    v8::PropertyAttribute::NONE,
                );
            }
        }
        if let Some(entries_val) = get_prop(scope, proto, "entries") {
            let sym_iter = v8::Symbol::get_iterator(scope);
            let _ = proto.define_own_property(
                scope,
                sym_iter.into(),
                entries_val,
                v8::PropertyAttribute::DONT_ENUM,
            );
        }
        let mark = v8::Boolean::new(scope, true);
        set_private(scope, proto, PRIV_HIGHLIGHT_PROTO_WIRED, mark.into());
    }
    Some(proto)
}

pub(super) fn css_get_highlights<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_CSS_HIGHLIGHTS)
        && existing.is_object()
    {
        rv.set(existing);
        return;
    }
    let obj = v8::Object::new(scope);
    if let Some(proto) = ensure_highlight_registry_proto(scope) {
        let _ = obj.set_prototype(scope, proto.into());
    }
    let backing = v8::Map::new(scope);
    set_private(scope, obj, PRIV_HIGHLIGHTS_MAP, backing.into());
    set_private(scope, global, PRIV_CSS_HIGHLIGHTS, obj.into());
    rv.set(obj.into());
}

fn worklet_add_module_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        if let Some(msg) = v8_str(
            scope,
            "Failed to execute 'addModule' on 'Worklet': 1 argument required, but only 0 present.",
        ) {
            let err = v8::Exception::type_error(scope, msg);
            if let Some(p) = make_rejected_promise(scope, err) {
                rv.set(p.into());
            }
        }
        return;
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn ensure_worklet_proto<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let ctor = get_prop(scope, global, "Worklet")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let proto = get_prop(scope, ctor, "prototype")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    if !get_private(scope, proto, PRIV_WORKLET_PROTO_WIRED).is_some_and(|v| v.is_true()) {
        define_obj_method(scope, proto, "addModule", 1, worklet_add_module_cb);
        let mark = v8::Boolean::new(scope, true);
        set_private(scope, proto, PRIV_WORKLET_PROTO_WIRED, mark.into());
    }
    Some(proto)
}

pub(super) fn css_get_paint_worklet<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_CSS_PAINT_WORKLET)
        && existing.is_object()
    {
        rv.set(existing);
        return;
    }
    let obj = v8::Object::new(scope);
    if let Some(proto) = ensure_worklet_proto(scope) {
        let _ = obj.set_prototype(scope, proto.into());
    } else {
        define_obj_method(scope, obj, "addModule", 1, worklet_add_module_cb);
    }
    set_private(scope, global, PRIV_CSS_PAINT_WORKLET, obj.into());
    rv.set(obj.into());
}

pub(super) fn reset_highlights_and_worklet(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_CSS_HIGHLIGHTS);
    delete_private(scope, global, PRIV_CSS_PAINT_WORKLET);
}
