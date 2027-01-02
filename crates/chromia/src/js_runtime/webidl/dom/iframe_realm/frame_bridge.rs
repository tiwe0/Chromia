//! Rust-side bridge into native same-origin `<iframe>` `v8::Context` realms for
//! [`crate::page_frames`].
//!
//! Preserves the Cycle-Free GC Invariant: ZERO `v8::Global<v8::Context>` or
//! per-iframe `v8::Global<v8::Object>` roots! Every re-entry borrows a transient
//! `v8::Local<v8::Context>` from `PRIV_IFRAME_ANCHOR.get_creation_context(scope)`.

use super::super::arena_ops::{get_attr, has_attr, query_selector_in_root, with_dom};
use super::super::wrapper::{get_cached_wrapper, try_node_id, wrap_node};
use super::{
    PRIV_IFRAME_ANCHOR, PRIV_IFRAME_CD, PRIV_IFRAME_IS_XO, PRIV_IFRAME_LOADED_SRC,
    get_iframe_content_window_with_html, owner_window_of,
};
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::get_private;
use crate::js_runtime::webidl::navigation;
use deno_core::v8;

/// Origin classification and resolved URL for an `<iframe>` element.
#[derive(Debug, Clone)]
pub(crate) enum FrameSrcClass {
    /// `srcdoc`, empty `src`, `about:blank`, `about:srcdoc`, or `javascript:`.
    SameOriginInline { url: String },
    /// Same-origin `http(s)` URL.
    SameOriginUrl(String),
    /// Cross-origin URL (different origin or opaque scheme like `data:`).
    CrossOrigin { resolved_url: String },
}

impl FrameSrcClass {
    pub(crate) fn is_same_origin(&self) -> bool {
        !matches!(self, Self::CrossOrigin { .. })
    }

    pub(crate) fn resolved_url(&self) -> &str {
        match self {
            Self::SameOriginInline { url }
            | Self::SameOriginUrl(url)
            | Self::CrossOrigin { resolved_url: url } => url,
        }
    }
}

/// What the frame `iframe_node_id` shows, seen from the window that it is in.
pub(crate) fn classify_iframe_node(
    scope: &mut v8::PinScope,
    iframe_node_id: u32,
) -> Option<FrameSrcClass> {
    let iframe_el = wrap_node(scope, iframe_node_id)?;
    let window = owner_window_of(scope, iframe_el);
    navigation::in_window(scope, window, |scope| classify(scope, iframe_node_id))
}

fn classify(scope: &mut v8::PinScope, iframe: u32) -> FrameSrcClass {
    let inline = |url: &str| FrameSrcClass::SameOriginInline {
        url: url.to_string(),
    };
    let attributes = |dom: &Dom| {
        (
            has_attr(dom, iframe, "srcdoc"),
            get_attr(dom, iframe, "src"),
        )
    };
    let (has_srcdoc, src) = with_dom(scope, attributes).unwrap_or_default();
    if has_srcdoc {
        return inline("about:srcdoc");
    }
    let src = src.filter(|src| !src.trim().is_empty());
    let Some(url) = src.and_then(|src| navigation::resolve_url(scope, &src)) else {
        return inline("about:blank");
    };
    match url.scheme() {
        "about" if url.path() == "srcdoc" => inline("about:srcdoc"),
        "about" | "javascript" => inline("about:blank"),
        "http" | "https" if url.origin() == navigation::origin(scope) => {
            FrameSrcClass::SameOriginUrl(url.into())
        }
        _ => FrameSrcClass::CrossOrigin {
            resolved_url: url.into(),
        },
    }
}

/// Returns `true` when `iframe_node_id` already has a materialized native
/// same-origin `v8::Context` realm matching `expected_src` (when `Some`).
pub(crate) fn is_same_origin_materialized(
    scope: &mut v8::PinScope,
    iframe_node_id: u32,
    expected_src: Option<&str>,
) -> bool {
    let Some(iframe_el) = get_cached_wrapper(scope, iframe_node_id) else {
        return false;
    };
    let is_xo = get_private(scope, iframe_el, PRIV_IFRAME_IS_XO)
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    if is_xo
        || get_private(scope, iframe_el, PRIV_IFRAME_ANCHOR)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .is_none()
    {
        return false;
    }
    if let Some(want_src) = expected_src {
        let loaded = get_private(scope, iframe_el, PRIV_IFRAME_LOADED_SRC)
            .filter(|v| v.is_string())
            .map(|v| v.to_rust_string_lossy(scope))
            .unwrap_or_default();
        return loaded == want_src;
    }
    true
}

/// Ensure the same-origin native `v8::Context` realm is materialized for
/// `iframe_node_id` (using `preloaded_html` when available) and return its
/// child `HTMLDocument` arena `NodeId` (`u32`).
pub(crate) fn ensure_same_origin_doc_id(
    scope: &mut v8::PinScope,
    iframe_node_id: u32,
    preloaded_html: Option<&str>,
) -> Option<u32> {
    let iframe_el = wrap_node(scope, iframe_node_id)?;
    let _ = get_iframe_content_window_with_html(scope, iframe_el, preloaded_html)?;
    let is_xo = get_private(scope, iframe_el, PRIV_IFRAME_IS_XO)
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    if is_xo {
        return None;
    }
    let doc_obj = get_private(scope, iframe_el, PRIV_IFRAME_CD)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    try_node_id(scope, doc_obj.into())
}

/// Enter `iframe_node_id`'s native same-origin `v8::Context` via
/// `PRIV_IFRAME_ANCHOR.get_creation_context` and run `f` inside a fresh
/// `v8::ContextScope`.
pub(crate) fn with_same_origin_context<R>(
    scope: &mut v8::PinScope,
    iframe_node_id: u32,
    preloaded_html: Option<&str>,
    f: impl FnOnce(&mut v8::PinScope<'_, '_>) -> R,
) -> Option<R> {
    let iframe_el = wrap_node(scope, iframe_node_id)?;
    let _ = get_iframe_content_window_with_html(scope, iframe_el, preloaded_html)?;
    let is_xo = get_private(scope, iframe_el, PRIV_IFRAME_IS_XO)
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    if is_xo {
        return None;
    }
    let anchor = get_private(scope, iframe_el, PRIV_IFRAME_ANCHOR)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let child_ctx = anchor.get_creation_context(scope)?;
    let cs = &mut v8::ContextScope::new(scope, child_ctx);
    Some(f(cs))
}

/// Enter a chain of nested same-origin iframe `v8::Context` realms starting
/// from the current context (empty chain runs directly in `scope`).
pub(crate) fn with_same_origin_chain<R>(
    scope: &mut v8::PinScope,
    chain: &[u32],
    f: impl FnOnce(&mut v8::PinScope<'_, '_>) -> R,
) -> Option<R> {
    match chain.split_first() {
        None => Some(f(scope)),
        Some((&first, rest)) => {
            with_same_origin_context(scope, first, None, |cs| with_same_origin_chain(cs, rest, f))
                .flatten()
        }
    }
}

/// Query CSS `selector` inside document `doc_id` (`NodeId::DOCUMENT` or a
/// same-origin iframe document). Returns `Ok(Some(node_id))` when the matched
/// element is an `<iframe>`, `Ok(None)` when unmatched or not an `<iframe>`,
/// and `Err(msg)` when `selector` is syntactically invalid.
pub(crate) fn query_iframe_in_doc(
    scope: &mut v8::PinScope,
    doc_id: u32,
    selector: &str,
) -> Result<Option<u32>, String> {
    let res = query_selector_in_root(scope, doc_id, selector, true)
        .ok_or_else(|| "DOM unavailable".to_string())?;
    let matched = res.map_err(|e| format!("invalid CSS selector '{selector}': {e}"))?;
    let Some(nid) = matched.into_iter().next() else {
        return Ok(None);
    };
    let is_iframe = with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(nid))
            .and_then(|n| n.as_element())
            .is_some_and(|el| el.name.local.eq_ignore_ascii_case("iframe"))
    })
    .unwrap_or(false);
    if is_iframe { Ok(Some(nid)) } else { Ok(None) }
}

/// Read `(name, id_attr, src)` attributes and direct child `<iframe>` nodes
/// inside document `doc_id`.
pub(crate) fn read_iframe_attrs(
    scope: &v8::PinScope,
    iframe_node_id: u32,
) -> (Option<String>, Option<String>, Option<String>) {
    with_dom(scope, |dom| {
        let name = get_attr(dom, iframe_node_id, "name").filter(|s| !s.is_empty());
        let id_attr = get_attr(dom, iframe_node_id, "id").filter(|s| !s.is_empty());
        let src = get_attr(dom, iframe_node_id, "src").filter(|s| !s.is_empty());
        (name, id_attr, src)
    })
    .unwrap_or((None, None, None))
}
