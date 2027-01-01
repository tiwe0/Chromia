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
//!   `load_depth <= 64`, `loaded_stylesheet_links` dedup set) reset
//!   cleanly on warm page reuse.

mod async_loaders;
mod ordered_queue;

use super::arena_ops::{is_in_active_document, with_dom, with_dom_mut, with_dom_state};
use super::html_elements;
use super::wrapper::{try_node_id, wrap_node};
use crate::dom::{Dom, NodeId, ScriptKind};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, to_rust_string, v8_str, was_ended,
};
use crate::js_runtime::webidl::store::WebIdlStore;
use crate::js_runtime::{internal_state, script_cache};
use deno_core::v8;
use ordered_queue::OrderedScriptEntry;
use std::collections::{HashSet, VecDeque};

const PRIV_CURRENT_SCRIPT: &str = "__bo_current_script__";
pub(super) const PRIV_DYNAMIC_IMPORT_FN: &str = "__bo_dynamic_import_fn__";

const OP_NET_FETCH_SYNC: &str = "__bo_op_net_fetch_sync__";
pub(super) const OP_FETCH_RESOURCE_ASYNC: &str = "__bo_op_fetch_resource_async__";

const MAX_SYNC_EVAL_DEPTH: u32 = 4;
const MAX_LOAD_DEPTH: u32 = 64;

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
    pub(super) load_depth: u32,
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
    let id = try_node_id(scope, script_el.into()).map(NodeId::from_raw);
    let in_shadow_tree = id.and_then(|id| with_dom(scope, |dom| dom.in_shadow_tree(id)));
    if in_shadow_tree == Some(true) {
        set_current_script(scope, v8::null(scope).into());
    } else {
        set_current_script(scope, script_el.into());
    }
    {
        v8::tc_scope!(let tc, scope);
        let hp_en = crate::perf_profile::ops_enabled();
        let c_t0 = hp_en.then(std::time::Instant::now);
        let compiled = {
            let _hp_c = crate::perf_profile::scope(crate::perf_profile::OpKind::DynScriptCompile);
            crate::perf_profile::record_op_bytes(
                crate::perf_profile::OpKind::DynScriptCompile,
                code.len() as u64,
            );
            script_cache::compile(tc, code, None)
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
        if !was_ended(tc)
            && ran.is_none()
            && tc.has_caught()
            && let Some(exc) = tc.exception()
        {
            async_loaders::record_script_error(tc, exc, label);
        }
    }
    set_current_script(scope, prev);
}

// ---------------------------------------------------------------------------
// Scripts and stylesheets that scripts put into the page
// ---------------------------------------------------------------------------

/// Run the `<script>` or load the `<link>` `id`, which came into the page.
/// `sync` is for the scripts of `document.write()`, which the next ones wait
/// for.
pub(crate) fn load(scope: &mut v8::PinScope, id: u32, sync: bool) {
    // A script that ran before may have taken it out again.
    if !with_dom(scope, |dom| is_in_active_document(dom, id)).unwrap_or(false) {
        return;
    }
    let Some(state_rc) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) else {
        return;
    };
    if state_rc.borrow().load_depth >= MAX_LOAD_DEPTH {
        return;
    }
    let Some(element) = wrap_node(scope, id) else {
        return;
    };
    state_rc.borrow_mut().load_depth += 1;
    match with_dom_mut(scope, |dom| Script::start(dom, NodeId::from_raw(id))) {
        Some(Some(script)) => run_script(scope, element, id, script, sync),
        _ => async_loaders::load_dynamic_stylesheet(scope, element, id),
    }
    let mut st = state_rc.borrow_mut();
    st.load_depth = st.load_depth.saturating_sub(1);
}

/// Run the element `id` if it is a script that had nothing to run until now.
pub(crate) fn script_changed(scope: &mut v8::PinScope, id: u32) {
    let is_waiting = with_dom(scope, |dom| {
        let element = dom.get(NodeId::from_raw(id)).and_then(|n| n.as_element());
        element.is_some_and(|el| el.is_script() && !el.script_started)
    });
    if is_waiting == Some(true) {
        load(scope, id, false);
    }
}

/// A script that runs now.
struct Script {
    is_module: bool,
    /// Where the code is, if it is not in the element.
    source: Option<String>,
    code: String,
    nonce: String,
}

impl Script {
    /// The script in the element `id`, which counts as started then. `None` if
    /// there is nothing to run, or not any more.
    fn start(dom: &mut Dom, id: NodeId) -> Option<Self> {
        let element = dom.get(id)?.as_element()?;
        if !element.is_script() || element.script_started {
            return None;
        }
        let is_module = match element.script_kind()? {
            ScriptKind::Classic => false,
            ScriptKind::Module => true,
            ScriptKind::ImportMap => return None,
        };
        let source = element.script_source().map(|url| url.trim().to_string());
        let nonce = element.attribute("nonce").unwrap_or_default().to_string();
        let is_for_others = !is_module && element.attribute("nomodule").is_some();
        let code = match source {
            Some(_) => String::new(),
            None => dom.text_content(id),
        };
        if source.is_none() && code.is_empty() {
            return None;
        }
        dom.start_script(id);
        (!is_for_others).then_some(Self {
            is_module,
            source,
            code,
            nonce,
        })
    }
}

fn run_script(
    scope: &mut v8::PinScope,
    element: v8::Local<v8::Object>,
    id: u32,
    script: Script,
    sync: bool,
) {
    let Some(source) = script.source else {
        if script.is_module {
            async_loaders::load_dynamic_module(scope, element, None, Some(&script.code));
        } else {
            eval_classic_script(scope, element, &script.code, "inline");
        }
        return;
    };
    if source.is_empty() {
        async_loaders::schedule_script_event(scope, element, "error");
        return;
    }
    let url = resolve_url_against_location(scope, &source);
    if script.is_module {
        async_loaders::load_dynamic_module(scope, element, Some(&url), None);
    } else if RECURSIVE_TRACKERS.iter().any(|p| url.contains(p)) {
        async_loaders::schedule_script_event(scope, element, "load");
    } else if sync {
        run_sync_script(scope, element, &url, &script.nonce);
    } else {
        let is_async = html_elements::is_script_async(scope, id);
        async_loaders::run_async_classic_script(scope, element, &url, is_async, &script.nonce);
    }
}

/// Fetch and run a script before anything else goes on.
fn run_sync_script(
    scope: &mut v8::PinScope,
    element: v8::Local<v8::Object>,
    url: &str,
    nonce: &str,
) {
    let Some(state_rc) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) else {
        return;
    };
    let base_url = url.split('?').next().unwrap_or(url).to_string();
    let (in_flight, over_depth) = {
        let st = state_rc.borrow();
        (
            st.sync_fetch_in_flight.contains(&base_url),
            st.sync_eval_depth >= MAX_SYNC_EVAL_DEPTH,
        )
    };
    if in_flight {
        async_loaders::schedule_script_event(scope, element, "load");
        return;
    }
    if over_depth {
        async_loaders::run_async_classic_script(scope, element, url, true, nonce);
        return;
    }
    {
        let mut st = state_rc.borrow_mut();
        st.sync_fetch_in_flight.insert(base_url.clone());
        st.sync_eval_depth += 1;
    }
    let referer = current_location_href(scope);
    let code = sync_fetch_text(scope, url, &referer);
    if !code.is_empty() {
        eval_classic_script(scope, element, &code, url);
        async_loaders::fire_script_event(scope, element, "load");
    } else {
        async_loaders::fire_script_event(scope, element, "error");
    }
    let mut st = state_rc.borrow_mut();
    st.sync_fetch_in_flight.remove(&base_url);
    st.sync_eval_depth = st.sync_eval_depth.saturating_sub(1);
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
        st.load_depth = 0;
        st.loaded_stylesheet_links.clear();
    }
    ordered_queue::reset_ordered_queue(scope);
    crate::js_runtime::extensions::fetch_ext::reset_sync_fetch_count();
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_CURRENT_SCRIPT);
    internal_state::set_pending_scripts(scope, 0);
}
