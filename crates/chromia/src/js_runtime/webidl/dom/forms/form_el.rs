//! Native V8 `HTMLFormElement` (`323`, inherits `HTMLElement`).
//!
//! Provides live `elements` (`HTMLFormControlsCollection`), `length`,
//! indexed/named element lookup, `submit()` / `requestSubmit()` (wired to
//! `_chromia.__pendingNavigation` + `NavSignal`), `reset()`, and validation.

use super::state::{
    collect_form_listed_ids, collect_select_option_ids, find_form_owner_in_dom, get_input_value,
    get_textarea_value, input_type_of, is_input_checked, is_option_selected, option_value_in_dom,
    select_selected_index, tag_lower_of,
};
use super::validity::{
    check_validity_common, is_disabled_or_in_disabled_fieldset, reset_descendant_controls,
};
use crate::js_runtime::extensions::nav_ext::NavSignal;
use crate::js_runtime::webidl::builder::reflect::resolve_reflected_url;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, throw_dom_exception, throw_type_error, to_rust_string,
    v8_str, InterfaceBuilder, ReflectAttr,
};
use crate::js_runtime::webidl::collections::{new_form_controls_collection, new_radio_node_list};
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, has_attr, with_dom, with_dom_state};
use crate::js_runtime::webidl::dom::element_attrs::set_attribute_internal;
use crate::js_runtime::webidl::dom::wrapper::{try_node_id, wrap_node};
use crate::js_runtime::webidl::events::{dispatch_event_on, new_event};
use crate::js_runtime::webidl::store::InterfaceId;
use deno_core::{v8, JsRuntime};

const PRIV_FORM_ELEMENTS: &str = "__bo_form_elements__";

fn current_doc_href(scope: &mut v8::PinScope) -> String {
    let global = scope.get_current_context().global(scope);
    let from_loc = {
        v8::tc_scope!(let tc, scope);
        get_prop(tc, global, "location")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .and_then(|loc| get_prop(tc, loc, "href"))
            .and_then(|v| v.to_string(tc))
            .map(|s| s.to_rust_string_lossy(tc))
            .filter(|s| !s.is_empty())
    };
    from_loc
        .or_else(|| {
            with_dom_state(scope, |ds| ds.base_url.as_ref().map(|u| u.to_string())).flatten()
        })
        .unwrap_or_default()
}

fn form_get_action<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let raw = with_dom(scope, |dom| get_attr(dom, id, "action"))
        .flatten()
        .unwrap_or_default();
    let resolved = if raw.trim().is_empty() {
        current_doc_href(scope)
    } else {
        resolve_reflected_url(scope, &raw)
    };
    if let Some(s) = v8_str(scope, &resolved) {
        rv.set(s.into());
    }
}

fn form_set_action<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_attribute_internal(scope, this, id, "action", val);
}

fn normalize_form_method(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "post" => "post",
        "dialog" => "dialog",
        _ => "get",
    }
}

fn normalize_form_enctype(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "multipart/form-data" => "multipart/form-data",
        "text/plain" => "text/plain",
        _ => "application/x-www-form-urlencoded",
    }
}

fn form_get_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let m = with_dom(scope, |dom| get_attr(dom, id, "method"))
        .flatten()
        .as_deref()
        .map(normalize_form_method)
        .unwrap_or("get");
    if let Some(s) = v8_str(scope, m) {
        rv.set(s.into());
    }
}

fn form_set_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_attribute_internal(scope, this, id, "method", val);
}

fn form_get_enctype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let enc = with_dom(scope, |dom| get_attr(dom, id, "enctype"))
        .flatten()
        .as_deref()
        .map(normalize_form_enctype)
        .unwrap_or("application/x-www-form-urlencoded");
    if let Some(s) = v8_str(scope, enc) {
        rv.set(s.into());
    }
}

fn form_set_enctype<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_attribute_internal(scope, this, id, "enctype", val);
}

fn form_get_elements<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    if let Some(existing) = get_private(scope, this, PRIV_FORM_ELEMENTS) {
        if existing.is_object() {
            rv.set(existing);
            return;
        }
    }
    if let Some(col) = new_form_controls_collection(scope, id) {
        set_private(scope, this, PRIV_FORM_ELEMENTS, col.into());
        rv.set(col.into());
    }
}

fn form_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    rv.set_uint32(collect_form_listed_ids(scope, id).len() as u32);
}

fn submit_form_impl(scope: &mut v8::PinScope, form_id: u32) {
    let base = current_doc_href(scope);
    let raw_action = with_dom(scope, |dom| get_attr(dom, form_id, "action"))
        .flatten()
        .unwrap_or_default();
    let action = if raw_action.trim().is_empty() {
        base.clone()
    } else {
        resolve_reflected_url(scope, &raw_action)
    };
    let method = with_dom(scope, |dom| get_attr(dom, form_id, "method"))
        .flatten()
        .as_deref()
        .map(normalize_form_method)
        .unwrap_or("get")
        .to_ascii_uppercase();

    let listed = collect_form_listed_ids(scope, form_id);
    let mut pairs: Vec<(String, String)> = Vec::new();
    for cid in listed {
        let meta = with_dom(scope, |dom| {
            let tag = tag_lower_of(dom, cid)?;
            let name = get_attr(dom, cid, "name").filter(|s| !s.is_empty())?;
            if is_disabled_or_in_disabled_fieldset(dom, cid) {
                return None;
            }
            Some((tag, name))
        })
        .flatten();
        let Some((tag, name)) = meta else { continue };
        match tag.as_str() {
            "input" => {
                let ty = input_type_of(scope, cid);
                if matches!(ty, "submit" | "button" | "image" | "reset") {
                    continue;
                }
                if (ty == "checkbox" || ty == "radio") && !is_input_checked(scope, cid) {
                    continue;
                }
                pairs.push((name, get_input_value(scope, cid)));
            }
            "textarea" => pairs.push((name, get_textarea_value(scope, cid))),
            "select" => {
                let opts = collect_select_option_ids(scope, cid);
                let is_mult =
                    with_dom(scope, |dom| has_attr(dom, cid, "multiple")).unwrap_or(false);
                if is_mult {
                    for oid in opts {
                        let disabled =
                            with_dom(scope, |dom| has_attr(dom, oid, "disabled")).unwrap_or(false);
                        if !disabled && is_option_selected(scope, oid) {
                            let v = with_dom(scope, |dom| option_value_in_dom(dom, oid))
                                .unwrap_or_default();
                            pairs.push((name.clone(), v));
                        }
                    }
                } else {
                    let idx = select_selected_index(scope, cid);
                    if let Some(&oid) = opts.get(idx as usize) {
                        let v = with_dom(scope, |dom| option_value_in_dom(dom, oid))
                            .unwrap_or_default();
                        pairs.push((name, v));
                    }
                }
            }
            _ => {}
        }
    }

    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in &pairs {
        serializer.append_pair(k, v);
    }
    let encoded = serializer.finish();

    let (final_url, final_body) = if method == "GET" {
        let base_parsed = url::Url::parse(&base).ok();
        let target_url = if let Some(bu) = base_parsed {
            bu.join(&action).or_else(|_| url::Url::parse(&action))
        } else {
            url::Url::parse(&action)
        };
        let url_str = match target_url {
            Ok(mut u) => {
                if !encoded.is_empty() {
                    let mut q = u.query_pairs_mut();
                    for (k, v) in &pairs {
                        q.append_pair(k, v);
                    }
                }
                u.into()
            }
            Err(_) => action,
        };
        (url_str, None)
    } else {
        (action, Some(encoded))
    };

    let nav = v8::Object::new(scope);
    if let (Some(uk), Some(uv), Some(mk), Some(mv), Some(bk), Some(kk), Some(kv)) = (
        v8_str(scope, "url"),
        v8_str(scope, &final_url),
        v8_str(scope, "method"),
        v8_str(scope, &method),
        v8_str(scope, "body"),
        v8_str(scope, "kind"),
        v8_str(scope, "assign"),
    ) {
        nav.set(scope, uk.into(), uv.into());
        nav.set(scope, mk.into(), mv.into());
        let bv: v8::Local<v8::Value> = match final_body.as_deref().and_then(|s| v8_str(scope, s)) {
            Some(s) => s.into(),
            None => v8::null(scope).into(),
        };
        nav.set(scope, bk.into(), bv);
        nav.set(scope, kk.into(), kv.into());
    }

    let global = scope.get_current_context().global(scope);
    if let Some(pk) = v8_str(scope, "__pendingNavigation") {
        if let Some(ch) = get_prop(scope, global, "_chromia")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        {
            ch.set(scope, pk.into(), nav.into());
        } else {
            global.set(scope, pk.into(), nav.into());
        }
    }

    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    if let Some(sig) = borrowed.try_borrow::<NavSignal>() {
        sig.raise();
    }
}

fn form_submit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    submit_form_impl(scope, id);
}

fn check_form_controls_validity(scope: &mut v8::PinScope, form_id: u32) -> bool {
    let ids = collect_form_listed_ids(scope, form_id);
    let mut all_valid = true;
    for cid in ids {
        if let Some(el) = wrap_node(scope, cid) {
            if !check_validity_common(scope, el, cid) {
                all_valid = false;
            }
        }
    }
    all_valid
}

fn form_request_submit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(form_id) = try_node_id(scope, this.into()) else {
        return;
    };
    let mut skip_validate =
        with_dom(scope, |dom| has_attr(dom, form_id, "novalidate")).unwrap_or(false);
    if args.length() >= 1 && !args.get(0).is_null_or_undefined() {
        let Some(sub_id) = try_node_id(scope, args.get(0)) else {
            throw_type_error(
                scope,
                "Failed to execute 'requestSubmit' on 'HTMLFormElement': parameter 1 is not of type 'HTMLElement'.",
            );
            return;
        };
        let valid_submitter = with_dom(scope, |dom| {
            let tag = tag_lower_of(dom, sub_id)?;
            let is_sub = match tag.as_str() {
                "button" => {
                    let t = get_attr(dom, sub_id, "type").unwrap_or_default();
                    t.is_empty() || t.eq_ignore_ascii_case("submit")
                }
                "input" => {
                    let t = get_attr(dom, sub_id, "type").unwrap_or_default();
                    t.eq_ignore_ascii_case("submit") || t.eq_ignore_ascii_case("image")
                }
                _ => false,
            };
            Some((is_sub, find_form_owner_in_dom(dom, sub_id) == Some(form_id)))
        })
        .flatten();
        match valid_submitter {
            Some((false, _)) | None => {
                throw_type_error(
                    scope,
                    "Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not a submit button.",
                );
                return;
            }
            Some((true, false)) => {
                throw_dom_exception(
                    scope,
                    "Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not owned by this form element.",
                    "NotFoundError",
                );
                return;
            }
            Some((true, true)) => {
                if with_dom(scope, |dom| has_attr(dom, sub_id, "formnovalidate")).unwrap_or(false) {
                    skip_validate = true;
                }
            }
        }
    }
    if !skip_validate && !check_form_controls_validity(scope, form_id) {
        return;
    }
    if let Some(ev) = new_event(scope, "submit", true, true) {
        if !dispatch_event_on(scope, this, ev).unwrap_or(true) {
            return;
        }
    }
    submit_form_impl(scope, form_id);
}

fn form_reset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(form_id) = try_node_id(scope, this.into()) else {
        return;
    };
    if let Some(ev) = new_event(scope, "reset", true, true) {
        if !dispatch_event_on(scope, this, ev).unwrap_or(true) {
            return;
        }
    }
    reset_descendant_controls(scope, form_id);
}

fn form_check_validity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(form_id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    rv.set_bool(check_form_controls_validity(scope, form_id));
}

fn form_idx_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Some(id) = try_node_id(scope, args.holder().into()) else {
        return v8::Intercepted::kNo;
    };
    if let Some(&cid) = collect_form_listed_ids(scope, id).get(index as usize) {
        if let Some(el) = wrap_node(scope, cid) {
            rv.set(el.into());
        }
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn form_idx_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Some(id) = try_node_id(scope, args.holder().into()) else {
        return v8::Intercepted::kNo;
    };
    if (index as usize) < collect_form_listed_ids(scope, id).len() {
        rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn form_idx_enum<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let Some(id) = try_node_id(scope, args.holder().into()) else {
        return;
    };
    let len = collect_form_listed_ids(scope, id).len();
    let arr = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let idx = v8::Integer::new_from_unsigned(scope, i as u32);
        arr.set_index(scope, i as u32, idx.into());
    }
    rv.set(arr);
}

fn form_named_matches(scope: &v8::PinScope, form_id: u32, key: &str) -> Vec<u32> {
    if key.is_empty() {
        return Vec::new();
    }
    let ids = collect_form_listed_ids(scope, form_id);
    with_dom(scope, |dom| {
        ids.into_iter()
            .filter(|&cid| {
                get_attr(dom, cid, "id").as_deref() == Some(key)
                    || get_attr(dom, cid, "name").as_deref() == Some(key)
            })
            .collect()
    })
    .unwrap_or_default()
}

fn form_named_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let Some(form_id) = try_node_id(scope, args.holder().into()) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    let matches = form_named_matches(scope, form_id, &key);
    match matches.as_slice() {
        [] => v8::Intercepted::kNo,
        [single] => {
            if let Some(el) = wrap_node(scope, *single) {
                rv.set(el.into());
            }
            v8::Intercepted::kYes
        }
        many => {
            let items: Vec<v8::Local<v8::Value>> = many
                .iter()
                .filter_map(|&cid| wrap_node(scope, cid).map(Into::into))
                .collect();
            if let Some(rnl) = new_radio_node_list(scope, &items) {
                rv.set(rnl.into());
            }
            v8::Intercepted::kYes
        }
    }
}

fn form_named_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let Some(form_id) = try_node_id(scope, args.holder().into()) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    if !form_named_matches(scope, form_id, &key).is_empty() {
        let attrs = v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM;
        rv.set_int32(attrs.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

pub(super) fn install_form(scope: &mut v8::PinScope) {
    let form_idx = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(form_idx_get)
        .query(form_idx_query)
        .enumerator(form_idx_enum);
    let form_named = v8::NamedPropertyHandlerConfiguration::new()
        .getter(form_named_get)
        .query(form_named_query)
        .flags(
            v8::PropertyHandlerFlags::NON_MASKING
                | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
        );

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlFormElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::str_attr("acceptCharset", "accept-charset"),
            ReflectAttr::str("autocomplete"),
            ReflectAttr::str("name"),
            ReflectAttr::bool_attr("noValidate", "novalidate"),
            ReflectAttr::str("target"),
            ReflectAttr::str("rel"),
            ReflectAttr::token_list("relList", "rel"),
        ])
        .getter_setter("action", form_get_action, form_set_action)
        .getter_setter("enctype", form_get_enctype, form_set_enctype)
        .getter_setter("encoding", form_get_enctype, form_set_enctype)
        .getter_setter("method", form_get_method, form_set_method)
        .getter("elements", form_get_elements)
        .getter("length", form_get_length)
        .method("checkValidity", form_check_validity, 0)
        .method("reportValidity", form_check_validity, 0)
        .method("requestSubmit", form_request_submit, 0)
        .method("reset", form_reset, 0)
        .method("submit", form_submit, 0)
        .indexed_property_handler(form_idx)
        .named_property_handler(form_named)
        .finish();
}
