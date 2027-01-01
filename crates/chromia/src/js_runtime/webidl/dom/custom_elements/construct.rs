//! How custom elements come to be: a script calls the constructor or
//! `createElement()`, or an element that is there already is upgraded
//! (<https://html.spec.whatwg.org/#custom-elements-core-concepts>).

use super::lifecycle::{definition_named, has_callback, observed_includes};
use super::reactions::{self, Reaction};
use super::{
    PRIV_CE_DEF, PRIV_CER_BY_CTOR, PRIV_DEF_ATTR_CHANGED, PRIV_DEF_CTOR, PRIV_DEF_NAME,
    PRIV_DEF_PROTO, PRIV_DEF_STACK, get_map, get_or_create_window_registry,
};
use crate::dom::NodeId;
use crate::dom::node::{ElementData, QualName, Upgrade};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, throw_dom_exception, throw_type_error, v8_str, was_ended,
};
use crate::js_runtime::webidl::dom::arena_ops::{
    HTML_NS, attrs_of, is_in_active_document, with_dom, with_dom_mut, with_dom_state_mut,
};
use crate::js_runtime::webidl::dom::document::iframe_doc::node_document_id;
use crate::js_runtime::webidl::dom::wrapper::{
    DomNodeState, cache_wrapper, document_of_window, set_owner_doc, try_node_id,
};
use crate::js_runtime::webidl::events::dispatch::report_listener_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

fn set_upgrade(scope: &v8::PinScope, id: u32, upgrade: Upgrade) {
    with_dom_state_mut(scope, |state| {
        let id = NodeId::from_raw(id);
        if let Some(element) = state.dom.get_mut(id).and_then(|n| n.as_element_mut()) {
            element.upgrade = upgrade;
            if upgrade == Upgrade::Done {
                state.layout_engine.mark_node_style_dirty(id); // `:defined`
            }
        }
    });
}

/// The element `id` is what `def` says.
fn set_definition(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    id: u32,
    def: v8::Local<v8::Object>,
) {
    set_private(scope, el, PRIV_CE_DEF, def.into());
    set_upgrade(scope, id, Upgrade::Done);
}

/// Make an element what its definition says.
pub(super) fn upgrade(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
    def: v8::Local<v8::Object>,
) {
    let can_be_upgraded = with_dom(scope, |dom| {
        let node = dom.get(NodeId::from_raw(node_id))?;
        node.as_element().map(ElementData::can_be_upgraded)
    });
    if can_be_upgraded.flatten() != Some(true) {
        return;
    }
    let Some(ctor_val) = get_private(scope, def, PRIV_DEF_CTOR) else {
        return;
    };
    let Ok(ctor) = v8::Local::<v8::Function>::try_from(ctor_val) else {
        return;
    };
    let Some(stack_val) = get_private(scope, def, PRIV_DEF_STACK) else {
        return;
    };
    let Ok(stack) = v8::Local::<v8::Array>::try_from(stack_val) else {
        return;
    };

    // It hears of what it is now, and not of what its constructor changes.
    let (attrs, is_connected) = with_dom(scope, |dom| {
        let attrs = attrs_of(dom, node_id).to_vec();
        (attrs, is_in_active_document(dom, node_id))
    })
    .unwrap_or_default();

    // The constructor of `HTMLElement` takes it from there.
    let prev_len = stack.length();
    stack.set_index(scope, prev_len, el.into());
    set_upgrade(scope, node_id, Upgrade::Tried);

    let constructed_ok = {
        v8::tc_scope!(let tc, scope);
        if let Some(made) = ctor.new_instance(tc, &[])
            && !made.strict_equals(el.into())
        {
            throw_type_error(
                tc,
                "custom element constructors must call super() first and must not return a different object",
            );
        }
        if !was_ended(tc)
            && let Some(error) = tc.exception()
        {
            report_listener_exception(tc, error);
        }
        !tc.has_caught()
    };

    // Always pop construction stack entry even if the user constructor threw.
    if let Some(lk) = v8_str(scope, "length") {
        let len_v = v8::Integer::new_from_unsigned(scope, prev_len);
        let _ = stack.set(scope, lk.into(), len_v.into());
    }

    if !constructed_ok {
        return;
    }
    set_definition(scope, el, node_id, def);

    let mut reactions = Vec::new();
    if has_callback(scope, def, PRIV_DEF_ATTR_CHANGED) {
        for attr in attrs {
            if observed_includes(scope, def, &attr.name.local) {
                reactions.push(Reaction::AttributeChanged {
                    name: attr.name,
                    old: None,
                    new: Some(attr.value),
                });
            }
        }
    }
    if is_connected {
        reactions.push(Reaction::Connected);
    }
    reactions::enqueue_first(scope, node_id, reactions);
}

/// Native `HTMLElement` constructor implementing the WHATWG HTML §4.13.2
/// custom element construction stack (supports both `createElement` upgrades
/// AND direct `new MyCustomElement()` / `super()`).
pub(crate) fn construct_html_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'HTMLElement': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    let new_target = args.new_target();
    let Ok(new_target_obj) = v8::Local::<v8::Object>::try_from(new_target) else {
        throw_type_error(
            scope,
            "Failed to construct 'HTMLElement': Illegal constructor",
        );
        return;
    };
    let html_ctor = WebIdlStore::get_template(scope, InterfaceId::HtmlElement)
        .and_then(|t| t.get_function(scope));
    if html_ctor.is_some_and(|c| new_target.strict_equals(c.into())) {
        throw_type_error(
            scope,
            "Failed to construct 'HTMLElement': Illegal constructor",
        );
        return;
    }

    let Some(reg) = get_or_create_window_registry(scope) else {
        throw_type_error(
            scope,
            "Failed to construct 'HTMLElement': Illegal constructor",
        );
        return;
    };
    let Some(by_ctor) = get_map(scope, reg, PRIV_CER_BY_CTOR) else {
        throw_type_error(
            scope,
            "Failed to construct 'HTMLElement': Illegal constructor",
        );
        return;
    };
    let Some(def) = by_ctor
        .get(scope, new_target)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        throw_type_error(
            scope,
            "Failed to construct 'HTMLElement': Illegal constructor",
        );
        return;
    };

    let target_proto = get_prop(scope, new_target_obj, "prototype")
        .filter(|v| v.is_object())
        .or_else(|| get_private(scope, def, PRIV_DEF_PROTO));

    let Some(stack) = get_private(scope, def, PRIV_DEF_STACK)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    else {
        return;
    };
    let stack_len = stack.length();
    if stack_len == 0 {
        let Some(name_v) = get_private(scope, def, PRIV_DEF_NAME) else {
            return;
        };
        let tag_name = name_v.to_rust_string_lossy(scope);
        let Some(node_id) = with_dom_mut(scope, |dom| {
            dom.create_element(QualName::with_ns(HTML_NS, &tag_name), Vec::new())
                .to_raw()
        }) else {
            return;
        };
        let document = document_of_window(scope);
        set_owner_doc(scope, node_id, document);
        let Some(el) =
            WebIdlStore::new_instance(scope, InterfaceId::HtmlElement, DomNodeState { node_id })
        else {
            return;
        };
        if let Some(proto) = target_proto {
            let _ = el.set_prototype(scope, proto);
        }
        cache_wrapper(scope, node_id, el);
        set_definition(scope, el, node_id, def);
        rv.set(el.into());
        return;
    }

    let Some(top) = stack.get_index(scope, stack_len - 1) else {
        return;
    };
    if top.is_false() {
        throw_type_error(
            scope,
            "Failed to construct 'HTMLElement': This instance is already constructed",
        );
        return;
    }
    let Ok(el) = v8::Local::<v8::Object>::try_from(top) else {
        return;
    };
    let marker = v8::Boolean::new(scope, false);
    stack.set_index(scope, stack_len - 1, marker.into());
    if let Some(proto) = target_proto {
        let _ = el.set_prototype(scope, proto);
    }
    rv.set(el.into());
}

/// The element that the constructor of `name` makes, if the page defines one,
/// for the method `method` of `Document`. If the constructor fails, it is an
/// unknown element for ever (<https://dom.spec.whatwg.org/#concept-create-element>).
pub(crate) fn create<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &QualName,
    document: u32,
    method: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let def = definition_named(scope, &name.local)?;
    let ctor = get_private(scope, def, PRIV_DEF_CTOR)?;
    let ctor = v8::Local::<v8::Function>::try_from(ctor).ok()?;
    {
        v8::tc_scope!(let tc, scope);
        if let Some(made) = ctor.new_instance(tc, &[]) {
            let Err(Refused { reason, error }) = check_made(tc, made, name, document) else {
                return Some(made);
            };
            let message = format!("Failed to execute '{method}' on 'Document': {reason}");
            match error {
                None => throw_type_error(tc, &message),
                Some(error) => throw_dom_exception(tc, &message, error),
            };
        }
        if !was_ended(tc)
            && let Some(error) = tc.exception()
        {
            report_listener_exception(tc, error);
        }
    }
    let node_id = with_dom_mut(scope, |dom| {
        dom.create_element(name.clone(), Vec::new()).to_raw()
    })?;
    set_owner_doc(scope, node_id, document);
    let state = DomNodeState { node_id };
    let element = WebIdlStore::new_instance(scope, InterfaceId::HtmlUnknownElement, state)?;
    cache_wrapper(scope, node_id, element);
    set_upgrade(scope, node_id, Upgrade::Tried);
    Some(element)
}

/// Why `createElement()` does not take what a constructor made.
struct Refused {
    reason: &'static str,
    /// The name of the `DOMException`, or a `TypeError`.
    error: Option<&'static str>,
}

/// Whether `made` is a new and empty element `name` of `document`.
fn check_made(
    scope: &mut v8::PinScope,
    made: v8::Local<v8::Object>,
    name: &QualName,
    document: u32,
) -> Result<(), Refused> {
    let id = try_node_id(scope, made.into());
    let is_html = id.and_then(|id| {
        with_dom(scope, |dom| {
            let element = dom.get(NodeId::from_raw(id))?.as_element()?;
            Some(element.name.is_html())
        })?
    });
    let (Some(id), Some(true)) = (id, is_html) else {
        return Err(Refused {
            reason: "The result must implement HTMLElement interface",
            error: None,
        });
    };
    let its_document = node_document_id(scope, id);
    let reason = with_dom(scope, |dom| {
        let node = dom.get(NodeId::from_raw(id))?;
        let element = node.as_element()?;
        if !element.attrs.is_empty() {
            Some("The result must not have attributes")
        } else if node.first_child.is_some() {
            Some("The result must not have children")
        } else if node.parent.is_some() {
            Some("The result must not have a parent")
        } else if its_document != Some(document) {
            Some("The result must be in the same document")
        } else if element.name.local != name.local {
            Some("The result must have the same localName")
        } else {
            None
        }
    });
    match reason.flatten() {
        None => Ok(()),
        Some(reason) => Err(Refused {
            reason,
            error: Some("NotSupportedError"),
        }),
    }
}
