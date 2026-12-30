//! Native V8 `<iframe>` child-realm manager (`contentWindow`, `contentDocument`,
//! `srcdoc`, cross-origin `SecurityError` `v8::Proxy`, and `window[0..N]` /
//! nested `cw[0..N]` frame indexing).
//!
//! **Cycle-Free GC Invariant**:
//! - ZERO per-iframe `v8::Global<v8::Context>` or `v8::Global<v8::Object>` in
//!   Rust! Every iframe's `contentWindow`, `contentDocument`, and context
//!   `anchor` live exclusively in `v8::Private` slots on the `HTMLIFrameElement`
//!   wrapper. Re-entering `child_ctx` (for late `srcdoc` mutations) uses
//!   `anchor.get_creation_context(scope)`.
//! - Frame lists (`window[0..N]` and nested `cw[0..N]`) live in a `v8::Private`
//!   `v8::Array` (`PRIV_WIN_FRAMES`) on each window global and are cleared on
//!   [`reset_for_reuse`], allowing V8 GC to reclaim detached and cyclic iframe
//!   graphs cleanly.

pub(crate) mod frame_bridge;
mod mirror_msg;
mod realm_init;

use super::arena_ops::{get_attr, has_attr, with_dom};
use super::document::iframe_doc::{
    PRIV_DOC_DEFAULT_VIEW, root_document_id, set_iframe_document_html,
};
use super::wrapper::{get_cached_wrapper, is_iframe_doc, try_node_id, wrap_node};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, throw_dom_exception, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

pub(super) const PRIV_IFRAME_CW: &str = "__bo_iframe_cw__";
pub(super) const PRIV_IFRAME_CD: &str = "__bo_iframe_cd__";
pub(super) const PRIV_IFRAME_ANCHOR: &str = "__bo_iframe_anchor__";
const PRIV_IFRAME_SRCDOC_PROC: &str = "__bo_iframe_srcdoc_proc__";
pub(super) const PRIV_IFRAME_LOADED_SRC: &str = "__bo_iframe_loaded_src__";
pub(super) const PRIV_IFRAME_IS_XO: &str = "__bo_iframe_is_xo__";
const PRIV_WIN_FRAMES: &str = "__bo_win_frames__";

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

enum IframeSrcClass {
    BlankOrInline,
    SameOriginUrl(String),
    CrossOrigin { parent_origin: String },
}

fn classify_iframe_src(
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

fn xo_get_or_desc_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.get(1).is_symbol() {
        rv.set_undefined();
        return;
    }
    let msg = args.data().to_rust_string_lossy(scope);
    throw_dom_exception(scope, &msg, "SecurityError");
}

fn xo_throw_security_error_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let msg = args.data().to_rust_string_lossy(scope);
    throw_dom_exception(scope, &msg, "SecurityError");
}

fn xo_has_trap<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

fn xo_own_keys_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Array::new(scope, 0).into());
}

fn xo_get_proto_trap<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn xo_is_extensible_trap<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(true);
}

fn set_proxy_trap(
    scope: &mut v8::PinScope,
    handler: v8::Local<v8::Object>,
    name: &str,
    len: i32,
    data: Option<v8::Local<v8::Value>>,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(k) = v8_str(scope, name) else {
        return;
    };
    let mut b = v8::Function::builder(cb)
        .length(len)
        .constructor_behavior(v8::ConstructorBehavior::Throw);
    if let Some(d) = data {
        b = b.data(d);
    }
    if let Some(f) = b.build(scope) {
        let _ = handler.set(scope, k.into(), f.into());
    }
}

fn make_cross_origin_proxy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_origin: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let msg = format!(
        "Blocked a frame with origin \"{parent_origin}\" from accessing a cross-origin frame."
    );
    let msg_v: v8::Local<v8::Value> = v8_str(scope, &msg)?.into();
    let target = v8::Object::new(scope);
    let handler = v8::Object::new(scope);

    // HTML §7.2.3.4 cross-origin Window exotic object traps.
    for &(name, len) in &[("get", 2), ("getOwnPropertyDescriptor", 2)] {
        set_proxy_trap(scope, handler, name, len, Some(msg_v), xo_get_or_desc_trap);
    }
    for &(name, len) in &[
        ("set", 3),
        ("defineProperty", 3),
        ("deleteProperty", 2),
        ("setPrototypeOf", 2),
        ("preventExtensions", 1),
    ] {
        set_proxy_trap(
            scope,
            handler,
            name,
            len,
            Some(msg_v),
            xo_throw_security_error_trap,
        );
    }
    set_proxy_trap(scope, handler, "has", 2, None, xo_has_trap);
    set_proxy_trap(scope, handler, "ownKeys", 1, None, xo_own_keys_trap);
    set_proxy_trap(scope, handler, "getPrototypeOf", 1, None, xo_get_proto_trap);
    set_proxy_trap(
        scope,
        handler,
        "isExtensible",
        1,
        None,
        xo_is_extensible_trap,
    );
    v8::Proxy::new(scope, target, handler).map(Into::into)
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

fn is_iframe_connected(scope: &v8::PinScope, iframe_el: v8::Local<v8::Object>) -> bool {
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
pub(crate) fn on_iframe_srcdoc_set(
    scope: &mut v8::PinScope,
    iframe_el: v8::Local<v8::Object>,
    new_srcdoc: &str,
) {
    if !get_private(scope, iframe_el, PRIV_IFRAME_CW).is_some_and(|v| v.is_object()) {
        return;
    }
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
    let parent_win = owner_window_of(scope, iframe_el);
    let src_class = classify_iframe_src(scope, parent_win, iframe_el);

    if let Some(existing_cw) = get_private(scope, iframe_el, PRIV_IFRAME_CW)
        && existing_cw.is_object()
    {
        let was_xo = get_private(scope, iframe_el, PRIV_IFRAME_IS_XO)
            .map(|v| v.boolean_value(scope))
            .unwrap_or(false);
        if let IframeSrcClass::CrossOrigin { parent_origin } = src_class {
            if !was_xo && let Some(proxy) = make_cross_origin_proxy(scope, &parent_origin) {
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
        let proxy = make_cross_origin_proxy(scope, &parent_origin)?;
        set_private(scope, iframe_el, PRIV_IFRAME_CW, proxy.into());
        set_private(scope, iframe_el, PRIV_IFRAME_CD, v8::null(scope).into());
        set_private(
            scope,
            iframe_el,
            PRIV_IFRAME_IS_XO,
            v8::Boolean::new(scope, true).into(),
        );
        if is_iframe_connected(scope, iframe_el) {
            register_single_frame_on_window(scope, parent_win, iframe_el);
        }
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
    if is_iframe_connected(scope, iframe_el) {
        register_single_frame_on_window(scope, parent_win, iframe_el);
    }
    Some(cw.into())
}

/// Native `HTMLIFrameElement.prototype.contentDocument` getter.
pub(crate) fn get_iframe_content_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iframe_el: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let _ = get_iframe_content_window(scope, iframe_el)?;
    get_private(scope, iframe_el, PRIV_IFRAME_CD)
}

// ---------------------------------------------------------------------------
// Frame indexing (`window[0..N]`, `window.length`, and nested `cw[0..N]`)
// ---------------------------------------------------------------------------

fn lazy_frame_getter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(iframe_el) = v8::Local::<v8::Object>::try_from(args.data()) else {
        rv.set_undefined();
        return;
    };
    match get_iframe_content_window(scope, iframe_el) {
        Some(cw) => rv.set(cw),
        None => rv.set_undefined(),
    }
}

fn get_or_create_win_frames<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    win: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Array> {
    if let Some(existing) = get_private(scope, win, PRIV_WIN_FRAMES)
        && let Ok(arr) = v8::Local::<v8::Array>::try_from(existing)
    {
        return arr;
    }
    let arr = v8::Array::new(scope, 0);
    set_private(scope, win, PRIV_WIN_FRAMES, arr.into());
    arr
}

fn define_frame_index_on_window(
    scope: &mut v8::PinScope,
    win: v8::Local<v8::Object>,
    idx: u32,
    iframe_el: v8::Local<v8::Object>,
    new_len: u32,
) {
    let Some(idx_key) = v8_str(scope, &idx.to_string()) else {
        return;
    };
    if let Some(getter) = v8::Function::builder(lazy_frame_getter_cb)
        .length(0)
        .data(iframe_el.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        let mut pd =
            v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
        pd.set_enumerable(true);
        pd.set_configurable(true);
        let _ = win.define_property(scope, idx_key.into(), &pd);
    }
    if let Some(len_key) = v8_str(scope, "length") {
        let len_val = v8::Integer::new_from_unsigned(scope, new_len);
        let mut pd = v8::PropertyDescriptor::new_from_value_writable(len_val.into(), true);
        pd.set_enumerable(true);
        pd.set_configurable(true);
        let _ = win.define_property(scope, len_key.into(), &pd);
    }
}

fn register_single_frame_on_window(
    scope: &mut v8::PinScope,
    win: v8::Local<v8::Object>,
    iframe_el: v8::Local<v8::Object>,
) {
    let frames = get_or_create_win_frames(scope, win);
    let cur_len = frames.length();
    for i in 0..cur_len {
        if let Some(existing) = frames.get_index(scope, i)
            && existing.strict_equals(iframe_el.into())
        {
            return;
        }
    }
    let idx = cur_len;
    let _ = frames.set_index(scope, idx, iframe_el.into());
    let new_len = idx + 1;

    // Define `win[idx]` and `win.length` inside `win`'s own creation context so
    // nested child realms expose `cw[0]` and `cw.length` both internally and
    // cross-context.
    if let Some(win_ctx) = win.get_creation_context(scope) {
        let ws = &mut v8::ContextScope::new(scope, win_ctx);
        define_frame_index_on_window(ws, win, idx, iframe_el, new_len);
    } else {
        define_frame_index_on_window(scope, win, idx, iframe_el, new_len);
    }
}

fn unregister_iframes_from_window(
    scope: &mut v8::PinScope,
    win: v8::Local<v8::Object>,
    removed_id: u32,
) {
    let Some(frames) = get_private(scope, win, PRIV_WIN_FRAMES)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    else {
        return;
    };
    let old_len = frames.length();
    if old_len == 0 {
        return;
    }
    let removed_ids = collect_iframe_node_ids(scope, removed_id);
    if removed_ids.is_empty() {
        return;
    }
    let mut kept: Vec<v8::Local<v8::Object>> = Vec::with_capacity(old_len as usize);
    for i in 0..old_len {
        let Some(item) = frames.get_index(scope, i) else {
            continue;
        };
        let Ok(obj) = v8::Local::<v8::Object>::try_from(item) else {
            continue;
        };
        if try_node_id(scope, obj.into()).is_some_and(|id| removed_ids.contains(&id)) {
            continue;
        }
        kept.push(obj);
    }
    let new_len = kept.len() as u32;
    if new_len == old_len {
        return;
    }
    if new_len == 0 {
        delete_private(scope, win, PRIV_WIN_FRAMES);
    } else {
        let new_arr = v8::Array::new(scope, new_len as i32);
        for (i, obj) in kept.iter().enumerate() {
            let _ = new_arr.set_index(scope, i as u32, (*obj).into());
        }
        set_private(scope, win, PRIV_WIN_FRAMES, new_arr.into());
    }
    let update_win = |ws: &mut v8::PinScope| {
        for (i, obj) in kept.iter().enumerate() {
            define_frame_index_on_window(ws, win, i as u32, *obj, new_len);
        }
        for i in new_len..old_len {
            if let Some(k) = v8_str(ws, &i.to_string()) {
                let _ = win.delete(ws, k.into());
            }
        }
        if new_len == 0
            && let Some(len_key) = v8_str(ws, "length")
        {
            let zero = v8::Integer::new(ws, 0);
            let mut pd = v8::PropertyDescriptor::new_from_value_writable(zero.into(), true);
            pd.set_enumerable(true);
            pd.set_configurable(true);
            let _ = win.define_property(ws, len_key.into(), &pd);
        }
    };
    if let Some(win_ctx) = win.get_creation_context(scope) {
        let ws = &mut v8::ContextScope::new(scope, win_ctx);
        update_win(ws);
    } else {
        update_win(scope);
    }
}

/// Unregister any `<iframe>` elements within `removed_id` from the main Window's
/// `PRIV_WIN_FRAMES` / `window[0..N]` / `window.length` registry so detached
/// iframe realms are eligible for immediate V8 GC.
pub(crate) fn unregister_removed_iframes(scope: &mut v8::PinScope, removed_id: u32) {
    let main_win = get_cached_wrapper(scope, NodeId::DOCUMENT.to_raw())
        .and_then(|d| d.get_creation_context(scope))
        .map(|c| c.global(scope))
        .unwrap_or_else(|| scope.get_current_context().global(scope));
    unregister_iframes_from_window(scope, main_win, removed_id);
}

/// Unregister any nested `<iframe>` elements within `removed_id` from an outer
/// iframe document's `contentWindow` (`cw[0..N]` / `cw.length`).
pub(crate) fn unregister_nested_iframes(
    scope: &mut v8::PinScope,
    iframe_doc_id: u32,
    removed_id: u32,
) {
    if iframe_doc_id == NodeId::DOCUMENT.to_raw() || !is_iframe_doc(scope, iframe_doc_id) {
        return;
    }
    let Some(doc_obj) = get_cached_wrapper(scope, iframe_doc_id) else {
        return;
    };
    let Some(cw) = get_private(scope, doc_obj, PRIV_DOC_DEFAULT_VIEW)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    unregister_iframes_from_window(scope, cw, removed_id);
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

/// Register any `<iframe>` elements within `node_obj` onto the main Window's
/// `window[0..N]` / `window.length` frame registry.
pub(crate) fn register_appended_iframes(scope: &mut v8::PinScope, node_obj: v8::Local<v8::Object>) {
    let win = scope.get_current_context().global(scope);
    let Some(root_id) = try_node_id(scope, node_obj.into()) else {
        if WebIdlStore::is_instance(scope, node_obj.into(), InterfaceId::HtmlIFrameElement) {
            register_single_frame_on_window(scope, win, node_obj);
        }
        return;
    };
    let ids = collect_iframe_node_ids(scope, root_id);
    for id in ids {
        if let Some(ifr) = wrap_node(scope, id) {
            register_single_frame_on_window(scope, win, ifr);
        }
    }
}

/// Register any nested `<iframe>` elements within `node_obj` onto `iframe_doc`'s
/// owning `contentWindow` (`cw[0..N]` / `cw.length`).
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
        if let Some(ifr) = wrap_node(scope, id) {
            register_single_frame_on_window(scope, cw, ifr);
        }
    }
}

/// Clear all main-window `window[0..N]` frame indices, reset `window.length` to
/// `0`, and drop `PRIV_WIN_FRAMES` on warm reuse (`Page::reset_for_reuse`) so
/// every detached or cyclic iframe realm is reclaimed by V8 GC.
pub(crate) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let tracked_len = get_private(scope, global, PRIV_WIN_FRAMES)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
        .map(|a| a.length())
        .unwrap_or(0);
    let cur_len = get_prop(scope, global, "length")
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    let max_len = tracked_len.max(cur_len);

    for i in 0..max_len {
        if let Some(k) = v8_str(scope, &i.to_string()) {
            let _ = global.delete(scope, k.into());
        }
    }
    delete_private(scope, global, PRIV_WIN_FRAMES);

    if let Some(len_key) = v8_str(scope, "length") {
        let zero = v8::Integer::new(scope, 0);
        let mut pd = v8::PropertyDescriptor::new_from_value_writable(zero.into(), true);
        pd.set_enumerable(true);
        pd.set_configurable(true);
        let _ = global.define_property(scope, len_key.into(), &pd);
    }
}
