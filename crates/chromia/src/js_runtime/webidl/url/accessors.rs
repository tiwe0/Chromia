//! Prototype property getters and setters for native WHATWG `URL`.

use deno_core::v8;

use super::{parse_leading_port_digits, search_params_private_key};
use crate::js_runtime::webidl::builder::{throw_type_error, to_rust_string, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::url_search_params;

pub(super) fn get_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let href = rc.borrow().as_str().to_string();
    if let Some(s) = v8_str(scope, &href) {
        rv.set(s.into());
    }
}

pub(super) fn set_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    match url::Url::parse(&raw) {
        Ok(new_parsed) => *rc.borrow_mut() = new_parsed,
        Err(_) => throw_type_error(
            scope,
            "Failed to set the 'href' property on 'URL': Invalid URL",
        ),
    }
}

pub(super) fn get_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let origin = rc.borrow().origin().ascii_serialization();
    if let Some(s) = v8_str(scope, &origin) {
        rv.set(s.into());
    }
}

pub(super) fn get_protocol<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let proto = format!("{}:", rc.borrow().scheme());
    if let Some(s) = v8_str(scope, &proto) {
        rv.set(s.into());
    }
}

pub(super) fn set_protocol<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    // WHATWG URL protocol setter parses up to the first `:` and ignores invalid schemes.
    let scheme = raw.split(':').next().unwrap_or("");
    if !scheme.is_empty() {
        let _ = rc.borrow_mut().set_scheme(scheme);
    }
}

pub(super) fn get_username<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let user = rc.borrow().username().to_string();
    if let Some(s) = v8_str(scope, &user) {
        rv.set(s.into());
    }
}

pub(super) fn set_username<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut u = rc.borrow_mut();
    if !u.cannot_be_a_base() && u.has_host() {
        let _ = u.set_username(&raw);
    }
}

pub(super) fn get_password<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let pass = rc.borrow().password().unwrap_or("").to_string();
    if let Some(s) = v8_str(scope, &pass) {
        rv.set(s.into());
    }
}

pub(super) fn set_password<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut u = rc.borrow_mut();
    if !u.cannot_be_a_base() && u.has_host() {
        let _ = u.set_password(if raw.is_empty() { None } else { Some(&raw) });
    }
}

pub(super) fn get_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let host = {
        let u = rc.borrow();
        match (u.host_str(), u.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            (None, _) => String::new(),
        }
    };
    if let Some(s) = v8_str(scope, &host) {
        rv.set(s.into());
    }
}

pub(super) fn set_host<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut u = rc.borrow_mut();
    if u.cannot_be_a_base() {
        return;
    }
    let prefix = raw.split(['/', '?', '#']).next().unwrap_or("");
    if prefix.is_empty() {
        return;
    }
    let (host_part, port_part) = if prefix.starts_with('[') {
        match prefix.find(']') {
            Some(end) => {
                let rest = &prefix[end + 1..];
                let port = rest.strip_prefix(':');
                (&prefix[..=end], port)
            }
            None => return,
        }
    } else if let Some((h, p)) = prefix.split_once(':') {
        (h, Some(p))
    } else {
        (prefix, None)
    };
    if host_part.is_empty() {
        return;
    }
    if u.set_host(Some(host_part)).is_ok() {
        // Per WHATWG: `u.host = "other.com"` or `"other.com:"` preserves existing
        // port; only an explicit numeric port updates it.
        if let Some(p_str) = port_part {
            if let Some(port) = parse_leading_port_digits(p_str) {
                let _ = u.set_port(Some(port));
            }
        }
    }
}

pub(super) fn get_hostname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let hostname = rc.borrow().host_str().unwrap_or("").to_string();
    if let Some(s) = v8_str(scope, &hostname) {
        rv.set(s.into());
    }
}

pub(super) fn set_hostname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut u = rc.borrow_mut();
    if u.cannot_be_a_base() {
        return;
    }
    let prefix = raw.split(['/', '?', '#']).next().unwrap_or("");
    // Reject host:port on hostname setter (IPv6 literals must be bracketed).
    if prefix.is_empty() || (!prefix.starts_with('[') && prefix.contains(':')) {
        return;
    }
    let _ = u.set_host(Some(prefix));
}

pub(super) fn get_port<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let port = rc
        .borrow()
        .port()
        .map(|p| p.to_string())
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &port) {
        rv.set(s.into());
    }
}

pub(super) fn set_port<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut u = rc.borrow_mut();
    if u.cannot_be_a_base() || !u.has_host() || u.scheme() == "file" {
        return;
    }
    if raw.is_empty() {
        let _ = u.set_port(None);
    } else if let Some(port) = parse_leading_port_digits(&raw) {
        let _ = u.set_port(Some(port));
    }
}

pub(super) fn get_pathname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let path = rc.borrow().path().to_string();
    if let Some(s) = v8_str(scope, &path) {
        rv.set(s.into());
    }
}

pub(super) fn set_pathname<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut u = rc.borrow_mut();
    if !u.cannot_be_a_base() {
        u.set_path(&raw);
    }
}

pub(super) fn get_search<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let search = match rc.borrow().query() {
        Some(q) if !q.is_empty() => format!("?{q}"),
        _ => String::new(),
    };
    if let Some(s) = v8_str(scope, &search) {
        rv.set(s.into());
    }
}

pub(super) fn set_search<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut u = rc.borrow_mut();
    if raw.is_empty() {
        u.set_query(None);
    } else {
        let stripped = raw.strip_prefix('?').unwrap_or(&raw);
        u.set_query(Some(stripped));
    }
}

pub(super) fn get_search_params<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, this.into(), InterfaceId::Url) else {
        return;
    };
    let Some(pkey) = search_params_private_key(scope) else {
        return;
    };
    if let Some(existing) = this.get_private(scope, pkey) {
        if existing.is_object() {
            rv.set(existing);
            return;
        }
    }
    if let Some(sp) = url_search_params::new_linked(scope, rc) {
        let _ = this.set_private(scope, pkey, sp.into());
        rv.set(sp.into());
    }
}

pub(super) fn get_hash<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let hash = match rc.borrow().fragment() {
        Some(f) if !f.is_empty() => format!("#{f}"),
        _ => String::new(),
    };
    if let Some(s) = v8_str(scope, &hash) {
        rv.set(s.into());
    }
}

pub(super) fn set_hash<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<url::Url>(scope, args.this().into(), InterfaceId::Url)
    else {
        return;
    };
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut u = rc.borrow_mut();
    if raw.is_empty() {
        u.set_fragment(None);
    } else {
        let stripped = raw.strip_prefix('#').unwrap_or(&raw);
        u.set_fragment(Some(stripped));
    }
}
