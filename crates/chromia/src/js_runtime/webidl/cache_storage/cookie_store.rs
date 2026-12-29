//! Native V8 WICG `CookieStore` interface (`[Exposed=Window, SecureContext]`,
//! parent `EventTarget`).
//!
//! All async methods reject Promises on invalid receivers, throwing dictionary
//! getters, or invalid cookie options (never throwing synchronously).

use super::cookie_event::{
    cookie_item_to_v8, current_page_url, dispatch_cookie_change, get_or_create_js_cookies,
    persist_cookie_to_net, read_all_cookies, CookieItem,
};
use super::{make_rejected_type_error, make_rejected_with};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_resolved_promise, set_private, throw_type_error,
    to_rust_string, try_get_opt_bool, try_get_opt_string, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use url::Url;

const PRIV_CS_ONCHANGE: &str = "__bo_cs_onchange__";

struct CookieStoreState;

pub(super) fn new_cookie_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::CookieStore, CookieStoreState)
}

pub(super) fn reset_cookie_store_handler(scope: &mut v8::PinScope, priv_key: &str) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, priv_key) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            delete_private(scope, obj, PRIV_CS_ONCHANGE);
        }
    }
}

fn require_cookie_store(scope: &v8::PinScope, this: v8::Local<v8::Value>) -> bool {
    WebIdlStore::is_instance(scope, this, InterfaceId::CookieStore)
}

enum CookieErr<'s> {
    TypeErr(String),
    JsException(v8::Local<'s, v8::Value>),
}

fn reject_cookie_err<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    err: CookieErr<'s>,
    rv: &mut v8::ReturnValue,
) {
    let p = match err {
        CookieErr::TypeErr(msg) => make_rejected_type_error(scope, &msg),
        CookieErr::JsException(exc) => make_rejected_with(scope, exc),
    };
    if let Some(prom) = p {
        rv.set(prom.into());
    }
}

fn has_ctl_or_semicolon(s: &str) -> bool {
    s.bytes().any(|b| b <= 0x1F || b == 0x7F || b == b';')
}

fn validate_cookie_name_value(name: &str, value: &str) -> Result<(), &'static str> {
    if name.contains('=') || has_ctl_or_semicolon(name) {
        return Err("Cookie name contains invalid characters.");
    }
    if has_ctl_or_semicolon(value) {
        return Err("Cookie value contains invalid characters.");
    }
    if name.is_empty() && value.is_empty() {
        return Err("Cookie name and value both cannot be empty.");
    }
    Ok(())
}

fn validate_cookie_delete_name(name: &str) -> Result<(), &'static str> {
    if name.contains('=') || has_ctl_or_semicolon(name) {
        return Err("Cookie name contains invalid characters.");
    }
    Ok(())
}

fn validate_cookie_path(path: &str) -> Result<(), &'static str> {
    if !path.starts_with('/') {
        return Err("Cookie path must start with '/'.");
    }
    if has_ctl_or_semicolon(path) {
        return Err("Cookie path contains invalid characters.");
    }
    Ok(())
}

fn validate_cookie_domain(
    scope: &mut v8::PinScope,
    domain: Option<&str>,
) -> Result<Option<String>, &'static str> {
    let Some(raw) = domain else {
        return Ok(None);
    };
    if raw.is_empty()
        || raw.starts_with('.')
        || raw.ends_with('.')
        || raw.bytes().any(|b| b.is_ascii_whitespace())
        || has_ctl_or_semicolon(raw)
        || !raw.is_ascii()
    {
        return Err("Cookie domain contains invalid characters.");
    }
    let normalized = raw.to_ascii_lowercase();
    let Some(host) = Url::parse(&current_page_url(scope))
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
    else {
        return Err("Cookie domain must domain-match current host.");
    };
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    let is_ip = host_unbracketed.parse::<std::net::IpAddr>().is_ok();
    let matches = if normalized == host {
        true
    } else if is_ip || !normalized.contains('.') || host.len() <= normalized.len() {
        false
    } else {
        host.ends_with(&normalized)
            && host.as_bytes().get(host.len() - normalized.len() - 1) == Some(&b'.')
    };
    if !matches {
        return Err("Cookie domain must domain-match current host.");
    }
    Ok(Some(normalized))
}

fn validate_host_prefix(
    name: &str,
    domain: &Option<String>,
    path: &str,
) -> Result<(), &'static str> {
    if name.starts_with("__Host-") && (domain.is_some() || path != "/") {
        return Err("Cookies with '__Host-' prefix must not have a domain and must have path '/'.");
    }
    Ok(())
}

fn parse_get_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<Option<String>, CookieErr<'s>> {
    if args.length() == 0 || args.get(0).is_undefined() || args.get(0).is_null() {
        return Ok(None);
    }
    let arg = args.get(0);
    v8::tc_scope!(let tc, scope);
    if arg.is_string() {
        return Ok(to_rust_string(tc, arg));
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(arg) else {
        return Err(CookieErr::TypeErr(
            "The provided value is not of type 'CookieStoreGetOptions'.".to_string(),
        ));
    };
    let Ok(name_opt) = try_get_opt_string(tc, obj, "name") else {
        return Err(tc
            .exception()
            .map(CookieErr::JsException)
            .unwrap_or_else(|| CookieErr::TypeErr("Failed to read name".to_string())));
    };
    let Ok(url_opt) = try_get_opt_string(tc, obj, "url") else {
        return Err(tc
            .exception()
            .map(CookieErr::JsException)
            .unwrap_or_else(|| CookieErr::TypeErr("Failed to read url".to_string())));
    };
    if let Some(u) = url_opt {
        let base = Url::parse(&current_page_url(tc)).ok();
        let parsed = Url::parse(&u)
            .or_else(|_| {
                base.as_ref()
                    .ok_or(())
                    .and_then(|b| b.join(&u).map_err(|_| ()))
            })
            .map_err(|_| CookieErr::TypeErr(format!("Invalid URL: {u}")))?;
        if let Some(b) = base {
            if parsed.origin() != b.origin() {
                return Err(CookieErr::TypeErr(
                    "URL must match the document origin.".to_string(),
                ));
            }
        }
    }
    Ok(name_opt)
}

struct ParsedSetCookie {
    name: String,
    value: String,
    domain: Option<String>,
    path: String,
    expires: Option<f64>,
    same_site: String,
    partitioned: bool,
}

fn parse_set_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<ParsedSetCookie, CookieErr<'s>> {
    if args.length() < 1 {
        return Err(CookieErr::TypeErr(
            "Failed to execute 'set' on 'CookieStore': 1 argument required, but only 0 present."
                .to_string(),
        ));
    }
    let first = args.get(0);
    v8::tc_scope!(let tc, scope);
    if first.is_object() && !first.is_null() {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(first) else {
            return Err(CookieErr::TypeErr("Invalid CookieInit".to_string()));
        };
        let name = match try_get_opt_string(tc, obj, "name") {
            Ok(Some(n)) => n,
            Ok(None) => return Err(CookieErr::TypeErr(
                "Failed to execute 'set' on 'CookieStore': Required member 'name' is undefined."
                    .to_string(),
            )),
            Err(()) => {
                return Err(tc
                    .exception()
                    .map(CookieErr::JsException)
                    .unwrap_or_else(|| CookieErr::TypeErr("Failed to read name".to_string())))
            }
        };
        let value = match try_get_opt_string(tc, obj, "value") {
            Ok(Some(v)) => v,
            Ok(None) => return Err(CookieErr::TypeErr(
                "Failed to execute 'set' on 'CookieStore': Required member 'value' is undefined."
                    .to_string(),
            )),
            Err(()) => {
                return Err(tc
                    .exception()
                    .map(CookieErr::JsException)
                    .unwrap_or_else(|| CookieErr::TypeErr("Failed to read value".to_string())))
            }
        };
        let Ok(domain) = try_get_opt_string(tc, obj, "domain") else {
            return Err(tc
                .exception()
                .map(CookieErr::JsException)
                .unwrap_or_else(|| CookieErr::TypeErr("Failed to read domain".to_string())));
        };
        let path = match try_get_opt_string(tc, obj, "path") {
            Ok(Some(p)) => p,
            Ok(None) => "/".to_string(),
            Err(()) => {
                return Err(tc
                    .exception()
                    .map(CookieErr::JsException)
                    .unwrap_or_else(|| CookieErr::TypeErr("Failed to read path".to_string())))
            }
        };
        let expires = match try_get_prop(tc, obj, "expires") {
            Ok(v) if !v.is_undefined() && !v.is_null() => {
                let n = v.number_value(tc).unwrap_or(f64::NAN);
                if n.is_finite() {
                    Some(n)
                } else {
                    return Err(CookieErr::TypeErr(
                        "Cookie expires must be a finite timestamp.".to_string(),
                    ));
                }
            }
            Ok(_) => None,
            Err(()) => {
                return Err(tc
                    .exception()
                    .map(CookieErr::JsException)
                    .unwrap_or_else(|| CookieErr::TypeErr("Failed to read expires".to_string())))
            }
        };
        let same_site = match try_get_opt_string(tc, obj, "sameSite") {
            Ok(Some(s)) if matches!(s.as_str(), "strict" | "lax" | "none") => s,
            Ok(Some(bad)) => {
                return Err(CookieErr::TypeErr(format!(
                    "The provided value '{bad}' is not a valid enum value of type CookieSameSite."
                )))
            }
            Ok(None) => "strict".to_string(),
            Err(()) => {
                return Err(tc
                    .exception()
                    .map(CookieErr::JsException)
                    .unwrap_or_else(|| CookieErr::TypeErr("Failed to read sameSite".to_string())))
            }
        };
        let Ok(partitioned) = try_get_opt_bool(tc, obj, "partitioned") else {
            return Err(tc
                .exception()
                .map(CookieErr::JsException)
                .unwrap_or_else(|| CookieErr::TypeErr("Failed to read partitioned".to_string())));
        };
        return Ok(ParsedSetCookie {
            name,
            value,
            domain,
            path,
            expires,
            same_site,
            partitioned: partitioned.unwrap_or(false),
        });
    }
    if args.length() < 2 {
        return Err(CookieErr::TypeErr(
            "Failed to execute 'set' on 'CookieStore': 2 arguments required, but only 1 present."
                .to_string(),
        ));
    }
    let Some(name) = to_rust_string(tc, first) else {
        return Err(tc
            .exception()
            .map(CookieErr::JsException)
            .unwrap_or_else(|| CookieErr::TypeErr("Failed to convert name".to_string())));
    };
    let Some(value) = to_rust_string(tc, args.get(1)) else {
        return Err(tc
            .exception()
            .map(CookieErr::JsException)
            .unwrap_or_else(|| CookieErr::TypeErr("Failed to convert value".to_string())));
    };
    Ok(ParsedSetCookie {
        name,
        value,
        domain: None,
        path: "/".to_string(),
        expires: None,
        same_site: "strict".to_string(),
        partitioned: false,
    })
}

fn parse_delete_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<(String, Option<String>, String), CookieErr<'s>> {
    if args.length() < 1 {
        return Err(CookieErr::TypeErr(
            "Failed to execute 'delete' on 'CookieStore': 1 argument required, but only 0 present."
                .to_string(),
        ));
    }
    let first = args.get(0);
    v8::tc_scope!(let tc, scope);
    if first.is_object() && !first.is_null() {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(first) else {
            return Err(CookieErr::TypeErr(
                "Invalid CookieStoreDeleteOptions".to_string(),
            ));
        };
        let name = match try_get_opt_string(tc, obj, "name") {
            Ok(Some(n)) => n,
            Ok(None) => return Err(CookieErr::TypeErr(
                "Failed to execute 'delete' on 'CookieStore': Required member 'name' is undefined."
                    .to_string(),
            )),
            Err(()) => {
                return Err(tc
                    .exception()
                    .map(CookieErr::JsException)
                    .unwrap_or_else(|| CookieErr::TypeErr("Failed to read name".to_string())))
            }
        };
        let Ok(domain) = try_get_opt_string(tc, obj, "domain") else {
            return Err(tc
                .exception()
                .map(CookieErr::JsException)
                .unwrap_or_else(|| CookieErr::TypeErr("Failed to read domain".to_string())));
        };
        let path = match try_get_opt_string(tc, obj, "path") {
            Ok(Some(p)) => p,
            Ok(None) => "/".to_string(),
            Err(()) => {
                return Err(tc
                    .exception()
                    .map(CookieErr::JsException)
                    .unwrap_or_else(|| CookieErr::TypeErr("Failed to read path".to_string())))
            }
        };
        return Ok((name, domain, path));
    }
    let Some(name) = to_rust_string(tc, first) else {
        return Err(tc
            .exception()
            .map(CookieErr::JsException)
            .unwrap_or_else(|| CookieErr::TypeErr("Failed to convert name".to_string())));
    };
    Ok((name, None, "/".to_string()))
}

// ---------------------------------------------------------------------------
// CookieStore.prototype callbacks
// ---------------------------------------------------------------------------

fn cs_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_cookie_store(scope, args.this().into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let filter_name = match parse_get_filter(scope, &args) {
        Ok(n) => n,
        Err(err) => {
            reject_cookie_err(scope, err, &mut rv);
            return;
        }
    };
    let cookies = read_all_cookies(scope);
    let found = match filter_name {
        Some(ref n) => cookies.iter().find(|c| c.name == *n),
        None => cookies.first(),
    };
    let val: v8::Local<v8::Value> = match found {
        Some(item) => cookie_item_to_v8(scope, item).into(),
        None => v8::null(scope).into(),
    };
    if let Some(p) = make_resolved_promise(scope, val) {
        rv.set(p.into());
    }
}

fn cs_get_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_cookie_store(scope, args.this().into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let filter_name = match parse_get_filter(scope, &args) {
        Ok(n) => n,
        Err(err) => {
            reject_cookie_err(scope, err, &mut rv);
            return;
        }
    };
    let cookies: Vec<CookieItem> = read_all_cookies(scope)
        .into_iter()
        .filter(|c| filter_name.as_ref().is_none_or(|n| c.name == *n))
        .collect();
    let arr = v8::Array::new(scope, cookies.len() as i32);
    for (i, item) in cookies.iter().enumerate() {
        let obj = cookie_item_to_v8(scope, item);
        let _ = arr.set_index(scope, i as u32, obj.into());
    }
    if let Some(p) = make_resolved_promise(scope, arr.into()) {
        rv.set(p.into());
    }
}

fn cs_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_cookie_store(scope, this.into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let parsed = match parse_set_args(scope, &args) {
        Ok(p) => p,
        Err(err) => {
            reject_cookie_err(scope, err, &mut rv);
            return;
        }
    };
    if let Err(msg) = validate_cookie_name_value(&parsed.name, &parsed.value)
        .and_then(|()| validate_cookie_path(&parsed.path))
    {
        if let Some(p) = make_rejected_type_error(scope, msg) {
            rv.set(p.into());
        }
        return;
    }
    let validated_domain = match validate_cookie_domain(scope, parsed.domain.as_deref()) {
        Ok(d) => d,
        Err(msg) => {
            if let Some(p) = make_rejected_type_error(scope, msg) {
                rv.set(p.into());
            }
            return;
        }
    };
    if let Err(msg) = validate_host_prefix(&parsed.name, &validated_domain, &parsed.path) {
        if let Some(p) = make_rejected_type_error(scope, msg) {
            rv.set(p.into());
        }
        return;
    }

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    let expired = parsed.expires.is_some_and(|e| e <= now_ms);
    let item = CookieItem {
        name: parsed.name.clone(),
        value: parsed.value.clone(),
        domain: validated_domain.clone(),
        path: parsed.path.clone(),
        expires: parsed.expires,
        secure: true,
        same_site: parsed.same_site.clone(),
        partitioned: parsed.partitioned,
    };

    if let Some(map) = get_or_create_js_cookies(scope) {
        if let Some(k) = v8_str(scope, &parsed.name) {
            if expired {
                let _ = map.delete(scope, k.into());
            } else if let Some(v) = v8_str(scope, &parsed.value) {
                let _ = map.set(scope, k.into(), v.into());
            }
        }
    }
    let mut raw = if expired {
        format!("{}=; Path={}; Max-Age=0", parsed.name, parsed.path)
    } else {
        format!(
            "{}={}; Path={}; SameSite={}; Secure",
            parsed.name, parsed.value, parsed.path, parsed.same_site
        )
    };
    if !expired {
        if let Some(exp_ms) = parsed.expires {
            let max_age_secs = ((exp_ms - now_ms) / 1000.0)
                .ceil()
                .clamp(1.0, i64::MAX as f64) as i64;
            raw.push_str(&format!("; Max-Age={max_age_secs}"));
        }
        if parsed.partitioned {
            raw.push_str("; Partitioned");
        }
    }
    if let Some(ref d) = validated_domain {
        raw.push_str(&format!("; Domain={d}"));
    }
    persist_cookie_to_net(scope, &raw);
    if expired {
        dispatch_cookie_change(scope, this, &[], &[item]);
    } else {
        dispatch_cookie_change(scope, this, &[item], &[]);
    }

    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn cs_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_cookie_store(scope, this.into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let (name, domain, path) = match parse_delete_args(scope, &args) {
        Ok(p) => p,
        Err(err) => {
            reject_cookie_err(scope, err, &mut rv);
            return;
        }
    };
    if let Err(msg) = validate_cookie_delete_name(&name).and_then(|()| validate_cookie_path(&path))
    {
        if let Some(p) = make_rejected_type_error(scope, msg) {
            rv.set(p.into());
        }
        return;
    }
    let validated_domain = match validate_cookie_domain(scope, domain.as_deref()) {
        Ok(d) => d,
        Err(msg) => {
            if let Some(p) = make_rejected_type_error(scope, msg) {
                rv.set(p.into());
            }
            return;
        }
    };
    if let Err(msg) = validate_host_prefix(&name, &validated_domain, &path) {
        if let Some(p) = make_rejected_type_error(scope, msg) {
            rv.set(p.into());
        }
        return;
    }
    let prev = read_all_cookies(scope).into_iter().find(|c| c.name == name);
    if let Some(map) = get_or_create_js_cookies(scope) {
        if let Some(k) = v8_str(scope, &name) {
            let _ = map.delete(scope, k.into());
        }
    }
    let mut raw = format!("{name}=; Path={path}; Max-Age=0");
    if let Some(ref d) = validated_domain {
        raw.push_str(&format!("; Domain={d}"));
    }
    persist_cookie_to_net(scope, &raw);
    if let Some(deleted_item) = prev {
        dispatch_cookie_change(scope, this, &[], &[deleted_item]);
    }

    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn cs_get_onchange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_cookie_store(scope, this.into()) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if let Some(v) = get_private(scope, this, PRIV_CS_ONCHANGE) {
        if v.is_function() {
            rv.set(v);
            return;
        }
    }
    rv.set(v8::null(scope).into());
}

fn cs_set_onchange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_cookie_store(scope, this.into()) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let val = args.get(0);
    if val.is_function() {
        set_private(scope, this, PRIV_CS_ONCHANGE, val);
    } else {
        delete_private(scope, this, PRIV_CS_ONCHANGE);
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CookieStore)
        .inherit(InterfaceId::EventTarget)
        .method_unchecked("delete", cs_delete, 1)
        .method_unchecked("get", cs_get, 0)
        .method_unchecked("getAll", cs_get_all, 0)
        .method_unchecked("set", cs_set, 1)
        .getter_setter("onchange", cs_get_onchange, cs_set_onchange)
        .finish();
}
