//! Native V8 SPA dynamic resource loader, `_chromia` DOM bridge,
//! `__resetDomRegistries`, and Worker / SharedWorker helpers.
//!
//! Replaces `spa_compat_bootstrap.js` and `dom_bootstrap.js`'s `_onNodeInserted`,
//! `_chromia` bridge, and `__resetDomRegistries` natively in Rust with:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - Captured pristine `Deno.core` ops via [`WebIdlStore::capture_deno_op`] /
//!   [`WebIdlStore::capture_deno_core_fn`] so every loader and Worker helper
//!   works seamlessly after `cleanup_bootstrap.js` strips `globalThis.Deno`.
//! - Pure-POD per-isolate [`SpaLoaderState`] (`sync_fetch_in_flight`,
//!   `sync_eval_depth <= 4`, `on_node_inserted_depth <= 64`,
//!   `loaded_stylesheet_links` dedup set) reset cleanly on warm page reuse.

mod async_loaders;
mod worker_bridge;

use super::arena_ops::{child_node_ids, get_attr, has_attr, with_dom, with_dom_state};
use super::wrapper::{try_node_id, wrap_node};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    define_on_global, delete_private, get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::WebIdlStore;
use crate::js_runtime::webidl::{navigation, observers};
use deno_core::v8;
use std::collections::HashSet;

const PRIV_CURRENT_SCRIPT: &str = "__bo_current_script__";
pub(super) const PRIV_DYNAMIC_IMPORT_FN: &str = "__bo_dynamic_import_fn__";

const OP_NET_FETCH_SYNC: &str = "__bo_op_net_fetch_sync__";
pub(super) const OP_BLOB_FETCH_TEXT: &str = "__bo_op_blob_fetch_text__";
pub(super) const OP_WORKER_SYNC_FETCH: &str = "__bo_op_worker_sync_fetch__";
pub(super) const OP_WORKER_SPAWN: &str = "__bo_op_worker_spawn__";
pub(super) const OP_WORKER_AWAIT_MSG: &str = "__bo_op_worker_await_msg__";
pub(super) const OP_WORKER_POST: &str = "__bo_op_worker_post__";
pub(super) const OP_WORKER_TERMINATE: &str = "__bo_op_worker_terminate__";
pub(super) const CORE_UNREF_OP_PROMISE: &str = "__bo_core_unref_op_promise__";

const MAX_SYNC_EVAL_DEPTH: u32 = 4;
const MAX_NODE_INSERT_DEPTH: u32 = 64;

const RECURSIVE_TRACKERS: &[&str] = &[
    "mc.yandex.ru/metrika/tag.js",
    "mc.yandex.ru/metrika/watch.js",
    "mc.yandex.ru/webvisor/",
];

/// Pure-POD per-isolate SPA dynamic-loading state (zero `v8::Global` roots).
#[derive(Default)]
pub(super) struct SpaLoaderState {
    pub(super) generation: u64,
    pub(super) sync_fetch_in_flight: HashSet<String>,
    pub(super) sync_eval_depth: u32,
    pub(super) on_node_inserted_depth: u32,
    pub(super) loaded_stylesheet_links: HashSet<u32>,
}

pub(super) fn current_generation(scope: &v8::PinScope) -> u64 {
    WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope)
        .map(|rc| rc.borrow().generation)
        .unwrap_or(0)
}

pub(super) fn is_current_generation(scope: &v8::PinScope, captured_gen: f64) -> bool {
    (current_generation(scope) as f64) == captured_gen
}

pub(super) fn get_or_create_chromia<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_prop(scope, global, "_chromia") {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let null_proto = v8::null(scope);
    let obj = v8::Object::with_prototype_and_properties(scope, null_proto.into(), &[], &[]);
    let key = v8_str(scope, "_chromia")?;
    let _ = global.define_own_property(
        scope,
        key.into(),
        obj.into(),
        v8::PropertyAttribute::DONT_ENUM,
    );
    Some(obj)
}

pub(super) fn adjust_pending_scripts(scope: &mut v8::PinScope, delta: i32) {
    let Some(bo) = get_or_create_chromia(scope) else {
        return;
    };
    let cur = get_prop(scope, bo, "__pendingScripts")
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(0);
    let next = (cur + delta).max(0);
    if let Some(k) = v8_str(scope, "__pendingScripts") {
        let v = v8::Integer::new(scope, next);
        let _ = bo.set(scope, k.into(), v.into());
    }
}

/// Read the active classic `<script>` element wrapper for `document.currentScript`.
pub(crate) fn get_current_script<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    get_private(scope, global, PRIV_CURRENT_SCRIPT).filter(|v| !v.is_undefined())
}

/// Set or clear the active classic `<script>` element wrapper (`PRIV_CURRENT_SCRIPT`).
pub(crate) fn set_current_script(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) {
    let global = scope.get_current_context().global(scope);
    if val.is_null_or_undefined() {
        delete_private(scope, global, PRIV_CURRENT_SCRIPT);
    } else {
        set_private(scope, global, PRIV_CURRENT_SCRIPT, val);
    }
}

/// Synchronously fetch `url` text via captured `op_net_fetch_sync` (respects
/// `data:` decoding, CSP `script-src-elem`, per-page sync-fetch budget, and
/// isolated proxy/cookies).
pub(crate) fn sync_fetch_text(scope: &mut v8::PinScope, url: &str, referer: &str) -> String {
    let Some(op_fn) = WebIdlStore::get_captured_fn(scope, OP_NET_FETCH_SYNC) else {
        return String::new();
    };
    let (Some(u), Some(r)) = (v8_str(scope, url), v8_str(scope, referer)) else {
        return String::new();
    };
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    v8::tc_scope!(let tc, scope);
    op_fn
        .call(tc, recv, &[u.into(), r.into()])
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(tc))
        .unwrap_or_default()
}

pub(super) fn current_location_href(scope: &mut v8::PinScope) -> String {
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    get_prop(tc, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|l| get_prop(tc, l, "href"))
        .and_then(|v| to_rust_string(tc, v))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "about:blank".to_string())
}

pub(super) fn resolve_url_against_location(scope: &mut v8::PinScope, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "http:",
        "https:",
        "data:",
        "blob:",
        "javascript:",
        "about:",
        "mailto:",
        "tel:",
        "view-source:",
    ] {
        if lower.starts_with(prefix) {
            return trimmed.to_string();
        }
    }
    let base = current_location_href(scope);
    if let Ok(base_url) = url::Url::parse(&base) {
        if let Ok(joined) = base_url.join(trimmed) {
            return joined.into();
        }
    }
    trimmed.to_string()
}

pub(super) fn eval_classic_script(
    scope: &mut v8::PinScope,
    script_el: v8::Local<v8::Object>,
    code: &str,
    label: &str,
) {
    let prev = get_current_script(scope).unwrap_or_else(|| v8::null(scope).into());
    set_current_script(scope, script_el.into());
    if let Some(src) = v8_str(scope, code) {
        v8::tc_scope!(let tc, scope);
        let ran = v8::Script::compile(tc, src, None).and_then(|s| s.run(tc));
        if ran.is_none() && tc.has_caught() {
            if let Some(exc) = tc.exception() {
                async_loaders::record_script_error(tc, exc, label);
            }
        }
    }
    set_current_script(scope, prev);
}

// ---------------------------------------------------------------------------
// Native `on_node_inserted` (replaces `dom_bootstrap.js::_onNodeInserted`)
// ---------------------------------------------------------------------------

/// Execute dynamically inserted `<script>` (classic inline/sync/async & ES
/// module) and `<link rel="stylesheet">` elements within `child_val`'s subtree.
pub(crate) fn on_node_inserted(
    scope: &mut v8::PinScope,
    child_val: v8::Local<v8::Value>,
    sync: bool,
) {
    let Ok(child_obj) = v8::Local::<v8::Object>::try_from(child_val) else {
        return;
    };
    let Some(state_rc) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) else {
        return;
    };
    {
        let mut st = state_rc.borrow_mut();
        if st.on_node_inserted_depth >= MAX_NODE_INSERT_DEPTH {
            return;
        }
        st.on_node_inserted_depth += 1;
    }

    on_node_inserted_inner(scope, child_obj, sync);

    let mut st = state_rc.borrow_mut();
    st.on_node_inserted_depth = st.on_node_inserted_depth.saturating_sub(1);
}

fn on_node_inserted_inner(scope: &mut v8::PinScope, child_obj: v8::Local<v8::Object>, sync: bool) {
    let Some(node_id) = try_node_id(scope, child_obj.into()) else {
        return;
    };
    let info = with_dom(scope, |dom| {
        let node = dom.get(NodeId::from_raw(node_id))?;
        let tag = node
            .as_element()
            .map(|e| e.name.local.to_ascii_lowercase())
            .unwrap_or_default();
        let script_type = if tag == "script" {
            get_attr(dom, node_id, "type")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        } else {
            String::new()
        };
        let nomodule = tag == "script" && has_attr(dom, node_id, "nomodule");
        let src = if tag == "script" {
            get_attr(dom, node_id, "src").unwrap_or_default()
        } else {
            String::new()
        };
        let text = if tag == "script" && src.is_empty() {
            dom.text_content(NodeId::from_raw(node_id))
        } else {
            String::new()
        };
        let children = child_node_ids(dom, node_id);
        Some((tag, script_type, nomodule, src, text, children))
    })
    .flatten();
    let Some((tag, script_type, nomodule, src, text, children)) = info else {
        return;
    };

    if tag == "link" {
        async_loaders::load_dynamic_stylesheet(scope, child_obj, node_id);
        return;
    }

    if tag == "script" {
        let is_module = script_type == "module";
        let is_js = script_type.is_empty()
            || is_module
            || matches!(
                script_type.as_str(),
                "text/javascript"
                    | "application/javascript"
                    | "text/ecmascript"
                    | "application/ecmascript"
            );
        if !is_js || (!is_module && nomodule) {
            return;
        }
        let src_trimmed = src.trim();
        if src_trimmed.is_empty() {
            if is_module {
                async_loaders::load_dynamic_module(scope, child_obj, None, Some(&text));
                return;
            }
            if !text.trim().is_empty() {
                eval_classic_script(scope, child_obj, &text, "inline");
            }
        } else {
            let full_url = resolve_url_against_location(scope, src_trimmed);
            if is_module {
                async_loaders::load_dynamic_module(scope, child_obj, Some(&full_url), None);
                return;
            }
            if RECURSIVE_TRACKERS.iter().any(|p| full_url.contains(p)) {
                async_loaders::fire_script_event(scope, child_obj, "load");
                return;
            }
            if sync {
                let Some(state_rc) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default)
                else {
                    return;
                };
                let base_url = full_url.split('?').next().unwrap_or(&full_url).to_string();
                let (in_flight, over_depth) = {
                    let st = state_rc.borrow();
                    (
                        st.sync_fetch_in_flight.contains(&base_url),
                        st.sync_eval_depth >= MAX_SYNC_EVAL_DEPTH,
                    )
                };
                if in_flight {
                    async_loaders::fire_script_event(scope, child_obj, "load");
                    return;
                }
                if over_depth {
                    async_loaders::run_async_classic_script(scope, child_obj, &full_url);
                    return;
                }
                {
                    let mut st = state_rc.borrow_mut();
                    st.sync_fetch_in_flight.insert(base_url.clone());
                    st.sync_eval_depth += 1;
                }
                let referer = current_location_href(scope);
                let code = sync_fetch_text(scope, &full_url, &referer);
                if !code.is_empty() {
                    eval_classic_script(scope, child_obj, &code, &full_url);
                    async_loaders::fire_script_event(scope, child_obj, "load");
                } else {
                    async_loaders::fire_script_event(scope, child_obj, "error");
                }
                {
                    let mut st = state_rc.borrow_mut();
                    st.sync_fetch_in_flight.remove(&base_url);
                    st.sync_eval_depth = st.sync_eval_depth.saturating_sub(1);
                }
            } else {
                async_loaders::run_async_classic_script(scope, child_obj, &full_url);
            }
        }
    }

    for kid_id in children {
        if let Some(kid_obj) = wrap_node(scope, kid_id) {
            on_node_inserted(scope, kid_obj.into(), sync);
        }
    }
}

// ---------------------------------------------------------------------------
// `_chromia` DOM bridge callbacks & `__resetDomRegistries`
// ---------------------------------------------------------------------------

fn chromia_get_node_id_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_null_or_undefined() {
        rv.set_int32(-1);
        return;
    }
    let global = scope.get_current_context().global(scope);
    if val.strict_equals(global.into()) {
        rv.set_int32(-999);
        return;
    }
    rv.set_int32(try_node_id(scope, val).map(|id| id as i32).unwrap_or(-1));
}

fn chromia_wrap_node_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_null_or_undefined() {
        rv.set_null();
        return;
    }
    let Some(raw) = val.int32_value(scope) else {
        return;
    };
    if raw < 0 {
        rv.set_null();
        return;
    }
    match wrap_node(scope, raw as u32) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn chromia_set_current_script_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_current_script(scope, args.get(0));
}

fn reset_dom_registries_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    navigation::reset_for_reuse(scope);
    observers::reset_for_reuse(scope);
    super::reset_wave8_for_reuse(scope);
}

fn set_fn_on_obj(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    len: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    if let (Some(k), Some(f)) = (
        v8_str(scope, name),
        v8::Function::builder(cb)
            .length(len)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        f.set_name(k);
        let _ = obj.set(scope, k.into(), f.into());
    }
}

/// Wire all native SPA loader, DOM bridge, and Worker helpers onto the active
/// `globalThis._chromia` object and install `globalThis.__resetDomRegistries`.
pub(crate) fn install_post_bootstrap(scope: &mut v8::PinScope) {
    if let Some(bo) = get_or_create_chromia(scope) {
        set_fn_on_obj(scope, bo, "_getNodeId", 1, chromia_get_node_id_cb);
        set_fn_on_obj(scope, bo, "_wrapNode", 1, chromia_wrap_node_cb);
        set_fn_on_obj(
            scope,
            bo,
            "_setCurrentScript",
            1,
            chromia_set_current_script_cb,
        );
        set_fn_on_obj(
            scope,
            bo,
            "__resolveWorkerUrl",
            1,
            worker_bridge::resolve_worker_url_cb,
        );
        set_fn_on_obj(
            scope,
            bo,
            "__resolveWorkerScript",
            1,
            worker_bridge::resolve_worker_script_cb,
        );
        set_fn_on_obj(
            scope,
            bo,
            "__awaitWorkerMessages",
            2,
            worker_bridge::await_worker_messages_cb,
        );
        set_fn_on_obj(
            scope,
            bo,
            "__initSharedWorker",
            3,
            worker_bridge::init_shared_worker_cb,
        );

        if get_prop(scope, bo, "__pendingScripts").is_none_or(|v| v.is_undefined()) {
            if let Some(k) = v8_str(scope, "__pendingScripts") {
                let zero = v8::Integer::new(scope, 0);
                let _ = bo.set(scope, k.into(), zero.into());
            }
        }
        if get_prop(scope, bo, "_baseUrl").is_none_or(|v| v.is_undefined()) {
            if let Some(base) =
                with_dom_state(scope, |ds| ds.base_url.as_ref().map(ToString::to_string)).flatten()
            {
                if let (Some(k), Some(v)) = (v8_str(scope, "_baseUrl"), v8_str(scope, &base)) {
                    let _ = bo.set(scope, k.into(), v.into());
                }
            }
        }
    }

    if let Some(f) = v8::Function::builder(reset_dom_registries_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        if let Some(n) = v8_str(scope, "__resetDomRegistries") {
            f.set_name(n);
        }
        define_on_global(scope, "__resetDomRegistries", f.into());
    }
}

/// Capture pristine `Deno.core` ops ahead of `cleanup_bootstrap.js` and
/// initialize per-isolate SPA loader state (Window realms only).
pub(crate) fn install(scope: &mut v8::PinScope) {
    let _ = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default);
    WebIdlStore::capture_deno_op(scope, OP_NET_FETCH_SYNC, "op_net_fetch_sync");
    WebIdlStore::capture_deno_op(scope, OP_BLOB_FETCH_TEXT, "op_blob_fetch_text");
    WebIdlStore::capture_deno_op(scope, OP_WORKER_SYNC_FETCH, "op_worker_sync_fetch");
    WebIdlStore::capture_deno_op(scope, OP_WORKER_SPAWN, "op_worker_spawn");
    WebIdlStore::capture_deno_op(scope, OP_WORKER_AWAIT_MSG, "op_worker_await_message");
    WebIdlStore::capture_deno_op(scope, OP_WORKER_POST, "op_worker_post_to_worker");
    WebIdlStore::capture_deno_op(scope, OP_WORKER_TERMINATE, "op_worker_terminate");
    WebIdlStore::capture_deno_core_fn(scope, CORE_UNREF_OP_PROMISE, "unrefOpPromise");
}

/// Reset transient SPA loader state on warm page reuse (`Page::reset_for_reuse`).
pub(crate) fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) {
        let mut st = rc.borrow_mut();
        st.generation = st.generation.wrapping_add(1);
        st.sync_fetch_in_flight.clear();
        st.sync_eval_depth = 0;
        st.on_node_inserted_depth = 0;
        st.loaded_stylesheet_links.clear();
    }
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_CURRENT_SCRIPT);
    if let Some(bo) =
        get_prop(scope, global, "_chromia").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        if let Some(k) = v8_str(scope, "__pendingScripts") {
            let zero = v8::Integer::new(scope, 0);
            let _ = bo.set(scope, k.into(), zero.into());
        }
    }
}
