//! What custom elements hear: that they are defined now, came into the page or
//! left it, or that an attribute changed.

use super::construct::upgrade;
use super::reactions::{self, Reaction, enqueue, with_reactions};
use super::{
    PRIV_CE_DEF, PRIV_CER_BY_NAME, PRIV_DEF_ADOPTED, PRIV_DEF_ATTR_CHANGED, PRIV_DEF_CONNECTED,
    PRIV_DEF_DISCONNECTED, PRIV_DEF_MOVED, PRIV_DEF_OBSERVED, get_map,
    get_or_create_window_registry,
};
use crate::dom::NodeId;
use crate::dom::node::QualName;
use crate::js_runtime::webidl::builder::{get_private, v8_str, was_ended};
use crate::js_runtime::webidl::dom::arena_ops::{collect_custom_elements, with_dom};
use crate::js_runtime::webidl::dom::markup::Language;
use crate::js_runtime::webidl::dom::wrapper::{get_cached_wrapper, try_node_id, wrap_node};
use crate::js_runtime::webidl::events::dispatch::report_listener_exception;
use deno_core::v8;

fn call_lifecycle_fn(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    def: v8::Local<v8::Object>,
    slot: &str,
    argv: &[v8::Local<v8::Value>],
) {
    let Some(cb_val) = get_private(scope, def, slot) else {
        return;
    };
    let Ok(cb) = v8::Local::<v8::Function>::try_from(cb_val) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let _ = cb.call(tc, el.into(), argv);
    if !was_ended(tc)
        && let Some(error) = tc.exception()
    {
        report_listener_exception(tc, error);
    }
}

pub(super) fn has_callback(
    scope: &mut v8::PinScope,
    def: v8::Local<v8::Object>,
    slot: &str,
) -> bool {
    get_private(scope, def, slot).is_some_and(|callback| callback.is_function())
}

/// The definition of a custom element, unless it is still an unknown one.
fn definition_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    v8::Local::<v8::Object>::try_from(get_private(scope, el, PRIV_CE_DEF)?).ok()
}

pub(super) fn observed_includes(
    scope: &mut v8::PinScope,
    def: v8::Local<v8::Object>,
    attr_name: &str,
) -> bool {
    let Some(obs_val) = get_private(scope, def, PRIV_DEF_OBSERVED) else {
        return false;
    };
    let Ok(arr) = v8::Local::<v8::Array>::try_from(obs_val) else {
        return false;
    };
    let len = arr.length();
    for i in 0..len {
        if let Some(v) = arr.get_index(scope, i)
            && v.to_rust_string_lossy(scope) == attr_name
        {
            return true;
        }
    }
    false
}

/// What the page defines as `tag`.
pub(super) fn definition_named<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tag: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    if !reactions::are_possible(scope) || !tag.contains('-') {
        return None;
    }
    let registry = get_or_create_window_registry(scope)?;
    let by_name = get_map(scope, registry, PRIV_CER_BY_NAME)?;
    let tag = v8_str(scope, tag)?;
    v8::Local::<v8::Object>::try_from(by_name.get(scope, tag.into())?).ok()
}

/// Upgrade the element if the page defines its tag.
fn upgrade_element(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) {
    let Some(node_id) = try_node_id(scope, el.into()) else {
        return;
    };
    if !reactions::are_possible(scope) {
        return;
    }
    let tag = with_dom(scope, |dom| {
        let element = dom.get(NodeId::from_raw(node_id))?.as_element()?;
        element
            .can_be_upgraded()
            .then(|| element.name.local.clone())
    });
    if let Some(tag) = tag.flatten()
        && let Some(def) = definition_named(scope, &tag)
    {
        let def = v8::Global::new(scope, def);
        enqueue(scope, el, Reaction::Upgrade(def));
    }
}

/// The element `id` was in the page already when that became complete: it is
/// upgraded unless a script has done that.
pub(crate) fn completed(scope: &mut v8::PinScope, id: u32) {
    if let Some(el) = wrap_node(scope, id)
        && definition_of(scope, el).is_none()
    {
        upgrade_element(scope, el);
    }
}

/// The element `id` came into a document. If that has a window, it is upgraded
/// unless it is already.
pub(crate) fn connected(scope: &mut v8::PinScope, id: u32, has_window: bool) {
    let Some(el) = wrap_node(scope, id) else {
        return;
    };
    match definition_of(scope, el) {
        Some(def) if has_callback(scope, def, PRIV_DEF_CONNECTED) => {
            enqueue(scope, el, Reaction::Connected);
        }
        None if has_window => upgrade_element(scope, el),
        _ => {}
    }
}

/// The element `id` left its document.
pub(crate) fn disconnected(scope: &mut v8::PinScope, id: u32) {
    if let Some(el) = get_cached_wrapper(scope, id)
        && let Some(def) = definition_of(scope, el)
        && has_callback(scope, def, PRIV_DEF_DISCONNECTED)
    {
        enqueue(scope, el, Reaction::Disconnected);
    }
}

/// `moveBefore()` moved the element `id`.
pub(crate) fn moved(scope: &mut v8::PinScope, id: u32, has_window: bool) {
    if let Some(el) = get_cached_wrapper(scope, id)
        && let Some(def) = definition_of(scope, el)
        && has_callback(scope, def, PRIV_DEF_MOVED)
    {
        enqueue(scope, el, Reaction::Moved);
        return;
    }
    disconnected(scope, id);
    connected(scope, id, has_window);
}

/// The element `id` went from the document `from` to the document `to`.
pub(crate) fn adopted(scope: &mut v8::PinScope, id: u32, from: u32, to: u32) {
    if let Some(el) = get_cached_wrapper(scope, id)
        && let Some(def) = definition_of(scope, el)
        && has_callback(scope, def, PRIV_DEF_ADOPTED)
    {
        enqueue(scope, el, Reaction::Adopted { from, to });
    }
}

/// The attribute `name` of an element changed.
pub(crate) fn attribute_changed(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    name: &QualName,
    old: Option<&str>,
    new: Option<&str>,
) {
    if reactions::are_possible(scope)
        && let Some(def) = definition_of(scope, el)
        && observed_includes(scope, def, &name.local)
    {
        let reaction = Reaction::AttributeChanged {
            name: name.clone(),
            old: old.map(str::to_string),
            new: new.map(str::to_string),
        };
        enqueue(scope, el, reaction);
    }
}

/// Tell the element `id` of something that has happened to it.
pub(super) fn tell(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    id: u32,
    reaction: Reaction,
) {
    if let Reaction::Upgrade(def) = reaction {
        let def = v8::Local::new(scope, def);
        upgrade(scope, el, id, def);
        return;
    }
    let Some(def) = definition_of(scope, el) else {
        return;
    };
    match reaction {
        Reaction::Upgrade(_) => {}
        Reaction::Connected => call_lifecycle_fn(scope, el, def, PRIV_DEF_CONNECTED, &[]),
        Reaction::Disconnected => call_lifecycle_fn(scope, el, def, PRIV_DEF_DISCONNECTED, &[]),
        Reaction::Moved => call_lifecycle_fn(scope, el, def, PRIV_DEF_MOVED, &[]),
        Reaction::Adopted { from, to } => {
            if let (Some(from), Some(to)) = (wrap_node(scope, from), wrap_node(scope, to)) {
                let args = [from.into(), to.into()];
                call_lifecycle_fn(scope, el, def, PRIV_DEF_ADOPTED, &args);
            }
        }
        Reaction::AttributeChanged { name, old, new } => {
            let args = [
                Some(name.local.as_str()),
                old.as_deref(),
                new.as_deref(),
                name.ns.as_deref(),
            ];
            let args = args.map(|text| {
                let text = text.and_then(|text| v8_str(scope, text));
                text.map_or_else(|| v8::null(scope).into(), v8::Local::<v8::Value>::from)
            });
            call_lifecycle_fn(scope, el, def, PRIV_DEF_ATTR_CHANGED, &args);
        }
    }
}

/// Upgrade the custom elements in the trees `roots` that the page defines.
pub(crate) fn upgrade_all(scope: &mut v8::PinScope, roots: &[u32]) {
    if !reactions::are_possible(scope) {
        return;
    }
    with_reactions(scope, |scope| {
        for &root in roots {
            let elements = with_dom(scope, |dom| collect_custom_elements(dom, root));
            for id in elements.unwrap_or_default() {
                if let Some(element) = wrap_node(scope, id) {
                    upgrade_element(scope, element);
                }
            }
        }
    });
}

/// Upgrade matching descendants under `root_id` in tree order using `reg`. The
/// content of a template and other documents have no custom elements.
pub(super) fn upgrade_subtree(
    scope: &mut v8::PinScope,
    reg: v8::Local<v8::Object>,
    root_id: u32,
    only_tag: Option<&str>,
) {
    let Some(by_name) = get_map(scope, reg, PRIV_CER_BY_NAME) else {
        return;
    };
    if by_name.size() == 0 || !Language::of(scope, root_id).scripting {
        return;
    }
    let candidates: Vec<(u32, String)> = with_dom(scope, |dom| {
        dom.shadow_including(NodeId::from_raw(root_id))
            .filter_map(|node| {
                let element = node.as_element().filter(|el| el.can_be_upgraded())?;
                let tag = element.name.local.as_str();
                let is_wanted = only_tag.is_none_or(|only| tag == only);
                is_wanted.then(|| (node.id.to_raw(), tag.to_string()))
            })
            .collect()
    })
    .unwrap_or_default();

    with_reactions(scope, |scope| {
        for (cid, tag) in candidates {
            let Some(key) = v8_str(scope, &tag) else {
                continue;
            };
            if let Some(def) = by_name
                .get(scope, key.into())
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                && let Some(el) = wrap_node(scope, cid)
            {
                let def = v8::Global::new(scope, def);
                enqueue(scope, el, Reaction::Upgrade(def));
            }
        }
    });
}
