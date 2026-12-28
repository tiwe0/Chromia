//! Native V8 WHATWG Streams §7 `ByteLengthQueuingStrategy` and
//! `CountQueuingStrategy`, plus shared strategy extraction, V8 158 safe
//! `BufferSource` byte copying, and Promise plumbing helpers used across all
//! Wave 4 stream interfaces.

use crate::js_runtime::webidl::builder::{
    get_private, get_prop, make_rejected_promise, make_resolved_promise, require_construct_call,
    set_private, throw_range_error, throw_type_error, try_get_opt_f64, try_get_prop, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_BLQS_SIZE_FN: &str = "__bo_blqs_size_fn__";
const PRIV_CQS_SIZE_FN: &str = "__bo_cqs_size_fn__";
const PRIV_ORIG_PROMISE: &str = "__bo_streams_orig_promise__";

/// Pure-POD backing state for `ByteLengthQueuingStrategy` and `CountQueuingStrategy`.
#[derive(Debug, Clone, Copy)]
struct StrategyState {
    high_water_mark: f64,
}

/// Extracted WHATWG Streams `QueuingStrategy` (`{ highWaterMark, size }`).
pub(crate) struct ExtractedStrategy<'s> {
    pub high_water_mark: f64,
    pub size_fn: Option<v8::Local<'s, v8::Function>>,
}

/// Parse an optional `QueuingStrategy` dictionary per WHATWG Streams §7.3.
///
/// - `undefined` -> `(default_hwm, None)`
/// - Non-object -> throws `TypeError`
/// - `highWaterMark` negative or `NaN` -> throws `RangeError` (`Infinity` allowed)
/// - `size` present and non-callable -> throws `TypeError`
/// - Throwing getters/coercions propagate cleanly (`Err(())`).
pub(crate) fn extract_strategy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    strategy_val: v8::Local<v8::Value>,
    default_hwm: f64,
) -> Result<ExtractedStrategy<'s>, ()> {
    if strategy_val.is_undefined() || strategy_val.is_null() {
        return Ok(ExtractedStrategy {
            high_water_mark: default_hwm,
            size_fn: None,
        });
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(strategy_val) else {
        throw_type_error(scope, "Queuing strategy must be an object.");
        return Err(());
    };
    let hwm = try_get_opt_f64(scope, obj, "highWaterMark")?.unwrap_or(default_hwm);
    if hwm.is_nan() || hwm < 0.0 {
        throw_range_error(
            scope,
            "Invalid highWaterMark: must be a non-negative number.",
        );
        return Err(());
    }
    let size_val = try_get_prop(scope, obj, "size")?;
    let size_fn = if size_val.is_undefined() {
        None
    } else if let Ok(f) = v8::Local::<v8::Function>::try_from(size_val) {
        Some(f)
    } else {
        throw_type_error(scope, "Queuing strategy 'size' must be a function.");
        return Err(());
    };
    Ok(ExtractedStrategy {
        high_water_mark: hwm,
        size_fn,
    })
}

/// Compute chunk size per WHATWG Streams §7.3 (`ExtractSizeAlgorithm` +
/// `EnqueueValueWithSize`), throwing `RangeError` if `size(chunk)` returns
/// `NaN`, `< 0`, or `+Infinity`.
pub(crate) fn measure_chunk_size(
    scope: &mut v8::PinScope,
    size_fn: Option<v8::Local<v8::Function>>,
    chunk: v8::Local<v8::Value>,
) -> Result<f64, ()> {
    let Some(f) = size_fn else {
        return Ok(1.0);
    };
    let undef = v8::undefined(scope).into();
    let res = f.call(scope, undef, &[chunk]).ok_or(())?;
    let n = res.number_value(scope).ok_or(())?;
    if !n.is_finite() || n < 0.0 {
        throw_range_error(scope, "Chunk size must be a finite non-negative number.");
        return Err(());
    }
    Ok(n)
}

/// V8 158 safe `BufferSource` (`ArrayBuffer` or `ArrayBufferView`) byte reader.
///
/// Uses `copy_contents` (never `ab.get_backing_store()` raw slicing) so
/// resizable `ArrayBuffer`s and detached buffers are always memory-safe with
/// zero `unsafe`. Returns `None` if `val` is not a `BufferSource`.
pub(crate) fn copy_buffer_source_bytes(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Vec<u8>> {
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
        let len = view.byte_length();
        let mut buf = vec![0u8; len];
        if len > 0 {
            view.copy_contents(&mut buf);
        }
        return Some(buf);
    }
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
        let len = ab.byte_length();
        if len == 0 {
            return Some(Vec::new());
        }
        let u8a = v8::Uint8Array::new(scope, ab, 0, len)?;
        let mut buf = vec![0u8; len];
        u8a.copy_contents(&mut buf);
        return Some(buf);
    }
    None
}

/// Allocate a fresh `Uint8Array` backed by a new `ArrayBuffer` containing
/// `bytes` (zero `unsafe`).
pub(crate) fn make_uint8_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: &[u8],
) -> Option<v8::Local<'s, v8::Uint8Array>> {
    let len = bytes.len();
    let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes.to_vec()).make_shared();
    let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
    v8::Uint8Array::new(scope, ab, 0, len)
}

/// Build a `{ value, done }` iterator/reader result object.
pub(crate) fn make_read_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<v8::Value>,
    done: bool,
) -> v8::Local<'s, v8::Object> {
    let obj = v8::Object::new(scope);
    if let Some(vk) = v8_str(scope, "value") {
        let _ = obj.set(scope, vk.into(), value);
    }
    if let Some(dk) = v8_str(scope, "done") {
        let dv = v8::Boolean::new(scope, done);
        let _ = obj.set(scope, dk.into(), dv.into());
    }
    obj
}

/// Wrap `val` in a resolved native `Promise` unless `val` is already a
/// `v8::Promise` (then returns it directly).
pub(crate) fn promise_resolve_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    if let Ok(p) = v8::Local::<v8::Promise>::try_from(val) {
        return Some(p);
    }
    make_resolved_promise(scope, val)
}

/// Return a rejected native `Promise` holding `TypeError(msg)`.
pub(crate) fn reject_type_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let s = v8_str(scope, msg)?;
    let err = v8::Exception::type_error(scope, s);
    make_rejected_promise(scope, err)
}

/// Attach `(on_fulfilled, on_rejected)` to `promise` and mark the returned
/// chained promise as handled so internal plumbing never triggers spurious
/// unhandled-rejection errors.
pub(crate) fn then_handled(
    scope: &mut v8::PinScope,
    promise: v8::Local<v8::Promise>,
    on_fulfilled: v8::Local<v8::Function>,
    on_rejected: v8::Local<v8::Function>,
) {
    if let Some(chained) = promise.then2(scope, on_fulfilled, on_rejected) {
        chained.mark_as_handled();
    }
}

/// Look up an optional callable property `key` on `obj`, throwing `TypeError`
/// if present and not a function. Preserves throwing getters (`Err(())`).
pub(crate) fn try_get_opt_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<v8::Local<'s, v8::Function>>, ()> {
    let val = try_get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return Ok(None);
    }
    if let Ok(f) = v8::Local::<v8::Function>::try_from(val) {
        Ok(Some(f))
    } else {
        throw_type_error(scope, &format!("Property '{key}' must be a function."));
        Err(())
    }
}

// ---------------------------------------------------------------------------
// ByteLengthQueuingStrategy & CountQueuingStrategy
// ---------------------------------------------------------------------------

fn parse_strategy_ctor_hwm(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    iface_name: &str,
) -> Option<f64> {
    if !require_construct_call(scope, args, iface_name) {
        return None;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': 1 argument required, but only 0 present."
            ),
        );
        return None;
    }
    let Ok(init) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': The provided value is not of type 'QueuingStrategyInit'."
            ),
        );
        return None;
    };
    let Ok(hwm_val) = try_get_prop(scope, init, "highWaterMark") else {
        return None;
    };
    if hwm_val.is_undefined() {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': Failed to read the 'highWaterMark' property from 'QueuingStrategyInit': Required member is undefined."
            ),
        );
        return None;
    }
    hwm_val.number_value(scope)
}

fn blqs_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(hwm) = parse_strategy_ctor_hwm(scope, &args, "ByteLengthQueuingStrategy") else {
        return;
    };
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::ByteLengthQueuingStrategy,
        StrategyState {
            high_water_mark: hwm,
        },
    );
}

fn cqs_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(hwm) = parse_strategy_ctor_hwm(scope, &args, "CountQueuingStrategy") else {
        return;
    };
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::CountQueuingStrategy,
        StrategyState {
            high_water_mark: hwm,
        },
    );
}

fn blqs_get_hwm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(hwm) = WebIdlStore::with_state::<StrategyState, _>(
        scope,
        args.this().into(),
        InterfaceId::ByteLengthQueuingStrategy,
        |s| s.high_water_mark,
    ) {
        rv.set_double(hwm);
    }
}

fn cqs_get_hwm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(hwm) = WebIdlStore::with_state::<StrategyState, _>(
        scope,
        args.this().into(),
        InterfaceId::CountQueuingStrategy,
        |s| s.high_water_mark,
    ) {
        rv.set_double(hwm);
    }
}

fn blqs_size_fn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let chunk = args.get(0);
    if chunk.is_null_or_undefined() {
        throw_type_error(
            scope,
            "Cannot read properties of null or undefined (reading 'byteLength')",
        );
        return;
    }
    let Some(obj) = chunk.to_object(scope) else {
        return;
    };
    if let Ok(v) = try_get_prop(scope, obj, "byteLength") {
        rv.set(v);
    }
}

fn cqs_size_fn<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(1);
}

fn get_or_create_realm_size_fn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    priv_key: &str,
    len: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Option<v8::Local<'s, v8::Function>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, priv_key) {
        if let Ok(f) = v8::Local::<v8::Function>::try_from(existing) {
            return Some(f);
        }
    }
    let f = v8::Function::builder(cb)
        .length(len)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    if let Some(name) = v8_str(scope, "size") {
        f.set_name(name);
    }
    set_private(scope, global, priv_key, f.into());
    Some(f)
}

fn blqs_get_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(f) = get_or_create_realm_size_fn(scope, PRIV_BLQS_SIZE_FN, 1, blqs_size_fn) {
        rv.set(f.into());
    }
}

fn cqs_get_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(f) = get_or_create_realm_size_fn(scope, PRIV_CQS_SIZE_FN, 0, cqs_size_fn) {
        rv.set(f.into());
    }
}

fn capture_resolvers_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(tuple) = v8::Local::<v8::Array>::try_from(args.data()) {
        let _ = tuple.set_index(scope, 1, args.get(0));
        let _ = tuple.set_index(scope, 2, args.get(1));
    }
}

fn cache_promise_ctor(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if get_private(scope, global, PRIV_ORIG_PROMISE).is_some_and(|v| v.is_function()) {
        return;
    }
    if let Some(p) = get_prop(scope, global, "Promise") {
        if p.is_function() {
            set_private(scope, global, PRIV_ORIG_PROMISE, p);
        }
    }
}

/// Allocate a GC-safe deferred promise stored as a JS `v8::Array`
/// `[promise, resolveFn, rejectFn]` (zero `v8::Global`, zero `unsafe`).
pub(crate) fn make_deferred<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Array>> {
    let global = scope.get_current_context().global(scope);
    let p_val = get_private(scope, global, PRIV_ORIG_PROMISE)
        .filter(|v| v.is_function())
        .or_else(|| get_prop(scope, global, "Promise"))?;
    let p_ctor = v8::Local::<v8::Function>::try_from(p_val).ok()?;
    let tuple = v8::Array::new(scope, 3);
    let exec = v8::Function::builder(capture_resolvers_cb)
        .data(tuple.into())
        .build(scope)?;
    let prom_obj = p_ctor.new_instance(scope, &[exec.into()])?;
    let _ = tuple.set_index(scope, 0, prom_obj.into());
    Some(tuple)
}

/// Extract the `v8::Promise` from a deferred tuple created by [`make_deferred`].
pub(crate) fn deferred_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deferred: v8::Local<v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let arr = v8::Local::<v8::Array>::try_from(deferred).ok()?;
    let pval = arr.get_index(scope, 0)?;
    v8::Local::<v8::Promise>::try_from(pval).ok()
}

/// Resolve a deferred tuple created by [`make_deferred`] with `val`.
pub(crate) fn resolve_deferred(
    scope: &mut v8::PinScope,
    deferred: v8::Local<v8::Value>,
    val: v8::Local<v8::Value>,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(deferred) else {
        return;
    };
    let Some(fval) = arr.get_index(scope, 1) else {
        return;
    };
    if let Ok(resolve_fn) = v8::Local::<v8::Function>::try_from(fval) {
        let undef = v8::undefined(scope).into();
        let _ = resolve_fn.call(scope, undef, &[val]);
    }
}

/// Reject a deferred tuple created by [`make_deferred`] with `reason`.
pub(crate) fn reject_deferred(
    scope: &mut v8::PinScope,
    deferred: v8::Local<v8::Value>,
    reason: v8::Local<v8::Value>,
    mark_handled: bool,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(deferred) else {
        return;
    };
    let Some(fval) = arr.get_index(scope, 2) else {
        return;
    };
    if let Ok(reject_fn) = v8::Local::<v8::Function>::try_from(fval) {
        let undef = v8::undefined(scope).into();
        let _ = reject_fn.call(scope, undef, &[reason]);
    }
    if mark_handled {
        if let Some(pval) = arr.get_index(scope, 0) {
            if let Ok(p) = v8::Local::<v8::Promise>::try_from(pval) {
                p.mark_as_handled();
            }
        }
    }
}

/// Install `ByteLengthQueuingStrategy` and `CountQueuingStrategy` into the
/// current context (`[Exposed=(Window,Worker)]`).
pub(super) fn install(scope: &mut v8::PinScope) {
    cache_promise_ctor(scope);
    WebIdlStore::register_context_hook(scope, cache_promise_ctor);

    InterfaceBuilder::new(scope, InterfaceId::ByteLengthQueuingStrategy, blqs_ctor, 1)
        .getter("highWaterMark", blqs_get_hwm)
        .getter("size", blqs_get_size)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::CountQueuingStrategy, cqs_ctor, 1)
        .getter("highWaterMark", cqs_get_hwm)
        .getter("size", cqs_get_size)
        .finish();
}
