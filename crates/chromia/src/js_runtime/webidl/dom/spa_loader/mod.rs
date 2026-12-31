//! Native V8 SPA dynamic resource loader (`<script>` and `<link rel="stylesheet">`).
//!
//! Replaces legacy JS dynamic-insertion hooks natively in Rust with:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles,
//!   and zero `globalThis` internal properties (`_chromia` / `__resetDomRegistries`).
//! - Captured pristine `Deno.core` ops via [`WebIdlStore::capture_deno_op`]
//!   so dynamic loaders work seamlessly after native cleanup strips
//!   `globalThis.Deno`.
//! - Pure-POD per-isolate [`SpaLoaderState`] (`generation`,
//!   `sync_fetch_in_flight`, `sync_eval_depth <= 4`,
//!   `on_node_inserted_depth <= 64`, `loaded_stylesheet_links` dedup set) reset
//!   cleanly on warm page reuse.

mod async_loaders;
mod ordered_queue;

use super::arena_ops::{child_node_ids, get_attr, has_attr, with_dom, with_dom_state};
use super::html_elements;
use super::wrapper::{try_node_id, wrap_node};
use crate::dom::NodeId;
use crate::js_runtime::internal_state;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::WebIdlStore;
use deno_core::v8;
use ordered_queue::OrderedScriptEntry;
use std::collections::{HashSet, VecDeque};

const PRIV_CURRENT_SCRIPT: &str = "__bo_current_script__";
pub(super) const PRIV_DYNAMIC_IMPORT_FN: &str = "__bo_dynamic_import_fn__";

const OP_NET_FETCH_SYNC: &str = "__bo_op_net_fetch_sync__";
pub(super) const OP_FETCH_RESOURCE_ASYNC: &str = "__bo_op_fetch_resource_async__";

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
    ordered_scripts: VecDeque<OrderedScriptEntry>,
    next_ordered_slot: u64,
}

pub(super) fn current_generation(scope: &v8::PinScope) -> u64 {
    WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope)
        .map(|rc| rc.borrow().generation)
        .unwrap_or(0)
}

pub(super) fn is_current_generation(scope: &v8::PinScope, captured_gen: f64) -> bool {
    (current_generation(scope) as f64) == captured_gen
}

pub(super) fn adjust_pending_scripts(scope: &mut v8::PinScope, delta: i32) {
    internal_state::adjust_pending_scripts(scope, delta);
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
    if let Ok(base_url) = url::Url::parse(&base)
        && let Ok(joined) = base_url.join(trimmed)
    {
        return joined.into();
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
        let hp_en = crate::perf_profile::ops_enabled();
        let c_t0 = hp_en.then(std::time::Instant::now);
        let compiled = {
            let _hp_c = crate::perf_profile::scope(crate::perf_profile::OpKind::DynScriptCompile);
            crate::perf_profile::record_op_bytes(
                crate::perf_profile::OpKind::DynScriptCompile,
                code.len() as u64,
            );
            v8::Script::compile(tc, src, None)
        };
        let compile_us = c_t0.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0);
        let r_t0 = hp_en.then(std::time::Instant::now);
        let ran = compiled.and_then(|s| {
            let _hp_r = crate::perf_profile::scope(crate::perf_profile::OpKind::DynScriptRun);
            s.run(tc)
        });
        let run_us = r_t0.map(|t| t.elapsed().as_micros() as u64).unwrap_or(0);
        if hp_en {
            crate::perf_profile::record_dyn_script(label, code.len(), compile_us, run_us);
        }
        if ran.is_none()
            && tc.has_caught()
            && let Some(exc) = tc.exception()
        {
            async_loaders::record_script_error(tc, exc, label);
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
        let nonce = if tag == "script" {
            get_attr(dom, node_id, "nonce").unwrap_or_default()
        } else {
            String::new()
        };
        let text = if tag == "script" && src.is_empty() {
            dom.text_content(NodeId::from_raw(node_id))
        } else {
            String::new()
        };
        let children = child_node_ids(dom, node_id);
        Some((tag, script_type, nomodule, src, nonce, text, children))
    })
    .flatten();
    let Some((tag, script_type, nomodule, src, nonce, text, children)) = info else {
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
                async_loaders::schedule_script_event(scope, child_obj, "load");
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
                    async_loaders::schedule_script_event(scope, child_obj, "load");
                    return;
                }
                if over_depth {
                    async_loaders::run_async_classic_script(
                        scope, child_obj, &full_url, true, &nonce,
                    );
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
                let is_async = html_elements::is_script_async(scope, node_id);
                async_loaders::run_async_classic_script(
                    scope, child_obj, &full_url, is_async, &nonce,
                );
            }
        }
    }

    for kid_id in children {
        if let Some(kid_obj) = wrap_node(scope, kid_id) {
            on_node_inserted(scope, kid_obj.into(), sync);
        }
    }
}

/// Synchronize per-page internal SPA loader state (`base_url`, pending script
/// counter) in Rust `OpState` without exposing any JS-visible globals.
pub(crate) fn install_post_bootstrap(scope: &mut v8::PinScope) {
    internal_state::set_pending_scripts(scope, 0);
    if internal_state::base_url(scope).is_none()
        && let Some(base) =
            with_dom_state(scope, |ds| ds.base_url.as_ref().map(ToString::to_string)).flatten()
    {
        internal_state::set_base_url(scope, Some(base));
    }
}

/// Capture pristine `Deno.core` ops ahead of native cleanup and initialize
/// per-isolate SPA loader state (Window realms only).
pub(crate) fn install(scope: &mut v8::PinScope) {
    let _ = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default);
    WebIdlStore::capture_deno_op(scope, OP_NET_FETCH_SYNC, "op_net_fetch_sync");
    WebIdlStore::capture_deno_op(scope, OP_FETCH_RESOURCE_ASYNC, "op_fetch_resource_async");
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
    ordered_queue::reset_ordered_queue(scope);
    crate::js_runtime::extensions::fetch_ext::reset_sync_fetch_count();
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_CURRENT_SCRIPT);
    internal_state::set_pending_scripts(scope, 0);
}
