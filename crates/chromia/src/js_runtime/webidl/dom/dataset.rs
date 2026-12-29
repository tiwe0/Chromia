//! Native V8 implementation of WHATWG HTML §3.2.6 `DOMStringMap`
//! (`element.dataset`, `[Exposed=Window]`).
//!
//! Uses V8 158 `NamedPropertyHandlerConfiguration` (`ReturnValue<v8::Boolean>`
//! on setters/definers/deleters) backed live by `DomState` `data-*` attributes,
//! with exact WHATWG camelCase ↔ `data-kebab-case` conversion and `SyntaxError`
//! validation on `-[a-z]` keys.

use deno_core::v8;

use super::arena_ops::{get_attr, has_attr, list_attrs, with_dom};
use super::element_attrs::{remove_attribute_internal, set_attribute_internal};
use super::wrapper::try_node_id;
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_EL_DATASET: &str = "__bo_el_dataset__";
const PRIV_DS_OWNER: &str = "__bo_ds_owner__";

#[derive(Debug, Clone, Copy)]
struct DatasetState {
    node_id: u32,
}

fn ds_node_id(scope: &v8::PinScope, obj: v8::Local<v8::Object>) -> Option<u32> {
    WebIdlStore::with_state::<DatasetState, _>(scope, obj.into(), InterfaceId::DomStringMap, |s| {
        s.node_id
    })
}

fn ds_owner_el<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ds: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let v = get_private(scope, ds, PRIV_DS_OWNER)?;
    v8::Local::<v8::Object>::try_from(v).ok()
}

/// Convert a JS `dataset` property name to a `data-*` attribute name per
/// WHATWG HTML §3.2.6.6. Returns `Err(())` if `prop` contains `-[a-z]`.
fn prop_to_data_attr(prop: &str) -> Result<String, ()> {
    let bytes = prop.as_bytes();
    for i in 0..bytes.len().saturating_sub(1) {
        if bytes[i] == b'-' && bytes[i + 1].is_ascii_lowercase() {
            return Err(());
        }
    }
    let mut out = String::with_capacity(prop.len() + 8);
    out.push_str("data-");
    for ch in prop.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

/// Convert a `data-*` attribute name to its camelCase `dataset` property name
/// per WHATWG HTML §3.2.6.6. Returns `None` if not a valid `data-*` attribute.
fn data_attr_to_prop(attr_name: &str) -> Option<String> {
    let rest = attr_name.strip_prefix("data-")?;
    if rest.bytes().any(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let mut out = String::with_capacity(rest.len());
    let mut chars = rest.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '-' {
            if let Some(&next) = chars.peek() {
                if next.is_ascii_lowercase() {
                    let _ = chars.next();
                    out.push(next.to_ascii_uppercase());
                    continue;
                }
            }
        }
        out.push(ch);
    }
    Some(out)
}

/// Return (or lazily create and cache `[SameObject]` on `el`) the native
/// `DOMStringMap` backing `el.dataset` (used by `HTMLElement` & `SVGElement`).
pub(crate) fn get_or_create_dataset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_private(scope, el, PRIV_EL_DATASET) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let node_id = try_node_id(scope, el.into())?;
    let ds = WebIdlStore::new_instance(scope, InterfaceId::DomStringMap, DatasetState { node_id })?;
    set_private(scope, ds, PRIV_DS_OWNER, el.into());
    set_private(scope, el, PRIV_EL_DATASET, ds.into());
    Some(ds)
}

// ============================================================================
// DOMStringMap WebIDL callbacks & V8 158 interceptors
// ============================================================================

fn ds_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(
        scope,
        "Failed to construct 'DOMStringMap': Illegal constructor",
    );
}

fn ds_named_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let prop = prop_str.to_rust_string_lossy(scope);
    let Ok(attr_name) = prop_to_data_attr(&prop) else {
        return v8::Intercepted::kNo;
    };
    let Some(nid) = ds_node_id(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let val = with_dom(scope, |dom| get_attr(dom, nid, &attr_name)).flatten();
    if let Some(v) = val {
        if let Some(js) = v8_str(scope, &v) {
            rv.set(js.into());
        }
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn ds_named_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let prop = prop_str.to_rust_string_lossy(scope);
    let Ok(attr_name) = prop_to_data_attr(&prop) else {
        return v8::Intercepted::kNo;
    };
    let Some(nid) = ds_node_id(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let exists = with_dom(scope, |dom| has_attr(dom, nid, &attr_name)).unwrap_or(false);
    if exists {
        rv.set_int32(0); // PropertyAttribute::NONE (writable, enumerable, configurable)
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn ds_write_value(
    scope: &mut v8::PinScope,
    holder: v8::Local<v8::Object>,
    prop: &str,
    value: v8::Local<v8::Value>,
) -> bool {
    let Ok(attr_name) = prop_to_data_attr(prop) else {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to set the '{prop}' property on 'DOMStringMap': '{prop}' is not a valid property name."
            ),
            "SyntaxError",
        );
        return false;
    };
    let Some(val_str) = to_rust_string(scope, value) else {
        return false;
    };
    let (Some(nid), Some(el)) = (ds_node_id(scope, holder), ds_owner_el(scope, holder)) else {
        return false;
    };
    set_attribute_internal(scope, el, nid, &attr_name, val_str);
    true
}

fn ds_named_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    value: v8::Local<'s, v8::Value>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let prop = prop_str.to_rust_string_lossy(scope);
    let ok = ds_write_value(scope, args.holder(), &prop, value);
    rv.set_bool(ok);
    v8::Intercepted::kYes
}

fn ds_named_definer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    desc: &v8::PropertyDescriptor,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    if !desc.has_value() {
        return v8::Intercepted::kNo;
    }
    let prop = prop_str.to_rust_string_lossy(scope);
    let ok = ds_write_value(scope, args.holder(), &prop, desc.value());
    rv.set_bool(ok);
    v8::Intercepted::kYes
}

fn ds_named_deleter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let prop = prop_str.to_rust_string_lossy(scope);
    let Ok(attr_name) = prop_to_data_attr(&prop) else {
        return v8::Intercepted::kNo;
    };
    let holder = args.holder();
    let (Some(nid), Some(el)) = (ds_node_id(scope, holder), ds_owner_el(scope, holder)) else {
        return v8::Intercepted::kNo;
    };
    if remove_attribute_internal(scope, el, nid, &attr_name).is_some() {
        rv.set_bool(true);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn ds_named_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let keys: Vec<String> = ds_node_id(scope, args.holder())
        .and_then(|nid| {
            with_dom(scope, |dom| {
                list_attrs(dom, nid)
                    .into_iter()
                    .filter_map(|(n, ns, _)| {
                        if ns.is_some() {
                            None
                        } else {
                            data_attr_to_prop(&n)
                        }
                    })
                    .collect()
            })
        })
        .unwrap_or_default();
    let arr = v8::Array::new(scope, keys.len() as i32);
    for (i, k) in keys.iter().enumerate() {
        if let Some(s) = v8_str(scope, k) {
            arr.set_index(scope, i as u32, s.into());
        }
    }
    rv.set(arr);
}

/// Install `DOMStringMap` into the current Window context.
pub(super) fn install_dataset(scope: &mut v8::PinScope) {
    let named_cfg = v8::NamedPropertyHandlerConfiguration::new()
        .getter(ds_named_getter)
        .query(ds_named_query)
        .setter(ds_named_setter)
        .definer(ds_named_definer)
        .deleter(ds_named_deleter)
        .enumerator(ds_named_enumerator)
        .flags(
            v8::PropertyHandlerFlags::NON_MASKING
                | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
        );

    InterfaceBuilder::new(scope, InterfaceId::DomStringMap, ds_ctor, 0)
        .named_property_handler(named_cfg)
        .finish();
}
