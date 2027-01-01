//! ES6 `HTMLElement` construction stack (`construct_html_element`) and direct
//! Rust custom element upgrade & lifecycle notification hooks
//! (`upgrade_element`, `notify_connected`, `notify_disconnected`,
//! `notify_attr_changed`, `upgrade_subtree`).

use super::{
    PRIV_CE_DEF, PRIV_CE_UPGRADED, PRIV_CER_BY_CTOR, PRIV_CER_BY_NAME, PRIV_DEF_ATTR_CHANGED,
    PRIV_DEF_CONNECTED, PRIV_DEF_CTOR, PRIV_DEF_DISCONNECTED, PRIV_DEF_MOVED, PRIV_DEF_NAME,
    PRIV_DEF_OBSERVED, PRIV_DEF_PROTO, PRIV_DEF_STACK, get_map, get_or_create_window_registry,
};
use crate::dom::NodeId;
use crate::dom::node::QualName;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, throw_dom_exception, throw_type_error, v8_str, was_ended,
};
use crate::js_runtime::webidl::dom::arena_ops::{
    HTML_NS, attrs_of, collect_custom_elements, is_in_active_document, with_dom, with_dom_mut,
};
use crate::js_runtime::webidl::dom::markup::Language;
use crate::js_runtime::webidl::dom::wrapper::{
    DomNodeState, cache_wrapper, try_node_id, wrap_node,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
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
    was_ended(tc);
}

fn observed_includes(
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

pub(super) fn upgrade_element_with_def(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
    def: v8::Local<v8::Object>,
) {
    if get_private(scope, el, PRIV_CE_UPGRADED).is_some_and(|v| v.is_true()) {
        return;
    }
    let Some(ctor_val) = get_private(scope, def, PRIV_DEF_CTOR) else {
        return;
    };
    let Ok(ctor) = v8::Local::<v8::Function>::try_from(ctor_val) else {
        return;
    };
    let Some(proto_val) = get_private(scope, def, PRIV_DEF_PROTO) else {
        return;
    };
    let Some(stack_val) = get_private(scope, def, PRIV_DEF_STACK) else {
        return;
    };
    let Ok(stack) = v8::Local::<v8::Array>::try_from(stack_val) else {
        return;
    };

    // Push `el` onto this definition's per-definition construction stack,
    // saving the prior prototype so any failed upgrade restores it cleanly.
    let prev_proto = el.get_prototype(scope);
    let prev_len = stack.length();
    stack.set_index(scope, prev_len, el.into());
    let _ = el.set_prototype(scope, proto_val);

    let constructed_ok = {
        v8::tc_scope!(let tc, scope);
        let res = ctor.new_instance(tc, &[]);
        was_ended(tc);
        !tc.has_caught() && res.is_some_and(|r| r.strict_equals(el.into()))
    };

    // Always pop construction stack entry even if the user constructor threw.
    if let Some(lk) = v8_str(scope, "length") {
        let len_v = v8::Integer::new_from_unsigned(scope, prev_len);
        let _ = stack.set(scope, lk.into(), len_v.into());
    }

    if !constructed_ok {
        if let Some(pp) = prev_proto {
            let _ = el.set_prototype(scope, pp);
        }
        return;
    }

    let t = v8::Boolean::new(scope, true);
    set_private(scope, el, PRIV_CE_UPGRADED, t.into());
    set_private(scope, el, PRIV_CE_DEF, def.into());

    // Fire initial `attributeChangedCallback` for any existing observed attributes.
    if get_private(scope, def, PRIV_DEF_ATTR_CHANGED).is_some_and(|v| v.is_function()) {
        let attrs = with_dom(scope, |dom| attrs_of(dom, node_id).to_vec()).unwrap_or_default();
        for attr in attrs {
            notify_attr_changed(scope, el, &attr.name, None, Some(&attr.value));
        }
    }

    // Fire `connectedCallback` if already connected to the active document.
    if with_dom(scope, |dom| is_in_active_document(dom, node_id)).unwrap_or(false) {
        call_lifecycle_fn(scope, el, def, PRIV_DEF_CONNECTED, &[]);
    }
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
        let Some(el) =
            WebIdlStore::new_instance(scope, InterfaceId::HtmlElement, DomNodeState { node_id })
        else {
            return;
        };
        if let Some(proto) = target_proto {
            let _ = el.set_prototype(scope, proto);
        }
        cache_wrapper(scope, node_id, el);
        let t = v8::Boolean::new(scope, true);
        set_private(scope, el, PRIV_CE_UPGRADED, t.into());
        set_private(scope, el, PRIV_CE_DEF, def.into());
        rv.set(el.into());
        return;
    }

    let Some(top) = stack.get_index(scope, stack_len - 1) else {
        return;
    };
    if top.is_false() {
        throw_dom_exception(
            scope,
            "Failed to construct 'HTMLElement': Already constructed.",
            "InvalidStateError",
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

/// Upgrade a single DOM element if its lowercase tag is defined in the current
/// realm's `window.customElements` registry.
pub fn upgrade_element(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) {
    if get_private(scope, el, PRIV_CE_UPGRADED).is_some_and(|v| v.is_true()) {
        return;
    }
    let Some(node_id) = try_node_id(scope, el.into()) else {
        return;
    };
    let Some(tag_lower) = with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(node_id))?
            .as_element()
            .map(|e| e.name.local.to_ascii_lowercase())
    })
    .flatten() else {
        return;
    };
    if !tag_lower.contains('-') {
        return;
    }
    let Some(reg) = get_or_create_window_registry(scope) else {
        return;
    };
    let Some(by_name) = get_map(scope, reg, PRIV_CER_BY_NAME) else {
        return;
    };
    let Some(key) = v8_str(scope, &tag_lower) else {
        return;
    };
    if let Some(def) = by_name
        .get(scope, key.into())
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        upgrade_element_with_def(scope, el, node_id, def);
    }
}

/// Fire `connectedCallback` on an upgraded custom element (upgrading first if
/// the element is a defined custom element not yet upgraded).
pub fn notify_connected(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) {
    if !get_private(scope, el, PRIV_CE_UPGRADED).is_some_and(|v| v.is_true()) {
        upgrade_element(scope, el);
        return;
    }
    if let Some(def) =
        get_private(scope, el, PRIV_CE_DEF).and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        call_lifecycle_fn(scope, el, def, PRIV_DEF_CONNECTED, &[]);
    }
}

/// Fire `disconnectedCallback` on an upgraded custom element.
pub fn notify_disconnected(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) {
    if !get_private(scope, el, PRIV_CE_UPGRADED).is_some_and(|v| v.is_true()) {
        return;
    }
    if let Some(def) =
        get_private(scope, el, PRIV_CE_DEF).and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        call_lifecycle_fn(scope, el, def, PRIV_DEF_DISCONNECTED, &[]);
    }
}

/// Tell the custom elements at and below `root` that `moveBefore()` moved them.
pub(crate) fn notify_moved(scope: &mut v8::PinScope, root: u32) {
    let elements = with_dom(scope, |dom| collect_custom_elements(dom, root));
    for id in elements.unwrap_or_default() {
        let Some(el) = wrap_node(scope, id) else {
            continue;
        };
        let def = get_private(scope, el, PRIV_CE_DEF)
            .and_then(|def| v8::Local::<v8::Object>::try_from(def).ok())
            .filter(|def| {
                get_private(scope, *def, PRIV_DEF_MOVED).is_some_and(|f| f.is_function())
            });
        match def {
            Some(def) => call_lifecycle_fn(scope, el, def, PRIV_DEF_MOVED, &[]),
            None => {
                notify_disconnected(scope, el);
                notify_connected(scope, el);
            }
        }
    }
}

/// Fire `attributeChangedCallback(name, oldVal, newVal)` on an upgraded custom
/// element when `name` is in its `observedAttributes`.
pub fn notify_attr_changed(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    name: &QualName,
    old_val: Option<&str>,
    new_val: Option<&str>,
) {
    if !get_private(scope, el, PRIV_CE_UPGRADED).is_some_and(|v| v.is_true()) {
        return;
    }
    let Some(def) =
        get_private(scope, el, PRIV_CE_DEF).and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    if !observed_includes(scope, def, &name.local) {
        return;
    }
    let args = [Some(&*name.local), old_val, new_val, name.ns.as_deref()].map(|text| {
        let text = text.and_then(|text| v8_str(scope, text));
        text.map_or_else(|| v8::null(scope).into(), v8::Local::<v8::Value>::from)
    });
    call_lifecycle_fn(scope, el, def, PRIV_DEF_ATTR_CHANGED, &args);
}

/// Upgrade the custom elements in the trees `roots` that the page defines.
pub(crate) fn upgrade_all(scope: &mut v8::PinScope, roots: &[u32]) {
    for &root in roots {
        let elements = with_dom(scope, |dom| collect_custom_elements(dom, root));
        for id in elements.unwrap_or_default() {
            if let Some(element) = wrap_node(scope, id) {
                upgrade_element(scope, element);
            }
        }
    }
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
                let name = &node.as_element()?.name;
                let is_wanted = name.is_html()
                    && name.local.contains('-')
                    && only_tag.is_none_or(|tag| name.local == tag);
                is_wanted.then(|| (node.id.to_raw(), name.local.to_string()))
            })
            .collect()
    })
    .unwrap_or_default();

    for (cid, tag) in candidates {
        let Some(key) = v8_str(scope, &tag) else {
            continue;
        };
        if let Some(def) = by_name
            .get(scope, key.into())
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            && let Some(el) = wrap_node(scope, cid)
        {
            upgrade_element_with_def(scope, el, cid, def);
        }
    }
}
