//! Native V8 `<iframe>` child-realm manager (`contentWindow`, `contentDocument`,
//! `srcdoc`, cross-origin `SecurityError` `v8::Proxy`, and async `load` dispatch).
//!
//! **Cycle-Free GC Invariant**:
//! - ZERO per-iframe `v8::Global<v8::Context>` or `v8::Global<v8::Object>` in
//!   Rust! Every iframe's `contentWindow`, `contentDocument`, and context
//!   `anchor` live exclusively in `v8::Private` slots on the `HTMLIFrameElement`
//!   wrapper. Re-entering `child_ctx` (for late `srcdoc` mutations) uses
//!   `anchor.get_creation_context(scope)`.
//! - Live DOM-ordered `window[0..N]` / `window.length` (and nested
//!   `cw[0..N]` / `cw.length`) are served exclusively by `WindowProperties` and
//!   the live `window.length` getter in `window_env/window_chrome.rs`. Detached
//!   iframe realm slots are cleared directly on removal so V8 GC reclaims
//!   detached and cyclic iframe graphs cleanly.

pub(crate) mod frame_bridge;
mod load;
mod mirror_msg;
mod realm_init;

use super::arena_ops::{get_attr, has_attr, with_dom};
use super::document::iframe_doc::{
    PRIV_DOC_DEFAULT_VIEW, root_document_id, set_iframe_document_html,
};
use super::wrapper::{get_cached_wrapper, is_iframe_doc, try_node_id, wrap_node};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

pub(super) const PRIV_IFRAME_CW: &str = "__bo_iframe_cw__";
pub(super) const PRIV_IFRAME_CD: &str = "__bo_iframe_cd__";
pub(super) const PRIV_IFRAME_ANCHOR: &str = "__bo_iframe_anchor__";
const PRIV_IFRAME_SRCDOC_PROC: &str = "__bo_iframe_srcdoc_proc__";
pub(super) const PRIV_IFRAME_LOADED_SRC: &str = "__bo_iframe_loaded_src__";
pub(super) const PRIV_IFRAME_IS_XO: &str = "__bo_iframe_is_xo__";

// ---------------------------------------------------------------------------
// Origin classification & cross-origin `SecurityError` `v8::Proxy`
// ---------------------------------------------------------------------------

fn extract_http_origin(u: &str) -> String {
    if let Ok(parsed) = url::Url::parse(u)
        && matches!(parsed.scheme(), "http" | "https")
    {
        return parsed.origin().ascii_serialization().to_ascii_lowercase();
    }
    "null".to_string()
}

fn read_iframe_raw_src(scope: &mut v8::PinScope, iframe_el: v8::Local<v8::Object>) -> String {
    if let Some(id) = try_node_id(scope, iframe_el.into())
        && let Some(attr) = with_dom(scope, |dom| get_attr(dom, id, "src")).flatten()
    {
        return attr;
    }
    String::new()
}

fn read_parent_location_href(
    scope: &mut v8::PinScope,
    parent_win: v8::Local<v8::Object>,
) -> String {
    v8::tc_scope!(let tc, scope);
    get_prop(tc, parent_win, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|l| get_prop(tc, l, "href"))
        .and_then(|v| to_rust_string(tc, v))
        .unwrap_or_default()
}

pub(super) enum IframeSrcClass {
    BlankOrInline,
    SameOriginUrl(String),
    CrossOrigin { parent_origin: String },
}

pub(super) fn classify_iframe_src(
    scope: &mut v8::PinScope,
    parent_win: v8::Local<v8::Object>,
    iframe_el: v8::Local<v8::Object>,
) -> IframeSrcClass {
    if let Some(id) = try_node_id(scope, iframe_el.into())
        && with_dom(scope, |dom| has_attr(dom, id, "srcdoc")).unwrap_or(false)
    {
        return IframeSrcClass::BlankOrInline;
    }
    let raw = read_iframe_raw_src(scope, iframe_el);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return IframeSrcClass::BlankOrInline;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "about:blank" || lower == "about:srcdoc" || lower.starts_with("javascript:") {
        return IframeSrcClass::BlankOrInline;
    }

    let parent_href = read_parent_location_href(scope, parent_win);
    let parent_origin = extract_http_origin(&parent_href);

    let resolved = if trimmed.contains(':')
        && trimmed.split(':').next().is_some_and(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        }) {
        trimmed.to_string()
    } else if let Ok(base) = url::Url::parse(&parent_href) {
        base.join(trimmed)
            .map(String::from)
            .unwrap_or_else(|_| trimmed.to_string())
    } else {
        trimmed.to_string()
    };

    let src_origin = extract_http_origin(&resolved);
    // Opaque origins ("null", e.g. `data:` inside `about:blank`) are NEVER same-origin.
    if src_origin != "null" && src_origin == parent_origin {
        IframeSrcClass::SameOriginUrl(resolved)
    } else {
        IframeSrcClass::CrossOrigin { parent_origin }
    }
}

// ---------------------------------------------------------------------------
// Core `HTMLIFrameElement` accessors (`contentWindow`, `contentDocument`, `srcdoc`)
// ---------------------------------------------------------------------------

/// Resolve the owning Window (`defaultView`) for `iframe_el`, supporting both
/// main-document iframes and nested iframes inside an outer iframe's document.
fn owner_window_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iframe_el: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(id) = try_node_id(scope, iframe_el.into())
        && let Some(doc_id) = super::document::iframe_doc::owner_doc_id(scope, id)
    {
        if doc_id != NodeId::DOCUMENT.to_raw() {
            if let Some(doc_obj) = wrap_node(scope, doc_id)
                && let Some(dv) = get_private(scope, doc_obj, PRIV_DOC_DEFAULT_VIEW)
                    .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            {
                return dv;
            }
        } else if let Some(main_doc) = get_cached_wrapper(scope, doc_id)
            && let Some(main_ctx) = main_doc.get_creation_context(scope)
        {
            return main_ctx.global(scope);
        }
    }
    scope.get_current_context().global(scope)
}

pub(super) fn is_iframe_connected(scope: &v8::PinScope, iframe_el: v8::Local<v8::Object>) -> bool {
    let Some(id) = try_node_id(scope, iframe_el.into()) else {
        return false;
    };
    with_dom(scope, |dom| root_document_id(dom, id))
        .flatten()
        .is_some_and(|doc_id| doc_id == NodeId::DOCUMENT.to_raw() || is_iframe_doc(scope, doc_id))
}

fn clear_iframe_realm_slots(scope: &mut v8::PinScope, iframe_el: v8::Local<v8::Object>) {
    delete_private(scope, iframe_el, PRIV_IFRAME_CW);
    delete_private(scope, iframe_el, PRIV_IFRAME_CD);
    delete_private(scope, iframe_el, PRIV_IFRAME_ANCHOR);
    delete_private(scope, iframe_el, PRIV_IFRAME_IS_XO);
    delete_private(scope, iframe_el, PRIV_IFRAME_SRCDOC_PROC);
    delete_private(scope, iframe_el, PRIV_IFRAME_LOADED_SRC);
    delete_private(scope, iframe_el, load::PRIV_IFRAME_LOAD_GEN);
}

/// Read `iframe.srcdoc` from the underlying DOM attribute.
pub(crate) fn get_iframe_srcdoc(
    scope: &mut v8::PinScope,
    iframe_el: v8::Local<v8::Object>,
) -> String {
    try_node_id(scope, iframe_el.into())
        .and_then(|id| with_dom(scope, |dom| get_attr(dom, id, "srcdoc")).flatten())
        .unwrap_or_default()
}

/// Apply a `srcdoc` HTML string into an already-materialized child iframe realm
/// by re-entering its `v8::Context` via `PRIV_IFRAME_ANCHOR.get_creation_context`.
fn apply_srcdoc_into_existing_realm(
    scope: &mut v8::PinScope,
    iframe_el: v8::Local<v8::Object>,
    new_srcdoc: &str,
) {
    let prev = get_private(scope, iframe_el, PRIV_IFRAME_SRCDOC_PROC)
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if new_srcdoc == prev {
        return;
    }
    if let Some(s) = v8_str(scope, new_srcdoc) {
        set_private(scope, iframe_el, PRIV_IFRAME_SRCDOC_PROC, s.into());
    }

    if let Some(doc_obj) = get_private(scope, iframe_el, PRIV_IFRAME_CD)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        set_iframe_document_html(scope, doc_obj, new_srcdoc);
    }

    if !new_srcdoc.is_empty()
        && let Some(anchor) = get_private(scope, iframe_el, PRIV_IFRAME_ANCHOR)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        && let Some(child_ctx) = anchor.get_creation_context(scope)
    {
        let cs = &mut v8::ContextScope::new(scope, child_ctx);
        mirror_msg::eval_html_scripts_in_child(cs, new_srcdoc, None);
    }
}

/// Native `HTMLIFrameElement.prototype.srcdoc` setter hook: if the iframe's
/// child realm is already materialized, updates `contentDocument` and executes
/// any inline `<script>` blocks inside `child_ctx` immediately.
pub(crate) fn on_iframe_srcdoc_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iframe_el: v8::Local<'s, v8::Object>,
    new_srcdoc: &str,
) {
    if get_private(scope, iframe_el, PRIV_IFRAME_CW).is_some_and(|v| v.is_object()) {
        if get_private(scope, iframe_el, PRIV_IFRAME_IS_XO).map(|v| v.boolean_value(scope))
            == Some(true)
        {
            // `srcdoc` overrides a prior cross-origin `src`: drop stale XO proxy so
            // the next `contentWindow`/`contentDocument` materializes a fresh realm.
            clear_iframe_realm_slots(scope, iframe_el);
        } else {
            apply_srcdoc_into_existing_realm(scope, iframe_el, new_srcdoc);
        }
    }
    if is_iframe_connected(scope, iframe_el) {
        let parent_win = owner_window_of(scope, iframe_el);
        load::schedule_iframe_load(scope, parent_win, iframe_el);
    }
}

/// Native `HTMLIFrameElement.prototype.contentWindow` getter.
pub(crate) fn get_iframe_content_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iframe_el: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    get_iframe_content_window_with_html(scope, iframe_el, None)
}

/// Materialize (or return) `iframe_el`'s `contentWindow`, optionally supplying
/// pre-fetched HTML for a same-origin `src` iframe to avoid duplicate fetches.
pub(super) fn get_iframe_content_window_with_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iframe_el: v8::Local<'s, v8::Object>,
    preloaded_html: Option<&str>,
) -> Option<v8::Local<'s, v8::Value>> {
    // HTML §4.8.5: detached `<iframe>` elements have no active browsing context
    // and must return `null` for `contentWindow` / `contentDocument`.
    if !is_iframe_connected(scope, iframe_el) {
        return Some(v8::null(scope).into());
    }
    let parent_win = owner_window_of(scope, iframe_el);
    let src_class = classify_iframe_src(scope, parent_win, iframe_el);

    if let Some(existing_cw) = get_private(scope, iframe_el, PRIV_IFRAME_CW)
        && existing_cw.is_object()
    {
        let was_xo = get_private(scope, iframe_el, PRIV_IFRAME_IS_XO)
            .map(|v| v.boolean_value(scope))
            .unwrap_or(false);
        if let IframeSrcClass::CrossOrigin { parent_origin } = src_class {
            if !was_xo && let Some(proxy) = load::make_cross_origin_proxy(scope, &parent_origin) {
                set_private(scope, iframe_el, PRIV_IFRAME_CW, proxy.into());
                set_private(scope, iframe_el, PRIV_IFRAME_CD, v8::null(scope).into());
                delete_private(scope, iframe_el, PRIV_IFRAME_ANCHOR);
                delete_private(scope, iframe_el, PRIV_IFRAME_SRCDOC_PROC);
                delete_private(scope, iframe_el, PRIV_IFRAME_LOADED_SRC);
                set_private(
                    scope,
                    iframe_el,
                    PRIV_IFRAME_IS_XO,
                    v8::Boolean::new(scope, true).into(),
                );
                return Some(proxy.into());
            }
            return Some(existing_cw);
        }
        let src_changed = match &src_class {
            IframeSrcClass::SameOriginUrl(cur_url) => {
                let loaded = get_private(scope, iframe_el, PRIV_IFRAME_LOADED_SRC)
                    .filter(|v| v.is_string())
                    .map(|v| v.to_rust_string_lossy(scope))
                    .unwrap_or_default();
                loaded != cur_url.as_str()
            }
            _ => false,
        };
        if was_xo || src_changed {
            // Transitioned from cross-origin or mutated same-origin `src`:
            // drop stale realm slots and materialize a fresh realm below.
            clear_iframe_realm_slots(scope, iframe_el);
        } else {
            let cur_srcdoc = get_iframe_srcdoc(scope, iframe_el);
            if !cur_srcdoc.is_empty() {
                apply_srcdoc_into_existing_realm(scope, iframe_el, &cur_srcdoc);
            }
            return Some(existing_cw);
        }
    }

    // Fresh materialization
    if let IframeSrcClass::CrossOrigin { parent_origin } = src_class {
        let proxy = load::make_cross_origin_proxy(scope, &parent_origin)?;
        set_private(scope, iframe_el, PRIV_IFRAME_CW, proxy.into());
        set_private(scope, iframe_el, PRIV_IFRAME_CD, v8::null(scope).into());
        set_private(
            scope,
            iframe_el,
            PRIV_IFRAME_IS_XO,
            v8::Boolean::new(scope, true).into(),
        );
        return Some(proxy.into());
    }

    let initial_srcdoc = get_iframe_srcdoc(scope, iframe_el);
    let same_origin_src = match &src_class {
        IframeSrcClass::SameOriginUrl(u) => Some(u.as_str()),
        _ => None,
    };

    let (cw, doc, anchor) = realm_init::create_same_origin_realm_with_html(
        scope,
        parent_win,
        iframe_el,
        &initial_srcdoc,
        same_origin_src,
        preloaded_html,
    )?;

    set_private(scope, iframe_el, PRIV_IFRAME_CW, cw.into());
    set_private(scope, iframe_el, PRIV_IFRAME_CD, doc.into());
    set_private(scope, iframe_el, PRIV_IFRAME_ANCHOR, anchor.into());
    set_private(
        scope,
        iframe_el,
        PRIV_IFRAME_IS_XO,
        v8::Boolean::new(scope, false).into(),
    );
    if let Some(s) = v8_str(scope, &initial_srcdoc) {
        set_private(scope, iframe_el, PRIV_IFRAME_SRCDOC_PROC, s.into());
    }
    if let Some(s) = v8_str(scope, same_origin_src.unwrap_or("")) {
        set_private(scope, iframe_el, PRIV_IFRAME_LOADED_SRC, s.into());
    }
    Some(cw.into())
}

/// Native `HTMLIFrameElement.prototype.contentDocument` getter.
pub(crate) fn get_iframe_content_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iframe_el: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    if !is_iframe_connected(scope, iframe_el) {
        return Some(v8::null(scope).into());
    }
    let _ = get_iframe_content_window(scope, iframe_el)?;
    get_private(scope, iframe_el, PRIV_IFRAME_CD)
}

// ---------------------------------------------------------------------------
// Lifecycle hooks (removal GC cleanup & append `load` event scheduling)
// ---------------------------------------------------------------------------

fn clear_removed_iframe_slots(scope: &mut v8::PinScope, removed_id: u32) {
    for id in collect_iframe_node_ids(scope, removed_id) {
        if let Some(obj) = get_cached_wrapper(scope, id) {
            clear_iframe_realm_slots(scope, obj);
        }
    }
}

/// Clear realm slots on any `<iframe>` elements within `removed_id` so
/// detached iframe realms are eligible for immediate V8 GC.
pub(crate) fn unregister_removed_iframes(scope: &mut v8::PinScope, removed_id: u32) {
    clear_removed_iframe_slots(scope, removed_id);
}

/// Clear realm slots on any nested `<iframe>` elements within `removed_id`
/// inside an outer iframe document.
pub(crate) fn unregister_nested_iframes(
    scope: &mut v8::PinScope,
    iframe_doc_id: u32,
    removed_id: u32,
) {
    if iframe_doc_id == NodeId::DOCUMENT.to_raw() || !is_iframe_doc(scope, iframe_doc_id) {
        return;
    }
    clear_removed_iframe_slots(scope, removed_id);
}

fn collect_iframe_node_ids(scope: &v8::PinScope, root_id: u32) -> Vec<u32> {
    with_dom(scope, |dom| {
        let mut out = Vec::new();
        let mut stack = vec![NodeId::from_raw(root_id)];
        let mut visited = 0usize;
        while let Some(nid) = stack.pop() {
            visited += 1;
            if visited > 200_000 {
                break;
            }
            let Some(node) = dom.get(nid) else {
                continue;
            };
            if let Some(el) = node.as_element()
                && el.name.local.eq_ignore_ascii_case("iframe")
            {
                out.push(nid.to_raw());
            }
            let mut child = node.last_child;
            while let Some(cid) = child {
                stack.push(cid);
                child = dom.get(cid).and_then(|c| c.prev_sibling);
            }
        }
        out
    })
    .unwrap_or_default()
}

/// Schedule async `load` events for any connected `<iframe>` elements within
/// `node_obj` appended into the main document (`window[0..N]` and
/// `window.length` update live via `WindowProperties` in `window_chrome.rs`).
pub(crate) fn register_appended_iframes(scope: &mut v8::PinScope, node_obj: v8::Local<v8::Object>) {
    let win = scope.get_current_context().global(scope);
    let Some(root_id) = try_node_id(scope, node_obj.into()) else {
        if WebIdlStore::is_instance(scope, node_obj.into(), InterfaceId::HtmlIFrameElement)
            && is_iframe_connected(scope, node_obj)
        {
            load::schedule_iframe_load(scope, win, node_obj);
        }
        return;
    };
    let ids = collect_iframe_node_ids(scope, root_id);
    for id in ids {
        if let Some(ifr) = wrap_node(scope, id)
            && is_iframe_connected(scope, ifr)
        {
            load::schedule_iframe_load(scope, win, ifr);
        }
    }
}

/// Schedule async `load` events for any connected nested `<iframe>` elements
/// within `node_obj` appended into `iframe_doc` (`cw[0..N]` and `cw.length`
/// update live via `WindowProperties` in `window_chrome.rs`).
pub(crate) fn register_nested_iframe(
    scope: &mut v8::PinScope,
    iframe_doc: v8::Local<v8::Object>,
    node_obj: v8::Local<v8::Object>,
) {
    let Some(cw) = get_private(scope, iframe_doc, PRIV_DOC_DEFAULT_VIEW)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(root_id) = try_node_id(scope, node_obj.into()) else {
        return;
    };
    let ids = collect_iframe_node_ids(scope, root_id);
    for id in ids {
        if let Some(ifr) = wrap_node(scope, id)
            && is_iframe_connected(scope, ifr)
        {
            load::schedule_iframe_load(scope, cw, ifr);
        }
    }
}

/// Warm-reuse hook (`Page::reset_for_reuse`): iframe realm slots live on DOM
/// wrappers cleared by `dom::wrapper::reset_for_reuse`, and `window[0..N]` /
/// `window.length` read the live DOM via `WindowProperties` (`window_chrome.rs`).
pub(crate) fn reset_for_reuse(_scope: &mut v8::PinScope) {}
