//! `_chromia` host bag, `WebAssembly.{instantiate,compile}Streaming`,
//! `reportError`, `Error.prepareStackTrace`, `SharedArrayBuffer` COI gate,
//! `CSS` namespace (`CSS.supports`), and `Document.prototype` Storage-Access /
//! Trust-Tokens / ViewTransition extensions.

use super::window_apis::new_view_transition;
use super::{define_global_fn, make_rejected_dom_error, make_resolved, set_method};
use crate::js_runtime::webidl::builder::{
    define_on_global, get_private, get_prop, set_private, to_rust_string, try_get_prop, v8_str,
};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

// ---------------------------------------------------------------------------
// `_chromia` host bag (non-enumerable internal communication surface)
// ---------------------------------------------------------------------------

fn chromia_drain_csp_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let empty = v8::Array::new(scope, 0);
    let Some(bo) = get_or_create_chromia(scope) else {
        rv.set(empty.into());
        return;
    };
    let prev = get_prop(scope, bo, "__cspViolations")
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok());
    if let Some(k) = v8_str(scope, "__cspViolations") {
        let fresh = v8::Array::new(scope, 0);
        let _ = bo.set(scope, k.into(), fresh.into());
    }
    rv.set(prev.unwrap_or(empty).into());
}

fn chromia_export_idb_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(fn_val) = get_prop(scope, global, "__exportIndexedDB")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        v8::tc_scope!(let tc, scope);
        if let Some(res) = fn_val.call(tc, global.into(), &[]) {
            if !tc.has_caught() {
                rv.set(res);
                return;
            }
        }
    }
    if let Some(s) = v8_str(scope, r#"{"version":1,"databases":[]}"#) {
        rv.set(s.into());
    }
}

fn chromia_import_idb_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(fn_val) = get_prop(scope, global, "__importIndexedDB")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        let input = args.get(0);
        v8::tc_scope!(let tc, scope);
        if let Some(res) = fn_val.call(tc, global.into(), &[input]) {
            if !tc.has_caught() {
                rv.set(res);
                return;
            }
        }
    }
    rv.set_bool(false);
}

fn set_if_missing(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    val: v8::Local<v8::Value>,
) {
    if let Some(k) = v8_str(scope, name) {
        if obj.has_own_property(scope, k.into()) != Some(true) {
            let _ = obj.set(scope, k.into(), val);
        }
    }
}

/// Look up (or lazily create) the non-enumerable `globalThis._chromia` host bag.
pub fn get_or_create_chromia<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let obj = if let Some(existing) =
        get_prop(scope, global, "_chromia").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        existing
    } else {
        let key = v8_str(scope, "_chromia")?;
        let created = v8::Object::new(scope);
        let _ = global.define_own_property(
            scope,
            key.into(),
            created.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
        created
    };

    if let Some(rs) = v8_str(scope, "loading") {
        set_if_missing(scope, obj, "__documentReadyState", rs.into());
    }
    let null_v: v8::Local<v8::Value> = v8::null(scope).into();
    set_if_missing(scope, obj, "__pendingNavigation", null_v);
    for arr_name in ["__perfResourceEntries", "__fetchLog", "__cspViolations"] {
        let arr = v8::Array::new(scope, 0);
        set_if_missing(scope, obj, arr_name, arr.into());
    }
    if let Some(f) = v8::Function::builder(chromia_drain_csp_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        set_if_missing(scope, obj, "__drainCspViolations", f.into());
    }
    if let Some(f) = v8::Function::builder(chromia_export_idb_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        set_if_missing(scope, obj, "__exportIndexedDB", f.into());
    }
    if let Some(f) = v8::Function::builder(chromia_import_idb_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        set_if_missing(scope, obj, "__importIndexedDB", f.into());
    }
    Some(obj)
}

pub(super) fn reset_chromia_buffers(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(bo) =
        get_prop(scope, global, "_chromia").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    if let (Some(k), Some(v)) = (
        v8_str(scope, "__documentReadyState"),
        v8_str(scope, "loading"),
    ) {
        let _ = bo.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "__pendingNavigation") {
        let null_v = v8::null(scope);
        let _ = bo.set(scope, k.into(), null_v.into());
    }
    for name in ["__perfResourceEntries", "__fetchLog", "__cspViolations"] {
        if let Some(arr) =
            get_prop(scope, bo, name).and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
        {
            if let Some(lk) = v8_str(scope, "length") {
                let z = v8::Integer::new(scope, 0);
                let _ = arr.set(scope, lk.into(), z.into());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// WebAssembly streaming, reportError, Error.prepareStackTrace, SAB COI gate
// ---------------------------------------------------------------------------

fn wasm_resp_to_bytes_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(resp) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let Ok(ab_val) = try_get_prop(scope, resp, "arrayBuffer") else {
        return;
    };
    let Ok(ab_fn) = v8::Local::<v8::Function>::try_from(ab_val) else {
        return;
    };
    if let Some(p) = ab_fn.call(scope, resp.into(), &[]) {
        rv.set(p);
    }
}

fn wasm_finish_streaming_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let bytes = args.get(0);
    let global = scope.get_current_context().global(scope);
    let Some(wasm) = get_prop(scope, global, "WebAssembly")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Ok(cfg) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let is_instantiate = cfg
        .get_index(scope, 0)
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    let method_name = if is_instantiate {
        "instantiate"
    } else {
        "compile"
    };
    let Some(target_fn) = get_prop(scope, wasm, method_name)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let call_args: Vec<v8::Local<v8::Value>> = if is_instantiate {
        match cfg.get_index(scope, 1) {
            Some(imp) if !imp.is_undefined() => vec![bytes, imp],
            _ => vec![bytes],
        }
    } else {
        vec![bytes]
    };
    if let Some(res) = target_fn.call(scope, wasm.into(), &call_args) {
        rv.set(res);
    }
}

fn wasm_streaming_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    is_instantiate: bool,
) {
    let Some(p1) = make_resolved(scope, args.get(0)) else {
        return;
    };
    let Some(step1) = v8::Function::builder(wasm_resp_to_bytes_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let Some(p2) = p1.then(scope, step1) else {
        return;
    };
    let flag = v8::Boolean::new(scope, is_instantiate);
    let imp = if is_instantiate && args.length() >= 2 {
        args.get(1)
    } else {
        v8::undefined(scope).into()
    };
    let cfg = v8::Array::new_with_elements(scope, &[flag.into(), imp]);
    let Some(step2) = v8::Function::builder(wasm_finish_streaming_cb)
        .length(1)
        .data(cfg.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(p3) = p2.then(scope, step2) {
        rv.set(p3.into());
    }
}

fn wasm_instantiate_streaming_cb<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    wasm_streaming_impl(s, &a, rv, true);
}

fn wasm_compile_streaming_cb<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    wasm_streaming_impl(s, &a, rv, false);
}

fn install_wasm_streaming(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(wasm) = get_prop(scope, global, "WebAssembly")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    set_method(
        scope,
        wasm,
        "instantiateStreaming",
        1,
        wasm_instantiate_streaming_cb,
    );
    set_method(
        scope,
        wasm,
        "compileStreaming",
        1,
        wasm_compile_streaming_cb,
    );
}

fn report_error_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let err = args.get(0);
    let msg = v8::Local::<v8::Object>::try_from(err)
        .ok()
        .and_then(|o| get_prop(scope, o, "message"))
        .filter(|v| !v.is_undefined() && !v.is_null())
        .and_then(|v| to_rust_string(scope, v))
        .or_else(|| to_rust_string(scope, err))
        .unwrap_or_default();
    let global = scope.get_current_context().global(scope);
    let ev = get_prop(scope, global, "ErrorEvent")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .and_then(|ctor| {
            let init = v8::Object::new(scope);
            if let Some(k) = v8_str(scope, "error") {
                let _ = init.set(scope, k.into(), err);
            }
            if let (Some(k), Some(mv)) = (v8_str(scope, "message"), v8_str(scope, &msg)) {
                let _ = init.set(scope, k.into(), mv.into());
            }
            for flag in ["bubbles", "cancelable"] {
                if let Some(k) = v8_str(scope, flag) {
                    let t = v8::Boolean::new(scope, true);
                    let _ = init.set(scope, k.into(), t.into());
                }
            }
            let ty = v8_str(scope, "error")?;
            v8::tc_scope!(let tc, scope);
            ctor.new_instance(tc, &[ty.into(), init.into()])
        })
        .or_else(|| events::new_event(scope, "error", true, true));
    if let Some(ev_obj) = ev {
        v8::tc_scope!(let tc, scope);
        let _ = events::dispatch_event_on(tc, global, ev_obj);
    }
}

fn call_site_str(scope: &mut v8::PinScope, site: v8::Local<v8::Object>, method: &str) -> String {
    let Some(fn_val) =
        get_prop(scope, site, method).and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return String::new();
    };
    v8::tc_scope!(let tc, scope);
    fn_val
        .call(tc, site.into(), &[])
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(tc))
        .unwrap_or_default()
}

fn call_site_i32(scope: &mut v8::PinScope, site: v8::Local<v8::Object>, method: &str) -> i32 {
    let Some(fn_val) =
        get_prop(scope, site, method).and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return 0;
    };
    v8::tc_scope!(let tc, scope);
    fn_val
        .call(tc, site.into(), &[])
        .and_then(|v| v.int32_value(tc))
        .unwrap_or(0)
}

fn prepare_stack_trace_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let header = {
        v8::tc_scope!(let tc, scope);
        args.get(0)
            .to_string(tc)
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_else(|| "Error".to_string())
    };
    let mut lines = Vec::new();
    if let Ok(frames) = v8::Local::<v8::Array>::try_from(args.get(1)) {
        for i in 0..frames.length() {
            let Some(site) = frames
                .get_index(scope, i)
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            else {
                continue;
            };
            let file = call_site_str(scope, site, "getFileName");
            if file.starts_with("ext:") || file.starts_with("deno:") || file.contains("core/") {
                continue;
            }
            if file.starts_with('<') && file.ends_with('>') && file != "<anonymous>" {
                continue;
            }
            let fn_name = {
                let f = call_site_str(scope, site, "getFunctionName");
                if !f.is_empty() {
                    f
                } else {
                    let m = call_site_str(scope, site, "getMethodName");
                    if !m.is_empty() {
                        m
                    } else {
                        "<anonymous>".to_string()
                    }
                }
            };
            let file_disp = if file.is_empty() {
                "<anonymous>"
            } else {
                file.as_str()
            };
            let line = call_site_i32(scope, site, "getLineNumber");
            let col = call_site_i32(scope, site, "getColumnNumber");
            if fn_name == "<anonymous>" {
                lines.push(format!("    at {file_disp}:{line}:{col}"));
            } else {
                lines.push(format!("    at {fn_name} ({file_disp}:{line}:{col})"));
            }
        }
    }
    let out = if lines.is_empty() {
        format!("{header}\n    at <anonymous>:1:1")
    } else {
        format!("{header}\n{}", lines.join("\n"))
    };
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn install_prepare_stack_trace(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(err_ctor) =
        get_prop(scope, global, "Error").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    set_method(
        scope,
        err_ctor,
        "prepareStackTrace",
        2,
        prepare_stack_trace_cb,
    );
}

const PRIV_ORIG_SAB: &str = "__chromia_orig_sab__";

fn sab_undefined_getter<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_undefined();
}

fn save_orig_sab(scope: &mut v8::PinScope, global: v8::Local<v8::Object>) {
    if get_private(scope, global, PRIV_ORIG_SAB).is_some_and(|v| v.is_function()) {
        return;
    }
    if let Some(sab) = get_prop(scope, global, "SharedArrayBuffer").filter(|v| v.is_function()) {
        set_private(scope, global, PRIV_ORIG_SAB, sab);
    }
}

pub(super) fn apply_sab_coi_gate(scope: &mut v8::PinScope, coi: bool) {
    let global = scope.get_current_context().global(scope);
    save_orig_sab(scope, global);
    let Some(key) = v8_str(scope, "SharedArrayBuffer") else {
        return;
    };
    if coi {
        if get_prop(scope, global, "SharedArrayBuffer").is_none_or(|v| v.is_undefined()) {
            if let Some(orig) =
                get_private(scope, global, PRIV_ORIG_SAB).filter(|v| v.is_function())
            {
                let _ = global.delete(scope, key.into());
                let _ = global.define_own_property(
                    scope,
                    key.into(),
                    orig,
                    v8::PropertyAttribute::DONT_ENUM,
                );
            }
        }
        return;
    }
    let _ = global.delete(scope, key.into());
    if global.has_own_property(scope, key.into()) == Some(true) {
        if let Some(g) = v8::Function::builder(sab_undefined_getter)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            let mut desc =
                v8::PropertyDescriptor::new_from_get_set(g.into(), v8::undefined(scope).into());
            desc.set_enumerable(false);
            desc.set_configurable(true);
            let _ = global.define_property(scope, key.into(), &desc);
        }
    }
}

pub(super) fn install_shared_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    save_orig_sab(scope, global);
    install_wasm_streaming(scope);
    define_global_fn(scope, "reportError", 1, report_error_cb);
    install_prepare_stack_trace(scope);
}

// ---------------------------------------------------------------------------
// `CSS` namespace (`CSS.supports`) & `Document.prototype` extensions
// ---------------------------------------------------------------------------

fn css_supports_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        rv.set_bool(false);
        return;
    }
    let Some(first) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(second) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        rv.set_bool(!first.trim().is_empty() && !second.trim().is_empty());
    } else {
        rv.set_bool(!first.trim().is_empty());
    }
}

fn doc_start_view_transition_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let cb = if args.length() >= 1 {
        Some(args.get(0))
    } else {
        None
    };
    if let Some(vt) = new_view_transition(scope, cb) {
        rv.set(vt.into());
    }
}

fn doc_has_storage_access_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let f = v8::Boolean::new(scope, false);
    if let Some(p) = make_resolved(scope, f.into()) {
        rv.set(p.into());
    }
}

fn doc_request_storage_access_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = make_rejected_dom_error(scope, "The request was denied.", "NotAllowedError") {
        rv.set(p.into());
    }
}

fn doc_trust_token_unsupported_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = make_rejected_dom_error(
        scope,
        "The Trust Token API is not supported.",
        "NotSupportedError",
    ) {
        rv.set(p.into());
    }
}

pub(super) fn install_window_context(scope: &mut v8::PinScope) {
    let css = v8::Object::new(scope);
    let tag_sym = v8::Symbol::get_to_string_tag(scope);
    if let Some(tag) = v8_str(scope, "CSS") {
        let _ = css.define_own_property(
            scope,
            tag_sym.into(),
            tag.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    set_method(scope, css, "supports", 1, css_supports_cb);
    define_on_global(scope, "CSS", css.into());

    if let Some(doc_proto) = WebIdlStore::get_prototype(scope, InterfaceId::Document) {
        set_method(
            scope,
            doc_proto,
            "startViewTransition",
            0,
            doc_start_view_transition_cb,
        );
        set_method(
            scope,
            doc_proto,
            "hasStorageAccess",
            0,
            doc_has_storage_access_cb,
        );
        set_method(
            scope,
            doc_proto,
            "requestStorageAccess",
            0,
            doc_request_storage_access_cb,
        );
        set_method(
            scope,
            doc_proto,
            "hasPrivateToken",
            1,
            doc_trust_token_unsupported_cb,
        );
        set_method(
            scope,
            doc_proto,
            "hasRedemptionRecord",
            2,
            doc_trust_token_unsupported_cb,
        );
    }
}
