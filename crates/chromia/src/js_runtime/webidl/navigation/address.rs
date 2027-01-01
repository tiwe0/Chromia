//! The address of a document or worker, and what the addresses in it mean.

use super::location::href_of_window;
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::get_private;
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, with_dom};
use crate::js_runtime::webidl::dom::{PRIV_WIN_DOCUMENT, try_node_id};
use crate::js_runtime::webidl::window_env::{PRIV_WIN_PARENT, is_worker_realm};
use crate::js_runtime::webidl::workers::href_of_worker;
use deno_core::v8;
use url::{Origin, Url};

const BLANK: &str = "about:blank";

/// The address of the document or worker that `scope` runs in.
pub(crate) fn current_href(scope: &mut v8::PinScope) -> String {
    let href = if is_worker_realm(scope) {
        href_of_worker(scope)
    } else {
        href_of_window(scope)
    };
    href.unwrap_or_else(|| BLANK.to_string())
}

/// [`current_href`], or `about:blank` if that cannot be read as an address.
pub(crate) fn current_url(scope: &mut v8::PinScope) -> Url {
    let href = current_href(scope);
    let blank = |_| Url::parse(BLANK).expect("about:blank is an address");
    Url::parse(&href).unwrap_or_else(blank)
}

/// The origin of the document or worker that `scope` runs in.
pub(crate) fn origin(scope: &mut v8::PinScope) -> Origin {
    let address = current_url(scope);
    match window_around(scope, &address) {
        Some(window) => origin(&mut v8::ContextScope::new(scope, window)),
        None => address.origin(),
    }
}

/// What relative addresses are relative to: the `<base>` of the document, else
/// its own address.
pub(crate) fn base_url(scope: &mut v8::PinScope) -> Url {
    let mut address = current_url(scope);
    if let Some(window) = window_around(scope, &address) {
        address = base_url(&mut v8::ContextScope::new(scope, window));
    }
    let window = scope.get_current_context().global(scope);
    let document = get_private(scope, window, PRIV_WIN_DOCUMENT)
        .and_then(|document| try_node_id(scope, document))
        .map_or(NodeId::DOCUMENT, NodeId::from_raw);
    let base = with_dom(scope, |dom| dom.base_url(document, &address));
    base.flatten().unwrap_or(address)
}

/// The address that a script or an attribute means with `written`.
pub(crate) fn resolve_url(scope: &mut v8::PinScope, written: &str) -> Option<Url> {
    base_url(scope).join(written).ok()
}

/// What a script reads from the attribute `name`, which holds an address.
pub(crate) fn address_in_attribute(scope: &mut v8::PinScope, element: u32, name: &str) -> String {
    match with_dom(scope, |dom| get_attr(dom, element, name)).flatten() {
        Some(written) => resolve_url(scope, &written).map_or(written, Into::into),
        None => String::new(),
    }
}

/// The window around a frame that goes by it, as a frame at `about:blank` or
/// `about:srcdoc` has no address of its own.
fn window_around<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    address: &Url,
) -> Option<v8::Local<'s, v8::Context>> {
    if address.scheme() != "about" {
        return None;
    }
    let window = scope.get_current_context().global(scope);
    let parent = get_private(scope, window, PRIV_WIN_PARENT)?;
    let parent = v8::Local::<v8::Object>::try_from(parent).ok()?;
    parent.get_creation_context(scope)
}

/// Run `f` in the context of `window`.
pub(crate) fn in_window<R>(
    scope: &mut v8::PinScope,
    window: v8::Local<v8::Object>,
    f: impl FnOnce(&mut v8::PinScope) -> R,
) -> Option<R> {
    let context = window.get_creation_context(scope)?;
    Some(f(&mut v8::ContextScope::new(scope, context)))
}
