//! Atomic `Cache.prototype.add` and `Cache.prototype.addAll` implementation
//! (W3C Service Workers §5.4.4):
//! - Pre-validates every `RequestInfo` (`http`/`https` scheme and `GET` method)
//!   BEFORE issuing any `fetch()` call (so invalid requests never trigger
//!   side-effecting network traffic).
//! - Buffers every 2xx / non-206 / non-`Vary: *` response into a pending batch
//!   and commits to `CacheStoreState` atomically only once all items succeed.

use super::cache::{call_response_array_buffer, read_ab_bytes, require_cache_name};
use super::cache_store::{
    build_request_from_cached, make_cached_entry, parse_request_info, validate_cacheable_request,
    validate_cacheable_response, CacheStoreState, CachedEntry, CachedRequest, CachedResponse,
    ParseErr, PendingAddBatch,
};
use super::{make_rejected_dom_error, make_rejected_type_error, make_rejected_with};
use crate::js_runtime::webidl::builder::{get_prop, make_resolved_promise, v8_str};
use crate::js_runtime::webidl::store::WebIdlStore;
use deno_core::v8;

const MAX_ADD_ALL_ITEMS: usize = 1_000;

fn unpack_batch_slot(scope: &mut v8::PinScope, data: v8::Local<v8::Value>) -> Option<(u64, usize)> {
    let arr = v8::Local::<v8::Array>::try_from(data).ok()?;
    let batch_id = arr.get_index(scope, 0)?.number_value(scope)? as u64;
    let idx = arr.get_index(scope, 1)?.number_value(scope)? as usize;
    Some((batch_id, idx))
}

fn cache_batch_on_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((batch_id, idx)) = unpack_batch_slot(scope, args.data()) else {
        return;
    };
    let bytes = read_ab_bytes(scope, args.get(0));
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope) {
        let mut st = rc.borrow_mut();
        if let Some(batch) = st.pending_batches.get_mut(&batch_id) {
            if let Some(Some(resp)) = batch.responses.get_mut(idx) {
                resp.body = Some(bytes);
            }
        }
    }
    rv.set(v8::undefined(scope).into());
}

fn cache_batch_on_resp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((batch_id, idx)) = unpack_batch_slot(scope, args.data()) else {
        return;
    };
    let resp_val = args.get(0);
    let Some(snap) = WebIdlStore::inspect_native_response(scope, resp_val) else {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'addAll' on 'Cache': fetch did not return a Response",
        ) {
            rv.set(p.into());
        }
        return;
    };
    if let Err(msg) = validate_cacheable_response(&snap, "addAll", true) {
        if let Some(p) = make_rejected_type_error(scope, &msg) {
            rv.set(p.into());
        }
        return;
    }
    let cached_resp = CachedResponse {
        resp_type: snap.resp_type,
        url: snap.url,
        redirected: snap.redirected,
        status: snap.status,
        status_text: snap.status_text,
        headers: snap.headers,
        body: snap.body,
    };
    let needs_stream = cached_resp.body.is_none() && snap.has_stream;
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope) {
        let mut st = rc.borrow_mut();
        if let Some(batch) = st.pending_batches.get_mut(&batch_id) {
            if let Some(slot) = batch.responses.get_mut(idx) {
                *slot = Some(cached_resp);
            }
        }
    }
    if needs_stream {
        let Some(ab_prom) = call_response_array_buffer(scope, resp_val) else {
            if let Some(p) = make_rejected_type_error(
                scope,
                "Failed to execute 'addAll' on 'Cache': Failed to read response body stream",
            ) {
                rv.set(p.into());
            }
            return;
        };
        if let Some(on_body) = v8::Function::builder(cache_batch_on_body)
            .data(args.data())
            .build(scope)
        {
            if let Some(chained) = ab_prom.then(scope, on_body) {
                rv.set(chained.into());
                return;
            }
        }
        return;
    }
    let _ = call_response_array_buffer(scope, resp_val);
    rv.set(v8::undefined(scope).into());
}

fn cache_batch_commit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let batch_id = args.data().number_value(scope).unwrap_or(0.0) as u64;
    let Some(rc) = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope) else {
        return;
    };
    let batch = rc.borrow_mut().pending_batches.remove(&batch_id);
    let Some(batch) = batch else {
        if let Some(p) = make_rejected_dom_error(
            scope,
            "Failed to execute 'addAll' on 'Cache': operation was aborted",
            "AbortError",
        ) {
            rv.set(p.into());
        }
        return;
    };
    let mut entries: Vec<CachedEntry> = Vec::with_capacity(batch.requests.len());
    for (req, resp_opt) in batch.requests.into_iter().zip(batch.responses.into_iter()) {
        let Some(resp) = resp_opt else {
            if let Some(p) = make_rejected_type_error(
                scope,
                "Failed to execute 'addAll' on 'Cache': Incomplete response batch",
            ) {
                rv.set(p.into());
            }
            return;
        };
        entries.push(make_cached_entry(req, resp));
    }
    if let Err(msg) = rc.borrow_mut().put_batch(&batch.cache_name, entries) {
        if let Some(p) = make_rejected_dom_error(scope, msg, "QuotaExceededError") {
            rv.set(p.into());
        }
        return;
    }
    rv.set(v8::undefined(scope).into());
}

fn cache_batch_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let batch_id = args.data().number_value(scope).unwrap_or(0.0) as u64;
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope) {
        rc.borrow_mut().pending_batches.remove(&batch_id);
    }
    if let Some(p) = make_rejected_with(scope, args.get(0)) {
        rv.set(p.into());
    }
}

fn run_atomic_add_batch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    cache_name: String,
    req_vals: &[v8::Local<'s, v8::Value>],
    op_name: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    // Pre-validate every RequestInfo BEFORE triggering any network fetch().
    let mut parsed_reqs: Vec<CachedRequest> = Vec::with_capacity(req_vals.len());
    for &req_v in req_vals {
        let parsed = match parse_request_info(scope, req_v) {
            Ok(r) => r,
            Err(ParseErr::TypeErr(msg)) => return make_rejected_type_error(scope, &msg),
            Err(ParseErr::JsException(exc)) => return make_rejected_with(scope, exc),
        };
        if let Err(msg) = validate_cacheable_request(&parsed, op_name) {
            return make_rejected_type_error(scope, &msg);
        }
        parsed_reqs.push(parsed);
    }
    if parsed_reqs.is_empty() {
        let undef = v8::undefined(scope);
        return make_resolved_promise(scope, undef.into());
    }

    let global = scope.get_current_context().global(scope);
    let Some(fetch_fn) =
        get_prop(scope, global, "fetch").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return make_rejected_type_error(
            scope,
            &format!("Failed to execute '{op_name}' on 'Cache': fetch unavailable"),
        );
    };
    let rc = WebIdlStore::clone_module_rc(scope, CacheStoreState::default)?;
    let len = parsed_reqs.len();
    let batch_id = {
        let mut st = rc.borrow_mut();
        let id = st.alloc_token();
        st.pending_batches.insert(
            id,
            PendingAddBatch {
                cache_name,
                requests: parsed_reqs.clone(),
                responses: vec![None; len],
            },
        );
        id
    };

    let promises = v8::Array::new(scope, len as i32);
    for (idx, parsed) in parsed_reqs.iter().enumerate() {
        let fetch_arg: v8::Local<v8::Value> = build_request_from_cached(scope, parsed)
            .map(Into::into)
            .or_else(|| v8_str(scope, &parsed.url).map(Into::into))?;
        let fetched = {
            v8::tc_scope!(let tc, scope);
            let Some(res) = fetch_fn.call(tc, global.into(), &[fetch_arg]) else {
                rc.borrow_mut().pending_batches.remove(&batch_id);
                let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                return make_rejected_with(tc, exc);
            };
            res
        };
        let Ok(fetch_prom) = v8::Local::<v8::Promise>::try_from(fetched) else {
            rc.borrow_mut().pending_batches.remove(&batch_id);
            return make_rejected_type_error(
                scope,
                &format!(
                    "Failed to execute '{op_name}' on 'Cache': fetch did not return a Promise"
                ),
            );
        };
        let slot_data = v8::Array::new(scope, 2);
        let id_num = v8::Number::new(scope, batch_id as f64);
        let idx_num = v8::Number::new(scope, idx as f64);
        let _ = slot_data.set_index(scope, 0, id_num.into());
        let _ = slot_data.set_index(scope, 1, idx_num.into());
        let Some(on_resp) = v8::Function::builder(cache_batch_on_resp)
            .data(slot_data.into())
            .build(scope)
        else {
            rc.borrow_mut().pending_batches.remove(&batch_id);
            return None;
        };
        let Some(step_prom) = fetch_prom.then(scope, on_resp) else {
            rc.borrow_mut().pending_batches.remove(&batch_id);
            return None;
        };
        let _ = promises.set_index(scope, idx as u32, step_prom.into());
    }

    let Some(prom_ctor) =
        get_prop(scope, global, "Promise").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        rc.borrow_mut().pending_batches.remove(&batch_id);
        return None;
    };
    let Some(all_fn) =
        get_prop(scope, prom_ctor, "all").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        rc.borrow_mut().pending_batches.remove(&batch_id);
        return None;
    };
    let Some(all_val) = all_fn.call(scope, prom_ctor.into(), &[promises.into()]) else {
        rc.borrow_mut().pending_batches.remove(&batch_id);
        return None;
    };
    let Ok(all_prom) = v8::Local::<v8::Promise>::try_from(all_val) else {
        rc.borrow_mut().pending_batches.remove(&batch_id);
        return None;
    };
    let id_val = v8::Number::new(scope, batch_id as f64);
    let on_commit = v8::Function::builder(cache_batch_commit)
        .data(id_val.into())
        .build(scope);
    let on_abort = v8::Function::builder(cache_batch_abort)
        .data(id_val.into())
        .build(scope);
    if let (Some(commit_fn), Some(abort_fn)) = (on_commit, on_abort) {
        if let Some(final_prom) = all_prom.then2(scope, commit_fn, abort_fn) {
            return Some(final_prom);
        }
    }
    rc.borrow_mut().pending_batches.remove(&batch_id);
    None
}

pub(super) fn cache_add<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(cache_name) = require_cache_name(scope, args.this().into()) else {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    };
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'add' on 'Cache': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let req_v = args.get(0);
    if let Some(p) = run_atomic_add_batch(scope, cache_name, &[req_v], "add") {
        rv.set(p.into());
    }
}

pub(super) fn cache_add_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(cache_name) = require_cache_name(scope, args.this().into()) else {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    };
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'addAll' on 'Cache': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let global = scope.get_current_context().global(scope);
    let items_arr = {
        let Some(arr_ctor) = get_prop(scope, global, "Array")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        else {
            return;
        };
        let Some(from_fn) = get_prop(scope, arr_ctor, "from")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        else {
            return;
        };
        v8::tc_scope!(let tc, scope);
        let Some(res) = from_fn.call(tc, arr_ctor.into(), &[args.get(0)]) else {
            let exc = tc.exception();
            if let Some(e) = exc {
                if let Some(p) = make_rejected_with(tc, e) {
                    rv.set(p.into());
                }
            } else if let Some(p) = make_rejected_type_error(
                tc,
                "Failed to execute 'addAll' on 'Cache': Failed to convert value to sequence.",
            ) {
                rv.set(p.into());
            }
            return;
        };
        match v8::Local::<v8::Array>::try_from(res) {
            Ok(a) => a,
            Err(_) => {
                if let Some(p) = make_rejected_type_error(
                    tc,
                    "Failed to execute 'addAll' on 'Cache': Failed to convert value to sequence.",
                ) {
                    rv.set(p.into());
                }
                return;
            }
        }
    };
    let len = items_arr.length() as usize;
    if len > MAX_ADD_ALL_ITEMS {
        if let Some(p) = make_rejected_dom_error(
            scope,
            "Failed to execute 'addAll' on 'Cache': Too many requests.",
            "QuotaExceededError",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let mut req_vals = Vec::with_capacity(len);
    for i in 0..len {
        if let Some(req_v) = items_arr.get_index(scope, i as u32) {
            req_vals.push(req_v);
        }
    }
    if let Some(p) = run_atomic_add_batch(scope, cache_name, &req_vals, "addAll") {
        rv.set(p.into());
    }
}
