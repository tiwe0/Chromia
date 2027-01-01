//! Native V8 WHATWG HTML §4.13 `CustomElementRegistry` (`348`) and
//! `window.customElements` singleton.
//!
//! **GC Safety Invariant**: Stores ZERO `v8::Global` handles for custom element
//! constructors, prototypes, elements, or pending promises. Every registry map
//! (`byName`, `byCtor`, `pending`) and every per-definition construction stack
//! lives in `v8::Private` slots on V8 objects so V8's GC collects cycles cleanly
//! across navigations, warm reuse, scoped registries, and child iframe realms.

pub(crate) mod lifecycle;
pub(crate) mod reactions;

pub(crate) use lifecycle::construct_html_element;

use super::tag_dispatch::is_potential_custom_element_name;
use super::wrapper::try_node_id;
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, get_prop, set_private, throw_dom_exception, throw_type_error,
    to_rust_string, try_get_opt_string, try_get_prop, v8_str,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

pub(super) const PRIV_WIN_CUSTOM_ELEMENTS: &str = "__bo_win_custom_elements__";
pub(super) const PRIV_CER_BY_NAME: &str = "__bo_cer_by_name__";
pub(super) const PRIV_CER_BY_CTOR: &str = "__bo_cer_by_ctor__";
pub(super) const PRIV_CER_PENDING: &str = "__bo_cer_pending__";
pub(super) const PRIV_CER_IS_GLOBAL: &str = "__bo_cer_is_global__";

pub(super) const PRIV_DEF_NAME: &str = "__bo_ce_def_name__";
pub(super) const PRIV_DEF_CTOR: &str = "__bo_ce_def_ctor__";
pub(super) const PRIV_DEF_PROTO: &str = "__bo_ce_def_proto__";
pub(super) const PRIV_DEF_CONNECTED: &str = "__bo_ce_def_connected__";
pub(super) const PRIV_DEF_MOVED: &str = "__bo_ce_def_moved__";
pub(super) const PRIV_DEF_DISCONNECTED: &str = "__bo_ce_def_disconnected__";
pub(super) const PRIV_DEF_ADOPTED: &str = "__bo_ce_def_adopted__";
pub(super) const PRIV_DEF_ATTR_CHANGED: &str = "__bo_ce_def_attr_changed__";
pub(super) const PRIV_DEF_OBSERVED: &str = "__bo_ce_def_observed__";
pub(super) const PRIV_DEF_STACK: &str = "__bo_ce_def_stack__";

pub(super) const PRIV_CE_UPGRADED: &str = "__bo_ce_upgraded__";
pub(super) const PRIV_CE_DEF: &str = "__bo_ce_def__";
const PRIV_PEND_PROMISE: &str = "__bo_ce_pend_promise__";
const PRIV_PEND_RESOLVE: &str = "__bo_ce_pend_resolve__";

/// Unit slab marker for `CustomElementRegistry` brand checks.
struct CustomElementRegistryMarker;

/// Isolate-cached `FunctionTemplate` for the `window.customElements` getter
/// (zero per-child-realm template leaks).
struct CustomElementsGetterTemplate(v8::Global<v8::FunctionTemplate>);

fn init_registry_slots(scope: &mut v8::PinScope, reg: v8::Local<v8::Object>, is_global: bool) {
    let by_name = v8::Map::new(scope);
    let by_ctor = v8::Map::new(scope);
    let pending = v8::Map::new(scope);
    set_private(scope, reg, PRIV_CER_BY_NAME, by_name.into());
    set_private(scope, reg, PRIV_CER_BY_CTOR, by_ctor.into());
    set_private(scope, reg, PRIV_CER_PENDING, pending.into());
    let flag = v8::Boolean::new(scope, is_global);
    set_private(scope, reg, PRIV_CER_IS_GLOBAL, flag.into());
}

pub(super) fn get_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reg: v8::Local<v8::Object>,
    key: &str,
) -> Option<v8::Local<'s, v8::Map>> {
    let val = get_private(scope, reg, key)?;
    v8::Local::<v8::Map>::try_from(val).ok()
}

pub(super) fn get_or_create_window_registry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_CUSTOM_ELEMENTS)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let reg = WebIdlStore::new_instance(
        scope,
        InterfaceId::CustomElementRegistry,
        CustomElementRegistryMarker,
    )?;
    init_registry_slots(scope, reg, true);
    set_private(scope, global, PRIV_WIN_CUSTOM_ELEMENTS, reg.into());
    Some(reg)
}

fn cer_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'CustomElementRegistry': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    if let Some(reg) = WebIdlStore::new_instance(
        scope,
        InterfaceId::CustomElementRegistry,
        CustomElementRegistryMarker,
    ) {
        init_registry_slots(scope, reg, false);
        rv.set(reg.into());
    }
}

fn win_get_custom_elements<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(reg) = get_or_create_window_registry(scope) {
        rv.set(reg.into());
    }
}

fn make_resolvable_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(v8::Local<'s, v8::Promise>, v8::Local<'s, v8::Function>)> {
    let global = scope.get_current_context().global(scope);
    let promise_ctor = get_prop(scope, global, "Promise")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let holder = v8::Object::new(scope);
    let capture_cb =
        |s: &mut v8::PinScope, a: v8::FunctionCallbackArguments, _rv: v8::ReturnValue| {
            if let Ok(h) = v8::Local::<v8::Object>::try_from(a.data())
                && a.length() >= 1
            {
                set_private(s, h, PRIV_PEND_RESOLVE, a.get(0));
            }
        };
    let executor = v8::Function::builder(capture_cb)
        .data(holder.into())
        .length(2)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    let p_obj = promise_ctor.new_instance(scope, &[executor.into()])?;
    let promise = v8::Local::<v8::Promise>::try_from(v8::Local::<v8::Value>::from(p_obj)).ok()?;
    let resolve_val = get_private(scope, holder, PRIV_PEND_RESOLVE)?;
    let resolve_fn = v8::Local::<v8::Function>::try_from(resolve_val).ok()?;
    Some((promise, resolve_fn))
}

fn reject_with_exception<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    err: v8::Local<'s, v8::Value>,
    mut rv: v8::ReturnValue,
) {
    if let Some(resolver) = v8::PromiseResolver::new(scope) {
        resolver.reject(scope, err);
        rv.set(resolver.get_promise(scope).into());
    }
}

fn reject_type_error<'s>(scope: &mut v8::PinScope<'s, '_>, msg: &str, rv: v8::ReturnValue) {
    if let Some(s) = v8_str(scope, msg) {
        let err = v8::Exception::type_error(scope, s);
        reject_with_exception(scope, err, rv);
    }
}

fn read_opt_lifecycle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    proto: v8::Local<v8::Object>,
    name: &str,
) -> Option<Option<v8::Local<'s, v8::Function>>> {
    let val = try_get_prop(scope, proto, name).ok()?;
    if val.is_undefined() {
        return Some(None);
    }
    match v8::Local::<v8::Function>::try_from(val) {
        Ok(f) => Some(Some(f)),
        Err(_) => {
            throw_type_error(
                scope,
                &format!(
                    "Failed to execute 'define' on 'CustomElementRegistry': '{name}' is not a function."
                ),
            );
            None
        }
    }
}

fn read_observed_attributes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctor: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    let obs_val = try_get_prop(scope, ctor, "observedAttributes").ok()?;
    let out = v8::Array::new(scope, 0);
    if obs_val.is_undefined() {
        return Some(out);
    }
    let Ok(obs_obj) = v8::Local::<v8::Object>::try_from(obs_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'define' on 'CustomElementRegistry': observedAttributes is not iterable.",
        );
        return None;
    };
    // WebIDL sequence<DOMString> conversion via `[Symbol.iterator]`.
    let sym_iter = v8::Symbol::get_iterator(scope);
    let iter_prop = obs_obj.get(scope, sym_iter.into())?;
    let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_prop) else {
        throw_type_error(
            scope,
            "Failed to execute 'define' on 'CustomElementRegistry': observedAttributes is not iterable.",
        );
        return None;
    };
    let iter_val = iter_fn.call(scope, obs_obj.into(), &[])?;
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'define' on 'CustomElementRegistry': iterator result is not an object.",
        );
        return None;
    };
    let next_prop = try_get_prop(scope, iter_obj, "next").ok()?;
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_prop) else {
        throw_type_error(
            scope,
            "Failed to execute 'define' on 'CustomElementRegistry': iterator 'next' is not callable.",
        );
        return None;
    };

    let mut idx = 0u32;
    for _ in 0..10_000 {
        let step_val = next_fn.call(scope, iter_obj.into(), &[])?;
        let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step_val) else {
            throw_type_error(
                scope,
                "Failed to execute 'define' on 'CustomElementRegistry': iterator result is not an object.",
            );
            return None;
        };
        let done_val = try_get_prop(scope, step_obj, "done").ok()?;
        if done_val.boolean_value(scope) {
            break;
        }
        let item_val = try_get_prop(scope, step_obj, "value").ok()?;
        let s = to_rust_string(scope, item_val)?;
        if let Some(vs) = v8_str(scope, &s) {
            out.set_index(scope, idx, vs.into());
            idx += 1;
        }
    }
    Some(out)
}

fn cer_define<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'define' on 'CustomElementRegistry': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let reg = args.this();
    let Some(by_name) = get_map(scope, reg, PRIV_CER_BY_NAME) else {
        return;
    };
    let Some(by_ctor) = get_map(scope, reg, PRIV_CER_BY_CTOR) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Ok(ctor) = v8::Local::<v8::Function>::try_from(args.get(1)) else {
        throw_type_error(
            scope,
            "Failed to execute 'define' on 'CustomElementRegistry': parameter 2 is not of type 'Function'.",
        );
        return;
    };
    if !is_potential_custom_element_name(&name) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'define' on 'CustomElementRegistry': \"{name}\" is not a valid custom element name"
            ),
            "SyntaxError",
        );
        return;
    }
    let Some(name_v) = v8_str(scope, &name) else {
        return;
    };
    if by_name.has(scope, name_v.into()).unwrap_or(false) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'define' on 'CustomElementRegistry': the name \"{name}\" has already been used with this registry"
            ),
            "NotSupportedError",
        );
        return;
    }
    if by_ctor.has(scope, ctor.into()).unwrap_or(false) {
        throw_dom_exception(
            scope,
            "Failed to execute 'define' on 'CustomElementRegistry': this constructor has already been used with this registry",
            "NotSupportedError",
        );
        return;
    }
    if args.length() >= 3 && !args.get(2).is_null_or_undefined() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(2)) else {
            throw_type_error(
                scope,
                "Failed to execute 'define' on 'CustomElementRegistry': parameter 3 is not an object.",
            );
            return;
        };
        if try_get_opt_string(scope, opts, "extends").is_err() {
            return;
        }
    }

    let ctor_obj: v8::Local<v8::Object> = ctor.into();
    let Ok(proto_val) = try_get_prop(scope, ctor_obj, "prototype") else {
        return;
    };
    let Ok(proto) = v8::Local::<v8::Object>::try_from(proto_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'define' on 'CustomElementRegistry': constructor prototype is not an object.",
        );
        return;
    };

    let Some(cb_conn) = read_opt_lifecycle(scope, proto, "connectedCallback") else {
        return;
    };
    let Some(cb_disc) = read_opt_lifecycle(scope, proto, "disconnectedCallback") else {
        return;
    };
    let Some(cb_move) = read_opt_lifecycle(scope, proto, "connectedMoveCallback") else {
        return;
    };
    let Some(cb_adop) = read_opt_lifecycle(scope, proto, "adoptedCallback") else {
        return;
    };
    let Some(cb_attr) = read_opt_lifecycle(scope, proto, "attributeChangedCallback") else {
        return;
    };
    let observed = if cb_attr.is_some() {
        let Some(arr) = read_observed_attributes(scope, ctor_obj) else {
            return;
        };
        arr
    } else {
        v8::Array::new(scope, 0)
    };

    let def = v8::Object::new(scope);
    set_private(scope, def, PRIV_DEF_NAME, name_v.into());
    set_private(scope, def, PRIV_DEF_CTOR, ctor.into());
    set_private(scope, def, PRIV_DEF_PROTO, proto.into());
    if let Some(f) = cb_conn {
        set_private(scope, def, PRIV_DEF_CONNECTED, f.into());
    }
    if let Some(f) = cb_disc {
        set_private(scope, def, PRIV_DEF_DISCONNECTED, f.into());
    }
    if let Some(f) = cb_move {
        set_private(scope, def, PRIV_DEF_MOVED, f.into());
    }
    if let Some(f) = cb_adop {
        set_private(scope, def, PRIV_DEF_ADOPTED, f.into());
    }
    if let Some(f) = cb_attr {
        set_private(scope, def, PRIV_DEF_ATTR_CHANGED, f.into());
    }
    set_private(scope, def, PRIV_DEF_OBSERVED, observed.into());
    let stack = v8::Array::new(scope, 0);
    set_private(scope, def, PRIV_DEF_STACK, stack.into());

    let _ = by_name.set(scope, name_v.into(), def.into());
    let _ = by_ctor.set(scope, ctor.into(), def.into());
    reactions::prepare(scope);

    if get_private(scope, reg, PRIV_CER_IS_GLOBAL).is_some_and(|v| v.is_true()) {
        lifecycle::upgrade_subtree(scope, reg, NodeId::DOCUMENT.to_raw(), Some(&name));
    }

    if let Some(pending) = get_map(scope, reg, PRIV_CER_PENDING)
        && let Some(entry_val) = pending.get(scope, name_v.into())
    {
        let _ = pending.delete(scope, name_v.into());
        if let Ok(entry) = v8::Local::<v8::Object>::try_from(entry_val)
            && let Some(res_fn) = get_private(scope, entry, PRIV_PEND_RESOLVE)
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            let undef = v8::undefined(scope);
            let _ = res_fn.call(scope, undef.into(), &[ctor.into()]);
        }
    }
}

fn cer_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'get' on 'CustomElementRegistry': 1 argument required.",
        );
        return;
    }
    let Some(by_name) = get_map(scope, args.this(), PRIV_CER_BY_NAME) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(key) = v8_str(scope, &name) else {
        return;
    };
    if let Some(ctor) = by_name
        .get(scope, key.into())
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|def| get_private(scope, def, PRIV_DEF_CTOR))
    {
        rv.set(ctor);
        return;
    }
    rv.set_undefined();
}

fn cer_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getName' on 'CustomElementRegistry': 1 argument required.",
        );
        return;
    }
    let Ok(ctor) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'getName' on 'CustomElementRegistry': parameter 1 is not a Function.",
        );
        return;
    };
    if let Some(name) = get_map(scope, args.this(), PRIV_CER_BY_CTOR)
        .and_then(|m| m.get(scope, ctor.into()))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|def| get_private(scope, def, PRIV_DEF_NAME))
    {
        rv.set(name);
        return;
    }
    rv.set_null();
}

fn cer_when_defined<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::CustomElementRegistry) {
        reject_type_error(scope, "Illegal invocation", rv);
        return;
    }
    if args.length() < 1 {
        reject_type_error(
            scope,
            "Failed to execute 'whenDefined' on 'CustomElementRegistry': 1 argument required.",
            rv,
        );
        return;
    }
    let name = {
        v8::tc_scope!(let tc, scope);
        match to_rust_string(tc, args.get(0)) {
            Some(s) => s,
            None => {
                if let Some(exc) = tc.exception() {
                    reject_with_exception(tc, exc, rv);
                }
                return;
            }
        }
    };
    if !is_potential_custom_element_name(&name) {
        if let Some(dom_exc) = new_dom_exception(
            scope,
            &format!(
                "Failed to execute 'whenDefined' on 'CustomElementRegistry': \"{name}\" is not a valid custom element name"
            ),
            "SyntaxError",
        ) {
            reject_with_exception(scope, dom_exc.into(), rv);
        }
        return;
    }
    let Some(key) = v8_str(scope, &name) else {
        return;
    };
    if let Some(ctor) = get_map(scope, this, PRIV_CER_BY_NAME)
        .and_then(|m| m.get(scope, key.into()))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|def| get_private(scope, def, PRIV_DEF_CTOR))
        && let Some(resolver) = v8::PromiseResolver::new(scope)
    {
        resolver.resolve(scope, ctor);
        rv.set(resolver.get_promise(scope).into());
        return;
    }
    let Some(pending) = get_map(scope, this, PRIV_CER_PENDING) else {
        return;
    };
    if let Some(p) = pending
        .get(scope, key.into())
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|entry| get_private(scope, entry, PRIV_PEND_PROMISE))
    {
        rv.set(p);
        return;
    }
    let Some((promise, resolve_fn)) = make_resolvable_promise(scope) else {
        return;
    };
    let entry = v8::Object::new(scope);
    set_private(scope, entry, PRIV_PEND_PROMISE, promise.into());
    set_private(scope, entry, PRIV_PEND_RESOLVE, resolve_fn.into());
    let _ = pending.set(scope, key.into(), entry.into());
    rv.set(promise.into());
}

fn cer_upgrade_or_init<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    method: &str,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method}' on 'CustomElementRegistry': 1 argument required."
            ),
        );
        return;
    }
    let Some(root_id) = try_node_id(scope, args.get(0)) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method}' on 'CustomElementRegistry': parameter 1 is not a Node."
            ),
        );
        return;
    };
    lifecycle::upgrade_subtree(scope, args.this(), root_id, None);
}

fn cer_upgrade<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    cer_upgrade_or_init(s, a, "upgrade");
}
fn cer_initialize<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    cer_upgrade_or_init(s, a, "initialize");
}

fn get_or_create_ce_getter_tmpl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::FunctionTemplate> {
    if let Some(existing) = scope
        .get_slot::<CustomElementsGetterTemplate>()
        .map(|t| t.0.clone())
    {
        return v8::Local::new(scope, &existing);
    }
    let tmpl = v8::FunctionTemplate::builder(win_get_custom_elements)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(name) = v8::String::new(scope, "get customElements") {
        tmpl.set_class_name(name);
    }
    scope.set_slot(CustomElementsGetterTemplate(v8::Global::new(scope, tmpl)));
    tmpl
}

fn install_window_custom_elements(scope: &mut v8::PinScope) {
    let tmpl = get_or_create_ce_getter_tmpl(scope);
    let Some(getter_fn) = tmpl.get_function(scope) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    if let Some(key) = v8_str(scope, "customElements") {
        let mut desc =
            v8::PropertyDescriptor::new_from_get_set(getter_fn.into(), v8::undefined(scope).into());
        desc.set_enumerable(true);
        desc.set_configurable(true);
        let _ = global.define_property(scope, key.into(), &desc);
    }
}

/// Install `CustomElementRegistry` (`348`) and `window.customElements` getter.
pub(crate) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::CustomElementRegistry, cer_ctor, 0)
        .method("define", cer_define, 2)
        .method("get", cer_get, 1)
        .method("getName", cer_get_name, 1)
        .method("upgrade", cer_upgrade, 1)
        .method_unchecked("whenDefined", cer_when_defined, 1)
        .method("initialize", cer_initialize, 1)
        .finish();

    install_window_custom_elements(scope);
    WebIdlStore::register_context_hook(scope, install_window_custom_elements);
}

/// Clear all custom element definitions and pending promises on warm reuse.
pub(crate) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(reg) = get_private(scope, global, PRIV_WIN_CUSTOM_ELEMENTS)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    if let Some(m) = get_map(scope, reg, PRIV_CER_BY_NAME) {
        m.clear();
    }
    if let Some(m) = get_map(scope, reg, PRIV_CER_BY_CTOR) {
        m.clear();
    }
    if let Some(m) = get_map(scope, reg, PRIV_CER_PENDING) {
        m.clear();
    }
}
