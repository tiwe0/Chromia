//! Native V8 WICG `CookieChangeEvent` interface (`[Exposed=Window, SecureContext]`)
//! and shared cookie jar / `__jsCookies` serialization helpers for `CookieStore`.

use crate::js_runtime::extensions::fetch_ext::fetch_client;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, throw_type_error, to_rust_string, try_get_opt_bool,
    try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::events::{
    current_timestamp, dispatch_event_on, EventExtra, EventState,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;
use url::Url;

const PRIV_CCE_CHANGED: &str = "__bo_cce_changed__";
const PRIV_CCE_DELETED: &str = "__bo_cce_deleted__";
const MAX_COOKIE_LIST_ITEMS: usize = 1_000;

#[derive(Clone)]
pub(super) struct CookieItem {
    pub name: String,
    pub value: String,
    pub domain: Option<String>,
    pub path: String,
    pub expires: Option<f64>,
    pub secure: bool,
    pub same_site: String,
    pub partitioned: bool,
}

pub(super) fn current_page_url(scope: &mut v8::PinScope) -> String {
    let global = scope.get_current_context().global(scope);
    get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|loc| get_prop(scope, loc, "href"))
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default()
}

pub(super) fn get_or_create_js_cookies<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_prop(scope, global, "__jsCookies") {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let null_proto = v8::null(scope);
    let fresh = v8::Object::with_prototype_and_properties(scope, null_proto.into(), &[], &[]);
    if let Some(k) = v8_str(scope, "__jsCookies") {
        let _ = global.define_own_property(
            scope,
            k.into(),
            fresh.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
    Some(fresh)
}

pub(super) fn read_all_cookies(scope: &mut v8::PinScope) -> Vec<CookieItem> {
    let mut items: Vec<CookieItem> = Vec::new();
    let url_str = current_page_url(scope);
    let parsed_url = Url::parse(&url_str).ok();
    let default_secure = parsed_url
        .as_ref()
        .is_some_and(|u| u.scheme().eq_ignore_ascii_case("https"));

    if let (Some(client), Some(ref parsed)) = (fetch_client(), &parsed_url) {
        if let Ok(jar) = client.cookies().try_lock() {
            if let Some(raw) = jar.js_cookies_for(parsed) {
                for pair in raw.split(';') {
                    let trimmed = pair.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let (name, value) = trimmed.split_once('=').unwrap_or((trimmed, ""));
                    let name = name.trim();
                    if name.is_empty() {
                        continue;
                    }
                    items.push(CookieItem {
                        name: name.to_string(),
                        value: value.trim().to_string(),
                        domain: parsed.host_str().map(ToString::to_string),
                        path: "/".to_string(),
                        expires: None,
                        secure: default_secure,
                        same_site: "lax".to_string(),
                        partitioned: false,
                    });
                }
            }
        }
    }

    if let Some(map) = get_or_create_js_cookies(scope) {
        if let Some(names) = map.get_own_property_names(scope, v8::GetPropertyNamesArgs::default())
        {
            for i in 0..names.length() {
                let Some(k) = names.get_index(scope, i) else {
                    continue;
                };
                let Some(ks) = to_rust_string(scope, k) else {
                    continue;
                };
                let vs = map
                    .get(scope, k)
                    .and_then(|v| to_rust_string(scope, v))
                    .unwrap_or_default();
                if let Some(existing) = items.iter_mut().find(|c| c.name == ks) {
                    existing.value = vs;
                } else {
                    items.push(CookieItem {
                        name: ks,
                        value: vs,
                        domain: parsed_url
                            .as_ref()
                            .and_then(|u| u.host_str())
                            .map(ToString::to_string),
                        path: "/".to_string(),
                        expires: None,
                        secure: default_secure,
                        same_site: "lax".to_string(),
                        partitioned: false,
                    });
                }
            }
        }
    }

    items
}

pub(super) fn cookie_item_to_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    item: &CookieItem,
) -> v8::Local<'s, v8::Object> {
    let obj = v8::Object::new(scope);
    if let (Some(k), Some(v)) = (v8_str(scope, "name"), v8_str(scope, &item.name)) {
        let _ = obj.set(scope, k.into(), v.into());
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "value"), v8_str(scope, &item.value)) {
        let _ = obj.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "domain") {
        let v: v8::Local<v8::Value> = match &item.domain {
            Some(d) => v8_str(scope, d)
                .map(Into::into)
                .unwrap_or_else(|| v8::null(scope).into()),
            None => v8::null(scope).into(),
        };
        let _ = obj.set(scope, k.into(), v);
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "path"), v8_str(scope, &item.path)) {
        let _ = obj.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "expires") {
        let v: v8::Local<v8::Value> = match item.expires {
            Some(ts) => v8::Number::new(scope, ts).into(),
            None => v8::null(scope).into(),
        };
        let _ = obj.set(scope, k.into(), v);
    }
    if let Some(k) = v8_str(scope, "secure") {
        let v = v8::Boolean::new(scope, item.secure);
        let _ = obj.set(scope, k.into(), v.into());
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "sameSite"), v8_str(scope, &item.same_site)) {
        let _ = obj.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "partitioned") {
        let v = v8::Boolean::new(scope, item.partitioned);
        let _ = obj.set(scope, k.into(), v.into());
    }
    obj
}

pub(super) fn persist_cookie_to_net(scope: &mut v8::PinScope, raw_set_cookie: &str) {
    let url = current_page_url(scope);
    if !url.is_empty() && url != "about:blank" {
        if let (Some(client), Ok(parsed)) = (fetch_client(), Url::parse(&url)) {
            let _ = client.set_cookie_str_sync(&parsed, raw_set_cookie);
            if !client.is_isolated() {
                let _ = crate::net::set_shared_cookie_sync(&parsed, raw_set_cookie);
            }
        }
    }
}

fn freeze_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    arr: v8::Local<'s, v8::Array>,
) -> v8::Local<'s, v8::Value> {
    let _ = arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    arr.into()
}

fn parse_cookie_list_from_init<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: v8::Local<'s, v8::Object>,
    field: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let Ok(raw) = try_get_prop(scope, dict, field) else {
        return None;
    };
    if raw.is_undefined() {
        return Some(freeze_array(scope, v8::Array::new(scope, 0)));
    }
    let global = scope.get_current_context().global(scope);
    let arr_ctor =
        get_prop(scope, global, "Array").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let from_fn = get_prop(scope, arr_ctor, "from")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let seq_val = from_fn.call(scope, arr_ctor.into(), &[raw])?;
    let Ok(seq) = v8::Local::<v8::Array>::try_from(seq_val) else {
        throw_type_error(
            scope,
            "Failed to construct 'CookieChangeEvent': Failed to convert sequence.",
        );
        return None;
    };
    let len = (seq.length() as usize).min(MAX_COOKIE_LIST_ITEMS);
    let out = v8::Array::new(scope, len as i32);
    for i in 0..len {
        if let Some(v) = seq.get_index(scope, i as u32) {
            let _ = out.set_index(scope, i as u32, v);
        }
    }
    Some(freeze_array(scope, out))
}

pub(super) fn dispatch_cookie_change(
    scope: &mut v8::PinScope,
    store_obj: v8::Local<v8::Object>,
    changed: &[CookieItem],
    deleted: &[CookieItem],
) {
    if changed.is_empty() && deleted.is_empty() {
        return;
    }
    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        "change".to_string(),
        false,
        false,
        false,
        ts,
        EventExtra::Base,
    )));
    let Some(ev) = WebIdlStore::new_instance(scope, InterfaceId::CookieChangeEvent, state) else {
        return;
    };
    let ch_arr = v8::Array::new(scope, changed.len() as i32);
    for (i, item) in changed.iter().enumerate() {
        let o = cookie_item_to_v8(scope, item);
        let _ = ch_arr.set_index(scope, i as u32, o.into());
    }
    let del_arr = v8::Array::new(scope, deleted.len() as i32);
    for (i, item) in deleted.iter().enumerate() {
        let o = cookie_item_to_v8(scope, item);
        let _ = del_arr.set_index(scope, i as u32, o.into());
    }
    let ch_frozen = freeze_array(scope, ch_arr);
    let del_frozen = freeze_array(scope, del_arr);
    set_private(scope, ev, PRIV_CCE_CHANGED, ch_frozen);
    set_private(scope, ev, PRIV_CCE_DELETED, del_frozen);
    let _ = dispatch_event_on(scope, store_obj, ev);
}

fn cce_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'CookieChangeEvent': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'CookieChangeEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let init_val = args.get(1);
    let init_dict = if init_val.is_undefined() || init_val.is_null() {
        None
    } else if let Ok(d) = v8::Local::<v8::Object>::try_from(init_val) {
        Some(d)
    } else {
        throw_type_error(
            scope,
            "Failed to construct 'CookieChangeEvent': The provided value is not of type 'CookieChangeEventInit'.",
        );
        return;
    };

    let (bubbles, cancelable, composed, changed, deleted) = if let Some(dict) = init_dict {
        let Ok(b) = try_get_opt_bool(scope, dict, "bubbles") else {
            return;
        };
        let Ok(c) = try_get_opt_bool(scope, dict, "cancelable") else {
            return;
        };
        let Ok(co) = try_get_opt_bool(scope, dict, "composed") else {
            return;
        };
        let Some(ch) = parse_cookie_list_from_init(scope, dict, "changed") else {
            return;
        };
        let Some(del) = parse_cookie_list_from_init(scope, dict, "deleted") else {
            return;
        };
        (
            b.unwrap_or(false),
            c.unwrap_or(false),
            co.unwrap_or(false),
            ch,
            del,
        )
    } else {
        let empty1 = freeze_array(scope, v8::Array::new(scope, 0));
        let empty2 = freeze_array(scope, v8::Array::new(scope, 0));
        (false, false, false, empty1, empty2)
    };

    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        ev_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::Base,
    )));
    let this = args.this();
    WebIdlStore::wrap(scope, this, InterfaceId::CookieChangeEvent, state);
    set_private(scope, this, PRIV_CCE_CHANGED, changed);
    set_private(scope, this, PRIV_CCE_DELETED, deleted);
}

fn cce_get_changed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::CookieChangeEvent) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if let Some(v) = get_private(scope, this, PRIV_CCE_CHANGED) {
        if v.is_array() {
            rv.set(v);
            return;
        }
    }
    rv.set(freeze_array(scope, v8::Array::new(scope, 0)));
}

fn cce_get_deleted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::CookieChangeEvent) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if let Some(v) = get_private(scope, this, PRIV_CCE_DELETED) {
        if v.is_array() {
            rv.set(v);
            return;
        }
    }
    rv.set(freeze_array(scope, v8::Array::new(scope, 0)));
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::CookieChangeEvent, cce_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("changed", cce_get_changed)
        .getter("deleted", cce_get_deleted)
        .finish();
}
