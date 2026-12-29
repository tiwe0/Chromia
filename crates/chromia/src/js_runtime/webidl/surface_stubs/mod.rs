//! Wave 10 Slice A: Anti-bloat table-driven native V8 WebIDL surface stub
//! registry, legacy `webkit*` aliases/callbacks, W3C `NodeFilter`, and Window
//! `on*` event handler slots (retiring `interfaces_bootstrap.js`).
//!
//! Architecture & GC safety:
//! - Zero `InterfaceId` enum bloat: all ~401 remaining Chrome 148 constructors
//!   live in a single compact static table (`table::STUB_SPECS`) and share ONE
//!   isolate-cached `SurfaceStubCache` (`HashMap<&'static str, v8::Global<v8::FunctionTemplate>>`).
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` GC-cycle
//!   roots, zero per-child-realm `FunctionTemplate` allocations.
//! - Every constructor is a genuine V8 API `FunctionTemplate` (`[native code]`),
//!   with exact Chrome 148 `length`, `name`, `Symbol.toStringTag`, prototype &
//!   constructor inheritance chains (resolving against both `WebIdlStore` and
//!   table-internal parents), `[SecureContext]` HTTP↔HTTPS warm-reuse gating,
//!   Worker isolation, and `MobileIOS` Safari pruning.

mod extras;
mod table;

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{
    define_on_global, get_prop, throw_dom_exception, throw_type_error, v8_str,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::stealth::DeviceClass;
use deno_core::{v8, JsRuntime};
use extras::{ALIAS_SPECS, NODE_FILTER_CONSTS, WINDOW_ON_HANDLERS};
use std::collections::HashMap;
use table::{StubSpec, STUB_SPECS};

/// Isolate-level cache of `FunctionTemplate`s for table-driven surface stubs
/// and global helper callbacks (zero instance-held JS values, zero GC cycles).
struct SurfaceStubCache {
    is_worker: bool,
    templates: HashMap<&'static str, v8::Global<v8::FunctionTemplate>>,
    node_filter: Option<v8::Global<v8::FunctionTemplate>>,
    wk_req_fs: Option<v8::Global<v8::FunctionTemplate>>,
    wk_res_url: Option<v8::Global<v8::FunctionTemplate>>,
    wk_req_fs_sync: Option<v8::Global<v8::FunctionTemplate>>,
    wk_res_url_sync: Option<v8::Global<v8::FunctionTemplate>>,
}

#[derive(Debug, Clone, Copy)]
struct RealmFlags {
    is_secure: bool,
    is_ios: bool,
}

fn read_realm_flags(scope: &v8::PinScope) -> RealmFlags {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    if let Some(st) = op_state.try_borrow::<StealthState>() {
        let is_ios = st
            .profile
            .as_ref()
            .is_some_and(|p| matches!(p.device_class, DeviceClass::MobileIOS));
        RealmFlags {
            is_secure: st.is_secure_context,
            is_ios,
        }
    } else {
        RealmFlags {
            is_secure: true,
            is_ios: false,
        }
    }
}

fn is_worker_isolate(scope: &v8::PinScope) -> bool {
    scope
        .get_slot::<SurfaceStubCache>()
        .is_some_and(|c| c.is_worker)
}

/// Map the 16 native Wave 1–9 `WebIdlStore` parent names referenced by
/// [`STUB_SPECS`] directly to their [`InterfaceId`].
fn parent_interface_id(name: &str) -> Option<InterfaceId> {
    match name {
        "AbortController" => Some(InterfaceId::AbortController),
        "AbortSignal" => Some(InterfaceId::AbortSignal),
        "AudioNode" => Some(InterfaceId::AudioNode),
        "AudioScheduledSourceNode" => Some(InterfaceId::AudioScheduledSourceNode),
        "CSSRule" => Some(InterfaceId::CssRule),
        "CSSStyleDeclaration" => Some(InterfaceId::CssStyleDeclaration),
        "Credential" => Some(InterfaceId::Credential),
        "DOMException" => Some(InterfaceId::DomException),
        "Event" => Some(InterfaceId::Event),
        "EventTarget" => Some(InterfaceId::EventTarget),
        "MediaStreamTrack" => Some(InterfaceId::MediaStreamTrack),
        "PerformanceEntry" => Some(InterfaceId::PerformanceEntry),
        "Screen" => Some(InterfaceId::Screen),
        "SpeechSynthesisEvent" => Some(InterfaceId::SpeechSynthesisEvent),
        "UIEvent" => Some(InterfaceId::UiEvent),
        "WritableStream" => Some(InterfaceId::WritableStream),
        _ => None,
    }
}

/// Shared native constructor callback for all table-driven surface stubs.
fn illegal_stub_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let name = args
        .data()
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "Interface".to_string());
    throw_type_error(
        scope,
        &format!("Failed to construct '{name}': Illegal constructor"),
    );
}

fn node_filter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(scope, "Illegal constructor");
}

fn invoke_fs_error_cb(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    err_idx: i32,
    msg: &str,
    dom_name: &str,
) {
    let Ok(err_cb) = v8::Local::<v8::Function>::try_from(args.get(err_idx)) else {
        return;
    };
    let Some(ex) = new_dom_exception(scope, msg, dom_name) else {
        return;
    };
    fn run_err<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: v8::FunctionCallbackArguments<'s>,
        _rv: v8::ReturnValue,
    ) {
        if let Ok(pair) = v8::Local::<v8::Array>::try_from(args.data()) {
            if let (Some(f), Some(ex)) = (
                pair.get_index(scope, 0)
                    .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok()),
                pair.get_index(scope, 1),
            ) {
                let u = v8::undefined(scope);
                v8::tc_scope!(let tc, scope);
                let _ = f.call(tc, u.into(), &[ex]);
            }
        }
    }
    let pair = v8::Array::new_with_elements(scope, &[err_cb.into(), ex.into()]);
    if let Some(task) = v8::Function::builder(run_err)
        .length(0)
        .data(pair.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        scope.enqueue_microtask(task);
    }
}

fn wk_req_fs_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    invoke_fs_error_cb(
        scope,
        &args,
        3,
        "Certain files cannot be accessed within a Web application.",
        "SecurityError",
    );
}

fn wk_res_url_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    invoke_fs_error_cb(
        scope,
        &args,
        2,
        "A requested file or directory could not be found at the time an operation was processed.",
        "NotFoundError",
    );
}

fn wk_req_fs_sync_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_dom_exception(
        scope,
        "Certain files cannot be accessed within a Web application.",
        "SecurityError",
    );
}

fn wk_res_url_sync_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_dom_exception(
        scope,
        "A requested file or directory could not be found at the time an operation was processed.",
        "NotFoundError",
    );
}

fn build_node_filter_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let tmpl = v8::FunctionTemplate::builder(node_filter_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(name) = v8_str(scope, "NodeFilter") {
        tmpl.set_class_name(name);
    }
    for &(cname, cval) in NODE_FILTER_CONSTS {
        if let Some(k) = v8_str(scope, cname) {
            let v = v8::Integer::new_from_unsigned(scope, cval);
            tmpl.set_with_attr(
                k.into(),
                v.into(),
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
            );
        }
    }
    tmpl
}

fn build_non_ctor_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    length: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let tmpl = v8::FunctionTemplate::builder(cb)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(n) = v8_str(scope, name) {
        tmpl.set_class_name(n);
    }
    tmpl
}

fn get_stub_template<'s>(
    scope: &v8::PinScope<'s, '_>,
    name: &str,
) -> Option<v8::Local<'s, v8::FunctionTemplate>> {
    let global_tmpl = scope.get_slot::<SurfaceStubCache>()?.templates.get(name)?;
    Some(v8::Local::new(scope, global_tmpl))
}

fn ensure_templates(scope: &mut v8::PinScope, is_worker: bool) -> bool {
    if scope.get_slot::<SurfaceStubCache>().is_some() {
        return false;
    }

    // Build all table templates once per isolate in topological order so every
    // parent template (both native `WebIdlStore` parents and table-internal
    // parents, including `CSSTransformComponent` for Worker `CSSSkewX/Y`) is
    // wired via `tmpl.inherit(parent_tmpl)` before its children.
    let mut local_map: HashMap<&'static str, v8::Local<v8::FunctionTemplate>> =
        HashMap::with_capacity(STUB_SPECS.len());
    let mut global_map: HashMap<&'static str, v8::Global<v8::FunctionTemplate>> =
        HashMap::with_capacity(STUB_SPECS.len());
    let tag_sym = v8::Symbol::get_to_string_tag(scope);

    for spec in STUB_SPECS {
        let Some(name_v8) = v8_str(scope, spec.name) else {
            continue;
        };
        let tmpl = v8::FunctionTemplate::builder(illegal_stub_ctor)
            .length(spec.length)
            .data(name_v8.into())
            .build(scope);
        tmpl.set_class_name(name_v8);
        tmpl.prototype_template(scope).set_with_attr(
            tag_sym.into(),
            name_v8.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
        tmpl.read_only_prototype();

        if !spec.parent.is_empty() {
            let parent_tmpl = parent_interface_id(spec.parent)
                .and_then(|id| WebIdlStore::get_template(scope, id))
                .or_else(|| local_map.get(spec.parent).copied());
            if let Some(pt) = parent_tmpl {
                tmpl.inherit(pt);
            }
        }

        local_map.insert(spec.name, tmpl);
        global_map.insert(spec.name, v8::Global::new(scope, tmpl));
    }

    let nf = build_node_filter_template(scope);
    let req_fs = build_non_ctor_template(scope, "webkitRequestFileSystem", 3, wk_req_fs_cb);
    let res_url =
        build_non_ctor_template(scope, "webkitResolveLocalFileSystemURL", 2, wk_res_url_cb);
    let req_fs_sync =
        build_non_ctor_template(scope, "webkitRequestFileSystemSync", 2, wk_req_fs_sync_cb);
    let res_url_sync = build_non_ctor_template(
        scope,
        "webkitResolveLocalFileSystemSyncURL",
        1,
        wk_res_url_sync_cb,
    );

    let cache = SurfaceStubCache {
        is_worker,
        templates: global_map,
        node_filter: Some(v8::Global::new(scope, nf)),
        wk_req_fs: Some(v8::Global::new(scope, req_fs)),
        wk_res_url: Some(v8::Global::new(scope, res_url)),
        wk_req_fs_sync: Some(v8::Global::new(scope, req_fs_sync)),
        wk_res_url_sync: Some(v8::Global::new(scope, res_url_sync)),
    };
    scope.set_slot(cache);
    true
}

fn install_single_stub(scope: &mut v8::PinScope, spec: &StubSpec) {
    let global = scope.get_current_context().global(scope);
    if get_prop(scope, global, spec.name).is_some_and(|v| !v.is_undefined()) {
        return;
    }
    let Some(tmpl) = get_stub_template(scope, spec.name) else {
        return;
    };
    let Some(func) = tmpl.get_function(scope) else {
        return;
    };
    if let Some(name_v8) = v8_str(scope, spec.name) {
        func.set_name(name_v8);
    }
    if !spec.parent.is_empty() {
        let parent_ctor = parent_interface_id(spec.parent)
            .and_then(|id| WebIdlStore::get_constructor(scope, id))
            .or_else(|| {
                get_stub_template(scope, spec.parent).and_then(|pt| pt.get_function(scope))
            });
        if let Some(pctor) = parent_ctor {
            let _ = func.set_prototype(scope, pctor.into());
        }
    }
    define_on_global(scope, spec.name, func.into());
}

fn install_cached_fn(
    scope: &mut v8::PinScope,
    name: &str,
    getter: impl FnOnce(&SurfaceStubCache) -> Option<&v8::Global<v8::FunctionTemplate>>,
    enumerable: bool,
) {
    let global = scope.get_current_context().global(scope);
    if get_prop(scope, global, name).is_some_and(|v| !v.is_undefined()) {
        return;
    }
    let tmpl = {
        let Some(tmpl_g) = scope.get_slot::<SurfaceStubCache>().and_then(getter) else {
            return;
        };
        v8::Local::new(scope, tmpl_g)
    };
    let Some(func) = tmpl.get_function(scope) else {
        return;
    };
    let Some(name_v8) = v8_str(scope, name) else {
        return;
    };
    func.set_name(name_v8);
    let attr = if enumerable {
        v8::PropertyAttribute::NONE
    } else {
        v8::PropertyAttribute::DONT_ENUM
    };
    let _ = global.define_own_property(scope, name_v8.into(), func.into(), attr);
}

fn install_window_on_handlers(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let null_v: v8::Local<v8::Value> = v8::null(scope).into();
    for &handler in WINDOW_ON_HANDLERS {
        let Some(k) = v8_str(scope, handler) else {
            continue;
        };
        if global.has_own_property(scope, k.into()) != Some(true) {
            let _ =
                global.define_own_property(scope, k.into(), null_v, v8::PropertyAttribute::NONE);
        }
    }
}

fn apply_gating_impl(scope: &mut v8::PinScope, is_secure: bool, is_ios: bool) {
    let is_worker = is_worker_isolate(scope);
    let global = scope.get_current_context().global(scope);

    for spec in STUB_SPECS {
        let in_realm = if is_worker {
            spec.is_worker()
        } else {
            spec.is_window()
        };
        if !in_realm {
            continue;
        }
        let expose = (!spec.is_secure() || is_secure) && !(spec.is_ios_hidden() && is_ios);
        if expose {
            install_single_stub(scope, spec);
        } else if let Some(k) = v8_str(scope, spec.name) {
            let _ = global.delete(scope, k.into());
        }
    }

    if !is_worker {
        for alias in ALIAS_SPECS {
            let expose = !(alias.ios_hidden && is_ios);
            if expose {
                if get_prop(scope, global, alias.alias).is_none_or(|v| v.is_undefined()) {
                    if let Some(target_v) =
                        get_prop(scope, global, alias.target).filter(|v| v.is_function())
                    {
                        define_on_global(scope, alias.alias, target_v);
                    }
                }
            } else if let Some(k) = v8_str(scope, alias.alias) {
                let _ = global.delete(scope, k.into());
            }
        }
    }
}

fn surface_stubs_context_hook(scope: &mut v8::PinScope) {
    let is_worker = is_worker_isolate(scope);
    let flags = read_realm_flags(scope);

    apply_gating_impl(scope, flags.is_secure, flags.is_ios);

    if !is_worker {
        install_cached_fn(scope, "NodeFilter", |c| c.node_filter.as_ref(), false);
        install_window_on_handlers(scope);
    }
    install_cached_fn(
        scope,
        "webkitRequestFileSystem",
        |c| c.wk_req_fs.as_ref(),
        true,
    );
    install_cached_fn(
        scope,
        "webkitResolveLocalFileSystemURL",
        |c| c.wk_res_url.as_ref(),
        true,
    );
    if is_worker {
        install_cached_fn(
            scope,
            "webkitRequestFileSystemSync",
            |c| c.wk_req_fs_sync.as_ref(),
            true,
        );
        install_cached_fn(
            scope,
            "webkitResolveLocalFileSystemSyncURL",
            |c| c.wk_res_url_sync.as_ref(),
            true,
        );
    }
}

/// Build isolate-cached surface stub templates and install all matching Chrome
/// 148 constructors, aliases, `NodeFilter`, `webkit*FileSystem*` helpers, and
/// Window `on*` slots into the current realm (and future child iframe realms).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    let created = ensure_templates(scope, is_worker);
    surface_stubs_context_hook(scope);
    if created {
        WebIdlStore::register_context_hook(scope, surface_stubs_context_hook);
    }
}

/// Apply `[SecureContext]` gating (and current profile pruning) across all
/// table-driven surface stubs, cleanly deleting on HTTP and restoring on HTTPS
/// warm reuse.
pub fn apply_secure_context(scope: &mut v8::PinScope, is_secure: bool) {
    if scope.get_slot::<SurfaceStubCache>().is_none() {
        return;
    }
    let flags = read_realm_flags(scope);
    apply_gating_impl(scope, is_secure, flags.is_ios);
}

/// Re-apply profile-conditional pruning (`MobileIOS` declined APIs & aliases)
/// using the current `StealthState`.
pub fn apply_profile_gating(scope: &mut v8::PinScope) {
    if scope.get_slot::<SurfaceStubCache>().is_none() {
        return;
    }
    let flags = read_realm_flags(scope);
    apply_gating_impl(scope, flags.is_secure, flags.is_ios);
}

/// Re-synchronize `[SecureContext]` & profile-gated surface stubs on warm page
/// reuse (`Page::reset_for_reuse`).
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    if scope.get_slot::<SurfaceStubCache>().is_none() {
        return;
    }
    let flags = read_realm_flags(scope);
    apply_gating_impl(scope, flags.is_secure, flags.is_ios);
    if !is_worker_isolate(scope) {
        install_cached_fn(scope, "NodeFilter", |c| c.node_filter.as_ref(), false);
        install_window_on_handlers(scope);
    }
}
