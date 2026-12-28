//! Native V8 WHATWG Fetch `Headers` interface (`v8::FunctionTemplate` + `v8::Signature`).
//!
//! Implements WHATWG Fetch §2.2.5 / §5.1:
//! - HTTP token name validation and ByteString value normalization
//! - Case-insensitive header lookup with `", "` combining for `get()`
//! - Preserved individual `set-cookie` entries for `getSetCookie()` and iteration
//! - Alphabetically sorted iteration (`entries`, `keys`, `values`, `forEach`,
//!   and `[Symbol.iterator]` aliased to `entries`)

mod data;

pub use data::{is_valid_header_name, normalize_header_value, HeadersData};
pub(crate) use data::{new_headers_object, populate_headers_from_init};

use super::builder::{
    make_array_iterator, require_construct_call, set_symbol_iterator_alias, throw_type_error,
    to_rust_string, v8_str, InterfaceBuilder,
};
use super::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

fn headers_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Headers") {
        return;
    }
    let mut header_data = HeadersData::default();
    if args.length() >= 1
        && !populate_headers_from_init(
            scope,
            &mut header_data,
            args.get(0),
            "Failed to construct 'Headers'",
        )
    {
        return;
    }
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::Headers,
        Rc::new(RefCell::new(header_data)),
    );
}

fn require_headers_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<HeadersData>>> {
    match WebIdlStore::clone_rc::<HeadersData>(scope, this.into(), InterfaceId::Headers) {
        Some(rc) => Some(rc),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn headers_append<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = require_headers_rc(scope, args.this()) else {
        return;
    };
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'append' on 'Headers': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(value) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let res = rc.borrow_mut().append(&name, &value);
    if let Err(msg) = res {
        throw_type_error(
            scope,
            &format!("Failed to execute 'append' on 'Headers': {msg}"),
        );
    }
}

fn headers_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = require_headers_rc(scope, args.this()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'delete' on 'Headers': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let res = rc.borrow_mut().delete(&name);
    if let Err(msg) = res {
        throw_type_error(
            scope,
            &format!("Failed to execute 'delete' on 'Headers': {msg}"),
        );
    }
}

fn headers_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_headers_rc(scope, args.this()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'get' on 'Headers': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let res = rc.borrow().get(&name);
    match res {
        Ok(Some(v)) => {
            if let Some(s) = v8_str(scope, &v) {
                rv.set(s.into());
            }
        }
        Ok(None) => rv.set(v8::null(scope).into()),
        Err(msg) => throw_type_error(
            scope,
            &format!("Failed to execute 'get' on 'Headers': {msg}"),
        ),
    }
}

fn headers_get_set_cookie<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_headers_rc(scope, args.this()) else {
        return;
    };
    let cookies = rc.borrow().get_set_cookie();
    let elems: Vec<v8::Local<v8::Value>> = cookies
        .iter()
        .filter_map(|c| v8_str(scope, c).map(Into::into))
        .collect();
    let arr = v8::Array::new_with_elements(scope, &elems);
    rv.set(arr.into());
}

fn headers_has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_headers_rc(scope, args.this()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'has' on 'Headers': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let res = rc.borrow().has(&name);
    match res {
        Ok(found) => rv.set(v8::Boolean::new(scope, found).into()),
        Err(msg) => throw_type_error(
            scope,
            &format!("Failed to execute 'has' on 'Headers': {msg}"),
        ),
    }
}

fn headers_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = require_headers_rc(scope, args.this()) else {
        return;
    };
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'set' on 'Headers': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(value) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let res = rc.borrow_mut().set(&name, &value);
    if let Err(msg) = res {
        throw_type_error(
            scope,
            &format!("Failed to execute 'set' on 'Headers': {msg}"),
        );
    }
}

fn headers_for_each<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = require_headers_rc(scope, args.this()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'forEach' on 'Headers': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'forEach' on 'Headers': parameter 1 is not of type 'Function'.",
        );
        return;
    };
    let this_arg = if args.length() >= 2 {
        args.get(1)
    } else {
        v8::undefined(scope).into()
    };
    let pairs = rc.borrow().sorted_pairs();
    let receiver: v8::Local<v8::Value> = args.this().into();
    for (k, v) in pairs {
        let Some(kv) = v8_str(scope, &k) else {
            return;
        };
        let Some(vv) = v8_str(scope, &v) else {
            return;
        };
        if cb
            .call(scope, this_arg, &[vv.into(), kv.into(), receiver])
            .is_none()
        {
            return;
        }
    }
}

fn headers_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_headers_rc(scope, args.this()) else {
        return;
    };
    let pairs = rc.borrow().sorted_pairs();
    let mut items: Vec<v8::Local<v8::Value>> = Vec::with_capacity(pairs.len());
    for (k, v) in pairs {
        let Some(kv) = v8_str(scope, &k) else {
            return;
        };
        let Some(vv) = v8_str(scope, &v) else {
            return;
        };
        let pair = v8::Array::new_with_elements(scope, &[kv.into(), vv.into()]);
        items.push(pair.into());
    }
    if let Some(iter) = make_array_iterator(scope, &items) {
        rv.set(iter);
    }
}

fn headers_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_headers_rc(scope, args.this()) else {
        return;
    };
    let pairs = rc.borrow().sorted_pairs();
    let items: Vec<v8::Local<v8::Value>> = pairs
        .iter()
        .filter_map(|(k, _)| v8_str(scope, k).map(Into::into))
        .collect();
    if let Some(iter) = make_array_iterator(scope, &items) {
        rv.set(iter);
    }
}

fn headers_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_headers_rc(scope, args.this()) else {
        return;
    };
    let pairs = rc.borrow().sorted_pairs();
    let items: Vec<v8::Local<v8::Value>> = pairs
        .iter()
        .filter_map(|(_, v)| v8_str(scope, v).map(Into::into))
        .collect();
    if let Some(iter) = make_array_iterator(scope, &items) {
        rv.set(iter);
    }
}

fn headers_context_hook(scope: &mut v8::PinScope) {
    set_symbol_iterator_alias(scope, InterfaceId::Headers, "entries");
}

/// Register the native `Headers` interface on the current isolate & context.
pub fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Headers, headers_ctor, 0)
        .method("append", headers_append, 2)
        .method("delete", headers_delete, 1)
        .method("get", headers_get, 1)
        .method("getSetCookie", headers_get_set_cookie, 0)
        .method("has", headers_has, 1)
        .method("set", headers_set, 2)
        .method("entries", headers_entries, 0)
        .method("forEach", headers_for_each, 1)
        .method("keys", headers_keys, 0)
        .method("values", headers_values, 0)
        .finish();
    headers_context_hook(scope);
    WebIdlStore::register_context_hook(scope, headers_context_hook);
}
