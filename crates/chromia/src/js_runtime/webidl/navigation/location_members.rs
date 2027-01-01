//! `[LegacyUnforgeable]` own accessors and methods on `Location` instances
//! (WHATWG HTML §7.4.1).

use super::location::{LocationState, go_to_written, loc_state};
use super::{go_to, leave};
use crate::js_runtime::internal_state::PendingNavigation;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, make_array_iterator, set_private, throw_type_error, to_rust_string,
    v8_str,
};
use deno_core::v8;
use url::{Url, quirks};

const PRIV_LOC_ANCESTOR_ORIGINS: &str = "__bo_loc_ancestor_origins__";
const PRIV_AO_ITEMS: &str = "__bo_loc_ao_items__";

fn get_str_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    pick: fn(&LocationState) -> &str,
) {
    if let Some(rc) = loc_state(scope, args.this().into()) {
        let v = pick(&rc.borrow()).to_string();
        if let Some(s) = v8_str(scope, &v) {
            rv.set(s.into());
        }
    }
}

pub(super) fn loc_get_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_field(scope, &args, rv, |s| &s.href);
}

pub(super) fn loc_set_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(raw) = to_rust_string(scope, args.get(0)) {
        let failed = "Failed to set the 'href' property on 'Location'";
        go_to_written(scope, &raw, "assign", failed);
    }
}

/// Go to the address of the page with the change that `change` makes for the
/// value of a setter.
fn go_to_changed(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    change: impl FnOnce(&mut Url, &str),
) {
    let Some(value) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let href = loc_state(scope, args.this().into()).map(|state| state.borrow().href.clone());
    if let Some(mut url) = href.and_then(|href| Url::parse(&href).ok()) {
        change(&mut url, &value);
        go_to(scope, &url, "assign");
    }
}

pub(super) fn loc_get_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_field(scope, &args, rv, |s| &s.origin);
}

pub(super) fn loc_get_protocol<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_field(scope, &args, rv, |s| &s.protocol);
}

pub(super) fn loc_set_protocol<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    go_to_changed(scope, &args, |url, value| {
        let _ = quirks::set_protocol(url, value);
    });
}

pub(super) fn loc_get_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_field(scope, &args, rv, |s| &s.host);
}

pub(super) fn loc_set_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    go_to_changed(scope, &args, |url, value| {
        let _ = quirks::set_host(url, value);
    });
}

pub(super) fn loc_get_hostname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_field(scope, &args, rv, |s| &s.hostname);
}

pub(super) fn loc_set_hostname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    go_to_changed(scope, &args, |url, value| {
        let _ = quirks::set_hostname(url, value);
    });
}

pub(super) fn loc_get_port<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_field(scope, &args, rv, |s| &s.port);
}

pub(super) fn loc_set_port<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    go_to_changed(scope, &args, |url, value| {
        let _ = quirks::set_port(url, value);
    });
}

pub(super) fn loc_get_pathname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_field(scope, &args, rv, |s| &s.pathname);
}

pub(super) fn loc_set_pathname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    go_to_changed(scope, &args, |url, value| {
        quirks::set_pathname(url, value);
    });
}

pub(super) fn loc_get_search<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_field(scope, &args, rv, |s| &s.search);
}

pub(super) fn loc_set_search<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    go_to_changed(scope, &args, |url, value| {
        quirks::set_search(url, value);
    });
}

pub(super) fn loc_get_hash<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_field(scope, &args, rv, |s| &s.hash);
}

pub(super) fn loc_set_hash<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(value) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let href = loc_state(scope, args.this().into()).map(|state| state.borrow().href.clone());
    let Some(mut url) = href.and_then(|href| Url::parse(&href).ok()) else {
        return;
    };
    let old = url.fragment().unwrap_or_default().to_string();
    url.set_fragment(Some(value.strip_prefix('#').unwrap_or(&value)));
    if url.fragment() != Some(&old) {
        go_to(scope, &url, "assign");
    }
}

fn ao_item_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'DOMStringList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(idx) = args.get(0).uint32_value(scope) else {
        rv.set_null();
        return;
    };
    if let Some(arr) = get_private(scope, args.this(), PRIV_AO_ITEMS)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
        && idx < arr.length()
        && let Some(val) = arr.get_index(scope, idx)
    {
        rv.set(val);
        return;
    }
    rv.set_null();
}

fn ao_contains_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'contains' on 'DOMStringList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(needle) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if let Some(arr) = get_private(scope, args.this(), PRIV_AO_ITEMS)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        for i in 0..arr.length() {
            if let Some(val) = arr.get_index(scope, i)
                && val.is_string()
                && val.to_rust_string_lossy(scope) == needle
            {
                rv.set_bool(true);
                return;
            }
        }
    }
    rv.set_bool(false);
}

fn ao_iter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let mut vals: Vec<v8::Local<v8::Value>> = Vec::new();
    if let Some(arr) = get_private(scope, args.this(), PRIV_AO_ITEMS)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        for i in 0..arr.length() {
            if let Some(v) = arr.get_index(scope, i) {
                vals.push(v);
            }
        }
    }
    if let Some(iter) = make_array_iterator(scope, &vals) {
        rv.set(iter);
    }
}

fn read_window_origin(scope: &mut v8::PinScope, win: v8::Local<v8::Object>) -> String {
    v8::tc_scope!(let tc, scope);
    if let Some(orig) = get_prop(tc, win, "origin")
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(tc))
        .filter(|s| !s.is_empty())
    {
        return orig;
    }
    get_prop(tc, win, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|loc| get_prop(tc, loc, "origin"))
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(tc))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "null".to_string())
}

fn collect_ancestor_origins(
    scope: &mut v8::PinScope,
    loc_obj: v8::Local<v8::Object>,
) -> Vec<String> {
    let mut origins = Vec::new();
    let mut cur = loc_obj
        .get_creation_context(scope)
        .map(|c| c.global(scope))
        .unwrap_or_else(|| scope.get_current_context().global(scope));
    for _ in 0..32 {
        let Some(parent_val) = get_private(
            scope,
            cur,
            crate::js_runtime::webidl::window_env::PRIV_WIN_PARENT,
        ) else {
            break;
        };
        let Ok(parent_win) = v8::Local::<v8::Object>::try_from(parent_val) else {
            break;
        };
        if parent_win.strict_equals(cur.into()) {
            break;
        }
        origins.push(read_window_origin(scope, parent_win));
        cur = parent_win;
    }
    origins
}

fn cached_origins_match(
    scope: &mut v8::PinScope,
    arr: v8::Local<v8::Array>,
    origins: &[String],
) -> bool {
    if arr.length() as usize != origins.len() {
        return false;
    }
    for (i, expected) in origins.iter().enumerate() {
        let Some(val) = arr.get_index(scope, i as u32) else {
            return false;
        };
        if !val.is_string() || val.to_rust_string_lossy(scope) != *expected {
            return false;
        }
    }
    true
}

pub(super) fn loc_get_ancestor_origins<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let origins = collect_ancestor_origins(scope, this);
    if let Some(cached) = get_private(scope, this, PRIV_LOC_ANCESTOR_ORIGINS)
        && let Ok(cached_obj) = v8::Local::<v8::Object>::try_from(cached)
        && get_private(scope, cached_obj, PRIV_AO_ITEMS)
            .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
            .is_some_and(|arr| cached_origins_match(scope, arr, &origins))
    {
        rv.set(cached);
        return;
    }

    let obj = v8::Object::new(scope);
    let global = scope.get_current_context().global(scope);
    if let Some(dsl_proto) = get_prop(scope, global, "DOMStringList")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|c| get_prop(scope, c, "prototype"))
        && dsl_proto.is_object()
    {
        let _ = obj.set_prototype(scope, dsl_proto);
    }

    let items_arr = v8::Array::new(scope, origins.len() as i32);
    for (idx, origin) in origins.iter().enumerate() {
        if let Some(val) = v8_str(scope, origin) {
            let _ = items_arr.set_index(scope, idx as u32, val.into());
            if let Some(ik) = v8_str(scope, &idx.to_string()) {
                let _ = obj.define_own_property(
                    scope,
                    ik.into(),
                    val.into(),
                    v8::PropertyAttribute::READ_ONLY,
                );
            }
        }
    }
    set_private(scope, obj, PRIV_AO_ITEMS, items_arr.into());

    if let Some(lk) = v8_str(scope, "length") {
        let len_v = v8::Integer::new_from_unsigned(scope, origins.len() as u32);
        let _ = obj.define_own_property(
            scope,
            lk.into(),
            len_v.into(),
            v8::PropertyAttribute::READ_ONLY,
        );
    }
    if let (Some(ik), Some(ifn)) = (
        v8_str(scope, "item"),
        v8::Function::builder(ao_item_cb)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        ifn.set_name(ik);
        obj.set(scope, ik.into(), ifn.into());
    }
    if let (Some(ck), Some(cfn)) = (
        v8_str(scope, "contains"),
        v8::Function::builder(ao_contains_cb)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        cfn.set_name(ck);
        obj.set(scope, ck.into(), cfn.into());
    }
    if let Some(itfn) = v8::Function::builder(ao_iter_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        let sym = v8::Symbol::get_iterator(scope);
        let _ = obj.define_own_property(
            scope,
            sym.into(),
            itfn.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
    set_private(scope, this, PRIV_LOC_ANCESTOR_ORIGINS, obj.into());
    rv.set(obj.into());
}

pub(super) fn loc_assign<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'assign' on 'Location': 1 argument required, but only 0 present.",
        );
        return;
    }
    if let Some(raw) = to_rust_string(scope, args.get(0)) {
        let failed = "Failed to execute 'assign' on 'Location'";
        go_to_written(scope, &raw, "assign", failed);
    }
}

pub(super) fn loc_replace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'replace' on 'Location': 1 argument required, but only 0 present.",
        );
        return;
    }
    if let Some(raw) = to_rust_string(scope, args.get(0)) {
        let failed = "Failed to execute 'replace' on 'Location'";
        go_to_written(scope, &raw, "replace", failed);
    }
}

pub(super) fn loc_reload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = loc_state(scope, args.this().into()) else {
        return;
    };
    let href = rc.borrow().href.clone();
    leave(scope, PendingNavigation::assign(href, "reload"));
}

pub(super) fn loc_to_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_str_field(scope, &args, rv, |s| &s.href);
}

pub(super) fn loc_value_of<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(args.this().into());
}
