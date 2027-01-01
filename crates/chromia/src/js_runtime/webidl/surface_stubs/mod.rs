//! Wave 10 Slice A: Anti-bloat table-driven native V8 WebIDL surface stub
//! registry, legacy `webkit*` aliases/callbacks, W3C `NodeFilter`, and Window
//! `on*` event handler slots (retiring `interfaces_bootstrap.js`).
//!
//! Architecture & GC safety (Track N1 Lazy Fast-Boot):
//! - Zero `InterfaceId` enum bloat: all ~401 remaining Chrome 148 constructors
//!   live in a single compact static table (`table::STUB_SPECS`).
//! - Zero boot-time `FunctionTemplate` allocations: every exposed stub, legacy
//!   `webkit*` alias, `NodeFilter`, and `webkit*FileSystem*` helper is
//!   registered via `v8::Object::set_lazy_data_property_with_data` and built
//!   on-demand on first JS access (caching its `v8::FunctionTemplate` in
//!   `SurfaceStubCache` for child iframe realms).
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` GC-cycle
//!   roots, zero per-child-realm `FunctionTemplate` allocations.
//! - Every materialized constructor is a genuine V8 API `FunctionTemplate`
//!   (`[native code]`), with exact Chrome 148 `length`, `name`,
//!   `Symbol.toStringTag`, prototype & constructor inheritance chains
//!   (resolving against both `WebIdlStore` and table-internal parents),
//!   `[SecureContext]` HTTP↔HTTPS warm-reuse gating, Worker isolation, and
//!   `MobileIOS` Safari pruning.

mod extras;
mod table;

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{
    get_prop, instantiate_interface_ctor, throw_dom_exception, throw_type_error, v8_str,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::stealth::DeviceClass;
use deno_core::{JsRuntime, v8};
use extras::{ALIAS_SPECS, NODE_FILTER_CONSTS, WINDOW_ON_HANDLERS};
use std::collections::HashMap;
use table::{STUB_SPECS, StubSpec};

/// Isolate-level on-demand cache of `FunctionTemplate`s for table-driven
/// surface stubs and global helper callbacks (starts EMPTY at boot; zero
/// instance-held JS values, zero GC cycles).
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

fn alias_native_target_id(target: &str) -> Option<InterfaceId> {
    match target {
        "MediaStream" => Some(InterfaceId::MediaStream),
        "RTCPeerConnection" => Some(InterfaceId::RtcPeerConnection),
        _ => None,
    }
}

fn spec_index_by_name(name: &str) -> Option<usize> {
    STUB_SPECS.iter().position(|s| s.name == name)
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
        if let Ok(pair) = v8::Local::<v8::Array>::try_from(args.data())
            && let (Some(f), Some(ex)) = (
                pair.get_index(scope, 0)
                    .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok()),
                pair.get_index(scope, 1),
            )
        {
            let u = v8::undefined(scope);
            v8::tc_scope!(let tc, scope);
            let _ = f.call(tc, u.into(), &[ex]);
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

fn ensure_cache(scope: &mut v8::PinScope, is_worker: bool) -> bool {
    if scope.get_slot::<SurfaceStubCache>().is_some() {
        return false;
    }
    scope.set_slot(SurfaceStubCache {
        is_worker,
        templates: HashMap::new(),
        node_filter: None,
        wk_req_fs: None,
        wk_res_url: None,
        wk_req_fs_sync: None,
        wk_res_url_sync: None,
    });
    true
}

/// Build (or return cached) `FunctionTemplate` for `STUB_SPECS[idx]`,
/// recursively ensuring its parent template (either in `WebIdlStore` or in
/// `SurfaceStubCache`) exists first.
fn ensure_stub_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    idx: usize,
) -> Option<v8::Local<'s, v8::FunctionTemplate>> {
    let spec = STUB_SPECS.get(idx)?;
    if let Some(existing) = scope
        .get_slot::<SurfaceStubCache>()
        .and_then(|c| c.templates.get(spec.name))
    {
        return Some(v8::Local::new(scope, existing));
    }

    let parent_tmpl = if !spec.parent.is_empty() {
        if let Some(parent_id) = parent_interface_id(spec.parent) {
            crate::js_runtime::webidl::lazy::ensure_interface_template(scope, parent_id);
            WebIdlStore::get_template(scope, parent_id)
        } else if let Some(p_idx) = spec_index_by_name(spec.parent) {
            ensure_stub_template(scope, p_idx)
        } else {
            None
        }
    } else {
        None
    };

    let name_v8 = v8_str(scope, spec.name)?;
    let tmpl = v8::FunctionTemplate::builder(illegal_stub_ctor)
        .length(spec.length)
        .data(name_v8.into())
        .build(scope);
    tmpl.set_class_name(name_v8);
    let tag_sym = v8::Symbol::get_to_string_tag(scope);
    tmpl.prototype_template(scope).set_with_attr(
        tag_sym.into(),
        name_v8.into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
    );
    tmpl.read_only_prototype();
    if let Some(pt) = parent_tmpl {
        tmpl.inherit(pt);
    }

    let global_tmpl = v8::Global::new(scope, tmpl);
    if let Some(cache) = scope.get_slot_mut::<SurfaceStubCache>() {
        cache.templates.insert(spec.name, global_tmpl);
    }
    Some(tmpl)
}

/// Instantiate `STUB_SPECS[idx]` in the current context with its full WebIDL
/// constructor prototype chain wired (`Object.getPrototypeOf(Sub) === Super`),
/// WITHOUT touching `globalThis`.
fn instantiate_stub_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    idx: usize,
) -> Option<v8::Local<'s, v8::Function>> {
    let spec: &StubSpec = STUB_SPECS.get(idx)?;
    let parent_ctor = if !spec.parent.is_empty() {
        if let Some(parent_id) = parent_interface_id(spec.parent) {
            instantiate_interface_ctor(scope, parent_id)
        } else if let Some(p_idx) = spec_index_by_name(spec.parent) {
            instantiate_stub_ctor(scope, p_idx)
        } else {
            None
        }
    } else {
        None
    };

    let tmpl = ensure_stub_template(scope, idx)?;
    let func = tmpl.get_function(scope)?;
    if let Some(name_v8) = v8_str(scope, spec.name) {
        func.set_name(name_v8);
    }
    if let Some(pctor) = parent_ctor {
        let _ = func.set_prototype(scope, pctor.into());
    }
    if spec.name == "StorageBucketManager"
        && let Some(proto) = get_prop(scope, func.into(), "prototype")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        crate::js_runtime::webidl::navigator::attach_storage_bucket_manager_methods(scope, proto);
    }
    Some(func)
}

fn lazy_stub_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(idx) = args.data().uint32_value(scope).map(|v| v as usize) else {
        return;
    };
    let target_ctx = args
        .holder()
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let cs = &mut v8::ContextScope::new(scope, target_ctx);
    if let Some(func) = instantiate_stub_ctor(cs, idx) {
        rv.set(func.into());
    }
}

fn lazy_alias_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(idx) = args.data().uint32_value(scope).map(|v| v as usize) else {
        return;
    };
    let Some(alias) = ALIAS_SPECS.get(idx) else {
        return;
    };
    let target_ctx = args
        .holder()
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let cs = &mut v8::ContextScope::new(scope, target_ctx);
    let func = if let Some(id) = alias_native_target_id(alias.target) {
        instantiate_interface_ctor(cs, id)
    } else if let Some(spec_idx) = spec_index_by_name(alias.target) {
        instantiate_stub_ctor(cs, spec_idx)
    } else {
        let global = cs.get_current_context().global(cs);
        get_prop(cs, global, alias.target).and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    };
    if let Some(f) = func {
        rv.set(f.into());
    }
}

const HELPER_NODE_FILTER: u32 = 0;
const HELPER_WK_REQ_FS: u32 = 1;
const HELPER_WK_RES_URL: u32 = 2;
const HELPER_WK_REQ_FS_SYNC: u32 = 3;
const HELPER_WK_RES_URL_SYNC: u32 = 4;

fn ensure_helper_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: u32,
) -> Option<(&'static str, v8::Local<'s, v8::FunctionTemplate>)> {
    let name = match kind {
        HELPER_NODE_FILTER => "NodeFilter",
        HELPER_WK_REQ_FS => "webkitRequestFileSystem",
        HELPER_WK_RES_URL => "webkitResolveLocalFileSystemURL",
        HELPER_WK_REQ_FS_SYNC => "webkitRequestFileSystemSync",
        HELPER_WK_RES_URL_SYNC => "webkitResolveLocalFileSystemSyncURL",
        _ => return None,
    };
    let cached = scope
        .get_slot::<SurfaceStubCache>()
        .and_then(|c| match kind {
            HELPER_NODE_FILTER => c.node_filter.as_ref(),
            HELPER_WK_REQ_FS => c.wk_req_fs.as_ref(),
            HELPER_WK_RES_URL => c.wk_res_url.as_ref(),
            HELPER_WK_REQ_FS_SYNC => c.wk_req_fs_sync.as_ref(),
            HELPER_WK_RES_URL_SYNC => c.wk_res_url_sync.as_ref(),
            _ => None,
        });
    if let Some(g) = cached {
        return Some((name, v8::Local::new(scope, g)));
    }
    let tmpl = match kind {
        HELPER_NODE_FILTER => build_node_filter_template(scope),
        HELPER_WK_REQ_FS => build_non_ctor_template(scope, name, 3, wk_req_fs_cb),
        HELPER_WK_RES_URL => build_non_ctor_template(scope, name, 2, wk_res_url_cb),
        HELPER_WK_REQ_FS_SYNC => build_non_ctor_template(scope, name, 2, wk_req_fs_sync_cb),
        HELPER_WK_RES_URL_SYNC => build_non_ctor_template(scope, name, 1, wk_res_url_sync_cb),
        _ => return None,
    };
    let g = v8::Global::new(scope, tmpl);
    if let Some(c) = scope.get_slot_mut::<SurfaceStubCache>() {
        match kind {
            HELPER_NODE_FILTER => c.node_filter = Some(g),
            HELPER_WK_REQ_FS => c.wk_req_fs = Some(g),
            HELPER_WK_RES_URL => c.wk_res_url = Some(g),
            HELPER_WK_REQ_FS_SYNC => c.wk_req_fs_sync = Some(g),
            HELPER_WK_RES_URL_SYNC => c.wk_res_url_sync = Some(g),
            _ => {}
        }
    }
    Some((name, tmpl))
}

fn lazy_helper_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(kind) = args.data().uint32_value(scope) else {
        return;
    };
    let target_ctx = args
        .holder()
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let cs = &mut v8::ContextScope::new(scope, target_ctx);
    let Some((name, tmpl)) = ensure_helper_template(cs, kind) else {
        return;
    };
    let Some(func) = tmpl.get_function(cs) else {
        return;
    };
    if let Some(name_v8) = v8_str(cs, name) {
        func.set_name(name_v8);
    }
    rv.set(func.into());
}

#[inline]
fn v8_ascii_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
) -> Option<v8::Local<'s, v8::String>> {
    v8::String::new_from_one_byte(scope, name.as_bytes(), v8::NewStringType::Internalized)
}

fn register_lazy_helper(
    scope: &mut v8::PinScope,
    global: v8::Local<v8::Object>,
    name: &str,
    kind: u32,
    enumerable: bool,
) {
    let Some(k) = v8_ascii_key(scope, name) else {
        return;
    };
    if global.has_own_property(scope, k.into()) == Some(true) {
        return;
    }
    let data = v8::Integer::new_from_unsigned(scope, kind);
    let attr = if enumerable {
        v8::PropertyAttribute::NONE
    } else {
        v8::PropertyAttribute::DONT_ENUM
    };
    let _ = global.set_lazy_data_property_with_data(
        scope,
        k.into(),
        lazy_helper_getter,
        data.into(),
        attr,
        v8::SideEffectType::HasNoSideEffect,
        v8::SideEffectType::HasSideEffect,
    );
}

fn install_window_on_handlers(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let null_v: v8::Local<v8::Value> = v8::null(scope).into();
    for &handler in WINDOW_ON_HANDLERS {
        let Some(k) = v8_ascii_key(scope, handler) else {
            continue;
        };
        if global.has_own_property(scope, k.into()) != Some(true) {
            let _ =
                global.define_own_property(scope, k.into(), null_v, v8::PropertyAttribute::NONE);
        }
    }
}

fn apply_gating_impl(scope: &mut v8::PinScope, is_secure: bool, is_ios: bool, fresh_realm: bool) {
    let is_worker = is_worker_isolate(scope);
    let global = scope.get_current_context().global(scope);

    for (idx, spec) in STUB_SPECS.iter().enumerate() {
        let in_realm = if is_worker {
            spec.is_worker()
        } else {
            spec.is_window()
        };
        if !in_realm {
            continue;
        }
        let expose = (!spec.is_secure() || is_secure) && !(spec.is_ios_hidden() && is_ios);
        if !expose && fresh_realm {
            continue;
        }
        let Some(k) = v8_ascii_key(scope, spec.name) else {
            continue;
        };
        if expose {
            if global.has_own_property(scope, k.into()) != Some(true) {
                let data = v8::Integer::new_from_unsigned(scope, idx as u32);
                let _ = global.set_lazy_data_property_with_data(
                    scope,
                    k.into(),
                    lazy_stub_getter,
                    data.into(),
                    v8::PropertyAttribute::DONT_ENUM,
                    v8::SideEffectType::HasNoSideEffect,
                    v8::SideEffectType::HasSideEffect,
                );
            }
        } else if global.has_own_property(scope, k.into()) == Some(true) {
            let _ = global.delete(scope, k.into());
        }
    }

    if !is_worker {
        for (idx, alias) in ALIAS_SPECS.iter().enumerate() {
            let expose = !(alias.ios_hidden && is_ios);
            if !expose && fresh_realm {
                continue;
            }
            let Some(k) = v8_ascii_key(scope, alias.alias) else {
                continue;
            };
            if expose {
                if global.has_own_property(scope, k.into()) != Some(true) {
                    let data = v8::Integer::new_from_unsigned(scope, idx as u32);
                    let _ = global.set_lazy_data_property_with_data(
                        scope,
                        k.into(),
                        lazy_alias_getter,
                        data.into(),
                        v8::PropertyAttribute::DONT_ENUM,
                        v8::SideEffectType::HasNoSideEffect,
                        v8::SideEffectType::HasSideEffect,
                    );
                }
            } else if global.has_own_property(scope, k.into()) == Some(true) {
                let _ = global.delete(scope, k.into());
            }
        }
    }
}

fn surface_stubs_context_hook(scope: &mut v8::PinScope) {
    let is_worker = is_worker_isolate(scope);
    let flags = read_realm_flags(scope);
    let global = scope.get_current_context().global(scope);

    apply_gating_impl(scope, flags.is_secure, flags.is_ios, true);

    if !is_worker {
        register_lazy_helper(scope, global, "NodeFilter", HELPER_NODE_FILTER, false);
        install_window_on_handlers(scope);
    }
    register_lazy_helper(
        scope,
        global,
        "webkitRequestFileSystem",
        HELPER_WK_REQ_FS,
        true,
    );
    register_lazy_helper(
        scope,
        global,
        "webkitResolveLocalFileSystemURL",
        HELPER_WK_RES_URL,
        true,
    );
    if is_worker {
        register_lazy_helper(
            scope,
            global,
            "webkitRequestFileSystemSync",
            HELPER_WK_REQ_FS_SYNC,
            true,
        );
        register_lazy_helper(
            scope,
            global,
            "webkitResolveLocalFileSystemSyncURL",
            HELPER_WK_RES_URL_SYNC,
            true,
        );
    }
}

/// Register lazy native Chrome 148 surface stub descriptors, aliases,
/// `NodeFilter`, `webkit*FileSystem*` helpers, and Window `on*` slots into the
/// current realm (and future child iframe realms).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    let created = ensure_cache(scope, is_worker);
    surface_stubs_context_hook(scope);
    if created {
        WebIdlStore::register_context_hook(scope, surface_stubs_context_hook);
    }
}

/// Apply `[SecureContext]` gating (and current profile pruning) across all
/// table-driven surface stubs, cleanly deleting on HTTP and restoring lazy
/// descriptors on HTTPS warm reuse without eagerly materializing templates.
pub fn apply_secure_context(scope: &mut v8::PinScope, is_secure: bool) {
    if scope.get_slot::<SurfaceStubCache>().is_none() {
        return;
    }
    let flags = read_realm_flags(scope);
    apply_gating_impl(scope, is_secure, flags.is_ios, false);
}

/// Re-apply profile-conditional pruning (`MobileIOS` declined APIs & aliases)
/// using the current `StealthState`.
pub fn apply_profile_gating(scope: &mut v8::PinScope) {
    if scope.get_slot::<SurfaceStubCache>().is_none() {
        return;
    }
    let flags = read_realm_flags(scope);
    apply_gating_impl(scope, flags.is_secure, flags.is_ios, false);
}

/// Re-synchronize `[SecureContext]` & profile-gated surface stubs on warm page
/// reuse (`Page::reset_for_reuse`).
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    if scope.get_slot::<SurfaceStubCache>().is_none() {
        return;
    }
    let flags = read_realm_flags(scope);
    apply_gating_impl(scope, flags.is_secure, flags.is_ios, false);
    if !is_worker_isolate(scope) {
        let global = scope.get_current_context().global(scope);
        register_lazy_helper(scope, global, "NodeFilter", HELPER_NODE_FILTER, false);
        install_window_on_handlers(scope);
    }
}
