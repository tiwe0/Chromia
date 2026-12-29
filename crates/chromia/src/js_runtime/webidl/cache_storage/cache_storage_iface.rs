//! Native V8 W3C Service Workers `CacheStorage` interface
//! (`[Exposed=(Window,Worker), SecureContext]`, exposed as `globalThis.caches`).

use super::cache::{coerce_string_or_reject, new_cache_instance, reject_parse_err};
use super::cache_store::{
    build_response_from_cached, parse_query_options, parse_request_info, request_matches_entry,
    CacheStoreState,
};
use super::make_rejected_type_error;
use crate::js_runtime::webidl::builder::{make_resolved_promise, v8_str, InterfaceBuilder};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

struct CacheStorageHandle;

pub(super) fn new_cache_storage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::CacheStorage, CacheStorageHandle)
}

fn require_cache_storage(scope: &v8::PinScope, this: v8::Local<v8::Value>) -> bool {
    WebIdlStore::is_instance(scope, this, InterfaceId::CacheStorage)
}

fn cs_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_cache_storage(scope, args.this().into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'open' on 'CacheStorage': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let Some(name) = coerce_string_or_reject(scope, args.get(0), &mut rv) else {
        return;
    };
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, CacheStoreState::default) {
        rc.borrow_mut().open_or_create(&name);
    }
    if let Some(c) = new_cache_instance(scope, name) {
        if let Some(p) = make_resolved_promise(scope, c.into()) {
            rv.set(p.into());
        }
    }
}

fn cs_has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_cache_storage(scope, args.this().into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'has' on 'CacheStorage': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let Some(name) = coerce_string_or_reject(scope, args.get(0), &mut rv) else {
        return;
    };
    let found = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope)
        .map(|rc| rc.borrow().find_cache(&name).is_some())
        .unwrap_or(false);
    let b = v8::Boolean::new(scope, found);
    if let Some(p) = make_resolved_promise(scope, b.into()) {
        rv.set(p.into());
    }
}

fn cs_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_cache_storage(scope, args.this().into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'delete' on 'CacheStorage': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let Some(name) = coerce_string_or_reject(scope, args.get(0), &mut rv) else {
        return;
    };
    let deleted = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope)
        .map(|rc| rc.borrow_mut().delete_cache(&name))
        .unwrap_or(false);
    let b = v8::Boolean::new(scope, deleted);
    if let Some(p) = make_resolved_promise(scope, b.into()) {
        rv.set(p.into());
    }
}

fn cs_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_cache_storage(scope, args.this().into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let names: Vec<String> = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope)
        .map(|rc| rc.borrow().caches.iter().map(|c| c.name.clone()).collect())
        .unwrap_or_default();
    let arr = v8::Array::new(scope, names.len() as i32);
    for (i, n) in names.iter().enumerate() {
        if let Some(s) = v8_str(scope, n) {
            let _ = arr.set_index(scope, i as u32, s.into());
        }
    }
    if let Some(p) = make_resolved_promise(scope, arr.into()) {
        rv.set(p.into());
    }
}

fn cs_match<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_cache_storage(scope, args.this().into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'match' on 'CacheStorage': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let req = match parse_request_info(scope, args.get(0)) {
        Ok(r) => r,
        Err(err) => {
            reject_parse_err(scope, err, &mut rv);
            return;
        }
    };
    let opts = match parse_query_options(scope, args.get(1), true) {
        Ok(o) => o,
        Err(err) => {
            reject_parse_err(scope, err, &mut rv);
            return;
        }
    };
    let matched = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope).and_then(|rc| {
        let store = rc.borrow();
        if let Some(ref cn) = opts.cache_name {
            store.find_cache(cn).and_then(|c| {
                c.entries
                    .iter()
                    .find(|e| request_matches_entry(&req, e, &opts))
                    .map(|e| e.response.clone())
            })
        } else {
            store.caches.iter().find_map(|c| {
                c.entries
                    .iter()
                    .find(|e| request_matches_entry(&req, e, &opts))
                    .map(|e| e.response.clone())
            })
        }
    });
    let val: v8::Local<v8::Value> = match matched {
        Some(resp) => build_response_from_cached(scope, &resp)
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into()),
        None => v8::undefined(scope).into(),
    };
    if let Some(p) = make_resolved_promise(scope, val) {
        rv.set(p.into());
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CacheStorage)
        .method_unchecked("delete", cs_delete, 1)
        .method_unchecked("has", cs_has, 1)
        .method_unchecked("keys", cs_keys, 0)
        .method_unchecked("match", cs_match, 1)
        .method_unchecked("open", cs_open, 1)
        .finish();
}
