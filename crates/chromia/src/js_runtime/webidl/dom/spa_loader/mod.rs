//! Scripts and style sheets that scripts put into the page, and those of a document
//! that `document.close()` has completed.
//!
//! [`load`] is where an element comes in. [`async_loaders`] fetches what it names,
//! [`modules`] runs modules, and [`ordered_queue`] holds the order in which all of
//! them count. [`progress`] tells how far the document is.

mod async_loaders;
mod modules;
mod ordered_queue;
pub(crate) mod progress;

use super::arena_ops::{is_in_active_document, with_dom, with_dom_mut};
use super::html_elements;
use super::wrapper::{try_node_id, wrap_node};
use crate::dom::{Dom, NodeId, ScriptKind};
use crate::js_runtime::extensions::fetch_ext;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, set_private, v8_str, was_ended,
};
use crate::js_runtime::webidl::navigation::{current_href, resolve_url};
use crate::js_runtime::webidl::store::WebIdlStore;
use crate::js_runtime::{internal_state, script_cache};
use crate::net::csp::InlineScript;
use deno_core::{JsRuntime, V8TaskSpawner, v8};
use ordered_queue::{Line, Order, Step};
use std::collections::{HashSet, VecDeque};

const PRIV_CURRENT_SCRIPT: &str = "__bo_current_script__";

const OP_NET_FETCH_SYNC: &str = "__bo_op_net_fetch_sync__";

const MAX_SYNC_EVAL_DEPTH: u32 = 4;
const MAX_LOAD_DEPTH: u32 = 64;

const RECURSIVE_TRACKERS: &[&str] = &[
    "mc.yandex.ru/metrika/tag.js",
    "mc.yandex.ru/metrika/watch.js",
    "mc.yandex.ru/webvisor/",
];

#[derive(Default)]
pub(super) struct SpaLoaderState {
    /// The number of the page, which changes when it is used again.
    pub(super) generation: u64,
    pub(super) sync_fetch_in_flight: HashSet<String>,
    pub(super) sync_eval_depth: u32,
    pub(super) load_depth: u32,
    pub(super) loaded_stylesheet_links: HashSet<u32>,
    /// What runs in order, in the order in which it came.
    scripts: VecDeque<ordered_queue::Entry>,
    last_slot: u64,
    /// The number of the document in the page, how much it waits for, and whom it
    /// tells when that is there.
    document: u64,
    missing: usize,
    loading: Option<progress::Loading>,
    writes: Writes,
    /// Whether a script has opened the document, see [`set_open`].
    is_open: bool,
}

pub(super) fn current_generation(scope: &v8::PinScope) -> u64 {
    WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope)
        .map(|rc| rc.borrow().generation)
        .unwrap_or(0)
}

pub(super) fn is_current_generation(scope: &v8::PinScope, captured_gen: f64) -> bool {
    (current_generation(scope) as f64) == captured_gen
}

fn tasks_of(scope: &v8::PinScope) -> V8TaskSpawner {
    let op_state = JsRuntime::op_state_from(scope);
    let op_state = op_state.borrow();
    op_state.borrow::<V8TaskSpawner>().clone()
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

/// Where a running script writes with `document.write()`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Writes {
    /// Behind the script with this number, for which the parser waits. That may
    /// have put the one that runs into the page.
    Behind(u32),
    /// At the end of the page, as the parser has read it: a timer or a listener.
    #[default]
    AtTheEnd,
    /// Nowhere, as the parser has not waited for it: an external script with
    /// `async` or `defer` or one that a script has added, or a module.
    Nowhere,
}

/// From now on a script of the markup runs that `writes` like this, or none any
/// more.
pub(crate) fn set_writes(scope: &mut v8::PinScope, writes: Writes) {
    if let Some(state) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) {
        state.borrow_mut().writes = writes;
    }
}

/// Where `document.write()` goes now.
pub(crate) fn writes(scope: &v8::PinScope) -> Writes {
    let state = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope);
    state.map_or_else(Writes::default, |state| {
        let state = state.borrow();
        match state.writes {
            Writes::Nowhere if state.is_open => Writes::AtTheEnd,
            writes => writes,
        }
    })
}

/// A script has called `document.open()`. Until `document.close()` nothing is lost
/// that scripts write. For a script that the parser waits for, both do nothing.
pub(crate) fn set_open(scope: &mut v8::PinScope, is_open: bool) {
    if let Some(state) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) {
        let mut state = state.borrow_mut();
        if !matches!(state.writes, Writes::Behind(_)) {
            state.is_open = is_open;
        }
    }
}

/// The classic script `id` of the markup runs from now on, or none any more.
pub(crate) fn enter_script_of_markup(scope: &mut v8::PinScope, id: Option<u32>) {
    let element = id.and_then(|id| wrap_node(scope, id));
    let element = element.map_or_else(|| v8::null(scope).into(), Into::into);
    set_current_script(scope, element);
    let writes = id.map_or_else(Writes::default, |id| {
        match with_dom(scope, |dom| is_late(dom, NodeId::from_raw(id))) {
            Some(true) => Writes::Nowhere,
            _ => Writes::Behind(id),
        }
    });
    set_writes(scope, writes);
}

/// Whether the parser does not wait for the classic script `id`.
fn is_late(dom: &Dom, id: NodeId) -> bool {
    let element = dom.get(id).and_then(|node| node.as_element());
    element.is_some_and(|el| {
        let has = |name| el.attribute(name).is_some();
        el.script_source().is_some() && (has("async") || has("defer"))
    })
}

/// Run `code` as the script `script_el`. Without `writes` it writes where the one
/// that runs now does.
fn eval_classic_script(
    scope: &mut v8::PinScope,
    script_el: v8::Local<v8::Object>,
    code: &str,
    label: &str,
    writes: Option<Writes>,
) {
    let Some(state) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) else {
        return;
    };
    let writes_before = state.borrow().writes;
    state.borrow_mut().writes = writes.unwrap_or(writes_before);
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
    state.borrow_mut().writes = writes_before;
}

// ---------------------------------------------------------------------------
// Scripts and stylesheets that scripts put into the page
// ---------------------------------------------------------------------------

/// When a script runs that came into the page.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Turn {
    /// At once, or when its source is loaded. That waits for the sources before
    /// it unless it is `async`.
    Loaded,
    /// Before anything else goes on, as the scripts of `document.write()`.
    Now,
    /// When all scripts before it in its document have run, unless it is `async`.
    InOrder,
}

/// Run the `<script>` or load the `<link>` `id`, which came into the page.
pub(crate) fn load(scope: &mut v8::PinScope, id: u32, turn: Turn) {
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
        Some(Some(script)) => run_script(scope, element, id, script, turn),
        _ => {
            let line = (turn == Turn::InOrder).then_some(Line::Document);
            async_loaders::load_stylesheet(scope, element, id, line);
        }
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
        load(scope, id, Turn::Loaded);
    }
}

/// The attribute `name` of the element `id` was `old` before. Load the style sheet
/// of a `<link>` that had none to load then.
pub(crate) fn link_changed(scope: &mut v8::PinScope, id: u32, name: &str, old: Option<&str>) {
    let has_become_sheet = with_dom(scope, |dom| {
        let element = dom.get(NodeId::from_raw(id)).and_then(|n| n.as_element());
        element.is_some_and(|el| el.name.is_html() && el.name.local == "link")
            && async_loaders::has_become_sheet(dom, id, name, old)
    });
    if has_become_sheet == Some(true) {
        load(scope, id, Turn::Loaded);
    }
}

/// A script that runs now.
struct Script {
    is_module: bool,
    /// Whether the parser does not wait for it.
    is_late: bool,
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
            None => dom.child_text(id),
        };
        if source.is_none() && code.is_empty() {
            return None;
        }
        dom.start_script(id);
        (!is_for_others).then_some(Self {
            is_module,
            is_late: is_late(dom, id),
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
    turn: Turn,
) {
    let is_async = html_elements::is_script_async(scope, id);
    let line = match turn {
        Turn::InOrder => Some(Line::Document),
        _ if is_async => None,
        _ => Some(Line::Added),
    };
    let order = Order { line, is_async };
    let address = match script.source.as_deref() {
        None => None,
        Some(source) => {
            let address = resolve_url(scope, source).filter(|_| !source.is_empty());
            if address.is_none() {
                async_loaders::schedule_script_event(scope, element, "error");
                return;
            }
            address.map(String::from)
        }
    };
    if script.is_module {
        let inline = InlineScript {
            code: &script.code,
            nonce: &script.nonce,
            is_of_markup: turn != Turn::Loaded,
        };
        if address.is_some() || fetch_ext::is_inline_script_allowed(inline) {
            modules::load(scope, element, address, script.code, order);
        } else {
            tasks_of(scope).spawn(async_loaders::tell_of_violations);
        }
        return;
    }
    let Some(address) = address else {
        run_inline_script(scope, element, id, script.code, turn);
        return;
    };
    if RECURSIVE_TRACKERS.iter().any(|p| address.contains(p)) {
        async_loaders::schedule_script_event(scope, element, "load");
    } else if turn == Turn::Now && !is_async {
        run_sync_script(scope, element, id, address, script.nonce);
    } else {
        let writes = match turn {
            Turn::InOrder if !script.is_late => Writes::Behind(id),
            _ => Writes::Nowhere,
        };
        async_loaders::load_classic_script(scope, element, address, order, writes, script.nonce);
    }
}

fn run_inline_script(
    scope: &mut v8::PinScope,
    element: v8::Local<v8::Object>,
    id: u32,
    code: String,
    turn: Turn,
) {
    if turn != Turn::InOrder {
        // The parser waits for what has been written, and not for what a script
        // puts into the page in another way.
        let writes = (turn == Turn::Now).then_some(Writes::Behind(id));
        eval_classic_script(scope, element, &code, "inline", writes);
        return;
    }
    let order = Order {
        line: Some(Line::Document),
        is_async: false,
    };
    let step = Step::Inline(Writes::Behind(id));
    if let Some(place) = ordered_queue::enqueue(scope, order, step, Some(element), "inline") {
        ordered_queue::run_now(scope, place, code);
    }
}

/// Fetch and run a script before anything else goes on.
fn run_sync_script(
    scope: &mut v8::PinScope,
    element: v8::Local<v8::Object>,
    id: u32,
    url: String,
    nonce: String,
) {
    let Some(state_rc) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) else {
        return;
    };
    let base_url = url.split('?').next().unwrap_or(&url).to_string();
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
        let order = Order {
            line: None,
            is_async: true,
        };
        async_loaders::load_classic_script(scope, element, url, order, Writes::Nowhere, nonce);
        return;
    }
    {
        let mut st = state_rc.borrow_mut();
        st.sync_fetch_in_flight.insert(base_url.clone());
        st.sync_eval_depth += 1;
    }
    let referer = current_href(scope);
    let code = sync_fetch_text(scope, &url, &referer);
    if !code.is_empty() {
        eval_classic_script(scope, element, &code, &url, Some(Writes::Behind(id)));
        async_loaders::fire_script_event(scope, element, "load");
    } else {
        async_loaders::fire_script_event(scope, element, "error");
    }
    let mut st = state_rc.borrow_mut();
    st.sync_fetch_in_flight.remove(&base_url);
    st.sync_eval_depth = st.sync_eval_depth.saturating_sub(1);
}

/// Capture pristine `Deno.core` ops ahead of native cleanup and initialize
/// per-isolate SPA loader state (Window realms only).
pub(crate) fn install(scope: &mut v8::PinScope) {
    let _ = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default);
    WebIdlStore::capture_deno_op(scope, OP_NET_FETCH_SYNC, "op_net_fetch_sync");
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
        st.scripts.clear();
        st.document += 1;
        st.missing = 0;
        st.loading = None;
        st.writes = Writes::default();
        st.is_open = false;
    }
    fetch_ext::reset_sync_fetch_count();
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_CURRENT_SCRIPT);
    internal_state::set_pending_scripts(scope, 0);
}
