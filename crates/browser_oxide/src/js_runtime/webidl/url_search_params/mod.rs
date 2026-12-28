//! Native V8 implementation of WHATWG `URLSearchParams` (URL Standard §6).
//!
//! Supports both standalone instances (`new URLSearchParams(init)`) and live
//! URL-backed instances returned by `url.searchParams`, sharing an
//! `Rc<RefCell<url::Url>>` so mutations on either side stay synchronized in
//! real time without stale caches or GC reference cycles.

mod init;

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

pub use init::{parse_urlencoded, serialize_urlencoded, UrlSearchParamsState};

use super::builder::{
    make_array_iterator, require_construct_call, set_symbol_iterator_alias, throw_type_error,
    to_rust_string, v8_str, InterfaceBuilder,
};
use super::store::{InterfaceId, WebIdlStore};

/// Construct a native `URLSearchParams` instance live-linked to `url`.
pub(crate) fn new_linked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    url: Rc<RefCell<url::Url>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(UrlSearchParamsState::linked(url)));
    WebIdlStore::new_instance(scope, InterfaceId::UrlSearchParams, state)
}

/// Return a snapshot of `(name, value)` pairs if `val` is a native `URLSearchParams`.
pub fn extract_entries(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Vec<(String, String)>> {
    let rc =
        WebIdlStore::clone_rc::<UrlSearchParamsState>(scope, val, InterfaceId::UrlSearchParams)?;
    let entries = rc.borrow().read_entries();
    Some(entries)
}

fn usp_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "URLSearchParams") {
        return;
    }
    let init_val = if args.length() >= 1 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Some(entries) = init::parse_init(scope, init_val) else {
        return;
    };
    let state = Rc::new(RefCell::new(UrlSearchParamsState::standalone(entries)));
    WebIdlStore::wrap(scope, args.this(), InterfaceId::UrlSearchParams, state);
}

fn get_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    let len = rc.borrow().read_entries().len();
    rv.set_uint32(len as u32);
}

fn usp_append<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'append' on 'URLSearchParams': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(value) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    rc.borrow_mut()
        .mutate_entries(|list| list.push((name, value)));
}

fn usp_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'delete' on 'URLSearchParams': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let value_filter = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(v) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        Some(v)
    } else {
        None
    };

    rc.borrow_mut().mutate_entries(|list| match &value_filter {
        Some(target_val) => list.retain(|(k, v)| !(k == &name && v == target_val)),
        None => list.retain(|(k, _)| k != &name),
    });
}

fn usp_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'get' on 'URLSearchParams': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let found = rc
        .borrow()
        .read_entries()
        .into_iter()
        .find(|(k, _)| k == &name)
        .map(|(_, v)| v);
    match found {
        Some(val) => {
            if let Some(s) = v8_str(scope, &val) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

fn usp_get_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getAll' on 'URLSearchParams': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let values: Vec<String> = rc
        .borrow()
        .read_entries()
        .into_iter()
        .filter(|(k, _)| k == &name)
        .map(|(_, v)| v)
        .collect();
    let elems: Vec<v8::Local<v8::Value>> = values
        .iter()
        .filter_map(|v| v8_str(scope, v).map(Into::into))
        .collect();
    let arr = v8::Array::new_with_elements(scope, &elems);
    rv.set(arr.into());
}

fn usp_has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'has' on 'URLSearchParams': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let value_filter = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(v) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        Some(v)
    } else {
        None
    };

    let entries = rc.borrow().read_entries();
    let present = match &value_filter {
        Some(target_val) => entries.iter().any(|(k, v)| k == &name && v == target_val),
        None => entries.iter().any(|(k, _)| k == &name),
    };
    rv.set_bool(present);
}

fn usp_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'set' on 'URLSearchParams': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(value) = to_rust_string(scope, args.get(1)) else {
        return;
    };

    rc.borrow_mut().mutate_entries(|list| {
        let mut found = false;
        list.retain_mut(|(k, v)| {
            if k == &name {
                if !found {
                    *v = value.clone();
                    found = true;
                    true
                } else {
                    false
                }
            } else {
                true
            }
        });
        if !found {
            list.push((name, value));
        }
    });
}

fn usp_sort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    // WHATWG URL §6.1: sort stably by name in UTF-16 code unit order.
    rc.borrow_mut().mutate_entries(|list| {
        list.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));
    });
}

fn usp_to_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    let serialized = serialize_urlencoded(&rc.borrow().read_entries());
    if let Some(s) = v8_str(scope, &serialized) {
        rv.set(s.into());
    }
}

fn usp_for_each<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'forEach' on 'URLSearchParams': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(callback) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'forEach' on 'URLSearchParams': parameter 1 is not of type 'Function'.",
        );
        return;
    };
    let this_arg = if args.length() >= 2 {
        args.get(1)
    } else {
        v8::undefined(scope).into()
    };
    let this_obj: v8::Local<v8::Value> = args.this().into();
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        this_obj,
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };

    // Re-read entry at index `idx` on each step so mutations inside `callback`
    // match Chrome's live pair-iterator semantics without holding a RefCell borrow
    // across JS execution.
    let mut idx = 0usize;
    loop {
        let pair = {
            let entries = rc.borrow().read_entries();
            entries.get(idx).cloned()
        };
        let Some((k, v)) = pair else {
            break;
        };
        let Some(k_js) = v8_str(scope, &k) else {
            return;
        };
        let Some(v_js) = v8_str(scope, &v) else {
            return;
        };
        if callback
            .call(scope, this_arg, &[v_js.into(), k_js.into(), this_obj])
            .is_none()
        {
            return;
        }
        idx += 1;
    }
}

fn usp_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    let entries = rc.borrow().read_entries();
    let mut items: Vec<v8::Local<v8::Value>> = Vec::with_capacity(entries.len());
    for (k, v) in &entries {
        if let (Some(kj), Some(vj)) = (v8_str(scope, k), v8_str(scope, v)) {
            let pair = v8::Array::new_with_elements(scope, &[kj.into(), vj.into()]);
            items.push(pair.into());
        }
    }
    if let Some(iter) = make_array_iterator(scope, &items) {
        rv.set(iter);
    }
}

fn usp_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    let entries = rc.borrow().read_entries();
    let items: Vec<v8::Local<v8::Value>> = entries
        .iter()
        .filter_map(|(k, _)| v8_str(scope, k).map(Into::into))
        .collect();
    if let Some(iter) = make_array_iterator(scope, &items) {
        rv.set(iter);
    }
}

fn usp_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<UrlSearchParamsState>(
        scope,
        args.this().into(),
        InterfaceId::UrlSearchParams,
    ) else {
        return;
    };
    let entries = rc.borrow().read_entries();
    let items: Vec<v8::Local<v8::Value>> = entries
        .iter()
        .filter_map(|(_, v)| v8_str(scope, v).map(Into::into))
        .collect();
    if let Some(iter) = make_array_iterator(scope, &items) {
        rv.set(iter);
    }
}

fn link_iterator_alias(scope: &mut v8::PinScope) {
    set_symbol_iterator_alias(scope, InterfaceId::UrlSearchParams, "entries");
}

/// Install the native `URLSearchParams` interface and register its
/// `[Symbol.iterator]` alias hook for child iframe realms.
pub fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::UrlSearchParams, usp_ctor, 0)
        .getter("size", get_size)
        .method("append", usp_append, 2)
        .method("delete", usp_delete, 1)
        .method("get", usp_get, 1)
        .method("getAll", usp_get_all, 1)
        .method("has", usp_has, 1)
        .method("set", usp_set, 2)
        .method("sort", usp_sort, 0)
        .method("toString", usp_to_string, 0)
        .method("forEach", usp_for_each, 1)
        .method("entries", usp_entries, 0)
        .method("keys", usp_keys, 0)
        .method("values", usp_values, 0)
        .finish();
    link_iterator_alias(scope);
    WebIdlStore::register_context_hook(scope, link_iterator_alias);
}
