//! Native V8 WebGPU `GPUBuffer` interface (`[Exposed=(Window,Worker), SecureContext]`)
//! with WebGPU §5.1.2 mapping state machine, 64 MiB DoS cap, and guaranteed
//! `ArrayBuffer` detachment on `unmap()` / `destroy()`.

use super::resources::{label_get, label_set, set_obj_label};
use super::{make_rejected_dom_error, make_rejected_type_error, make_rejected_with};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_resolved_promise, set_private, throw_dom_exception,
    throw_range_error, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

/// DoS/OOM allocation cap for mapped `GPUBuffer` backing `ArrayBuffer`s (64 MiB).
pub(super) const MAX_GPU_BUFFER_BYTES: usize = 64 * 1024 * 1024;
const MAX_MAPPED_RANGES: u32 = 1_024;
const PRIV_BUF_ARRAY: &str = "__bo_gpu_buf_ab__";
const PRIV_BUF_MAPPED_RANGES: &str = "__bo_gpu_buf_ranges__";

struct GpuBufferState {
    size: u64,
    usage: u32,
    map_state: String,
    destroyed: bool,
}

fn push_mapped_buffer(
    scope: &mut v8::PinScope,
    buf_obj: v8::Local<v8::Object>,
    ab: v8::Local<v8::ArrayBuffer>,
) {
    let arr = if let Some(existing) = get_private(scope, buf_obj, PRIV_BUF_MAPPED_RANGES) {
        if let Ok(a) = v8::Local::<v8::Array>::try_from(existing) {
            a
        } else {
            let a = v8::Array::new(scope, 0);
            set_private(scope, buf_obj, PRIV_BUF_MAPPED_RANGES, a.into());
            a
        }
    } else {
        let a = v8::Array::new(scope, 0);
        set_private(scope, buf_obj, PRIV_BUF_MAPPED_RANGES, a.into());
        a
    };
    let len = arr.length();
    if len < MAX_MAPPED_RANGES {
        let _ = arr.set_index(scope, len, ab.into());
    }
}

fn detach_and_clear_mapped_buffers(scope: &mut v8::PinScope, buf_obj: v8::Local<v8::Object>) {
    if let Some(existing) = get_private(scope, buf_obj, PRIV_BUF_MAPPED_RANGES) {
        if let Ok(arr) = v8::Local::<v8::Array>::try_from(existing) {
            for i in 0..arr.length() {
                if let Some(v) = arr.get_index(scope, i) {
                    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(v) {
                        if !ab.was_detached() && ab.is_detachable() {
                            let _ = ab.detach(None);
                        }
                    }
                }
            }
        }
    }
    if let Some(existing) = get_private(scope, buf_obj, PRIV_BUF_ARRAY) {
        if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(existing) {
            if !ab.was_detached() && ab.is_detachable() {
                let _ = ab.detach(None);
            }
        }
    }
    delete_private(scope, buf_obj, PRIV_BUF_MAPPED_RANGES);
    delete_private(scope, buf_obj, PRIV_BUF_ARRAY);
}

pub(super) fn new_gpu_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    size: u64,
    usage: u32,
    mapped_at_creation: bool,
    label: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    if mapped_at_creation && (size as usize) > MAX_GPU_BUFFER_BYTES {
        throw_range_error(
            scope,
            "GPUBuffer mappedAtCreation size exceeds 64 MiB limit",
        );
        return None;
    }
    let map_state = if mapped_at_creation {
        "mapped".to_string()
    } else {
        "unmapped".to_string()
    };
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::GpuBuffer,
        GpuBufferState {
            size,
            usage,
            map_state,
            destroyed: false,
        },
    )?;
    set_obj_label(scope, obj, label);
    if mapped_at_creation {
        let ab = v8::ArrayBuffer::new(scope, size as usize);
        set_private(scope, obj, PRIV_BUF_ARRAY, ab.into());
        push_mapped_buffer(scope, obj, ab);
    }
    Some(obj)
}

fn buf_get_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let n = WebIdlStore::with_state::<GpuBufferState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuBuffer,
        |s| s.size,
    )
    .unwrap_or(0);
    rv.set(v8::Number::new(scope, n as f64).into());
}

fn buf_get_usage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let u = WebIdlStore::with_state::<GpuBufferState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuBuffer,
        |s| s.usage,
    )
    .unwrap_or(0);
    rv.set(v8::Integer::new_from_unsigned(scope, u).into());
}

fn buf_get_map_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let st = WebIdlStore::with_state::<GpuBufferState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuBuffer,
        |s| s.map_state.clone(),
    )
    .unwrap_or_else(|| "unmapped".to_string());
    if let Some(s) = v8_str(scope, &st) {
        rv.set(s.into());
    }
}

fn buf_get_mapped_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((size, mapped)) = WebIdlStore::with_state::<GpuBufferState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuBuffer,
        |s| (s.size, s.map_state == "mapped" && !s.destroyed),
    ) else {
        return;
    };
    if !mapped {
        throw_dom_exception(scope, "GPUBuffer is not mapped.", "OperationError");
        return;
    }
    let offset = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(n) = args.get(0).number_value(scope) else {
            return;
        };
        if !n.is_finite() || n < 0.0 || n > u64::MAX as f64 {
            throw_range_error(scope, "GPUBuffer.getMappedRange offset is out of range");
            return;
        }
        n as u64
    } else {
        0
    };
    let req_size = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(n) = args.get(1).number_value(scope) else {
            return;
        };
        if !n.is_finite() || n < 0.0 || n > u64::MAX as f64 {
            throw_range_error(scope, "GPUBuffer.getMappedRange size is out of range");
            return;
        }
        n as u64
    } else {
        size.saturating_sub(offset)
    };
    if offset > size || req_size > size - offset || (req_size as usize) > MAX_GPU_BUFFER_BYTES {
        throw_range_error(scope, "GPUBuffer.getMappedRange out of range");
        return;
    }
    if offset == 0 && req_size == size {
        if let Some(existing) = get_private(scope, args.this(), PRIV_BUF_ARRAY) {
            if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(existing) {
                if !ab.was_detached() {
                    rv.set(ab.into());
                    return;
                }
            }
        }
    }
    let ab = v8::ArrayBuffer::new(scope, req_size as usize);
    push_mapped_buffer(scope, args.this(), ab);
    rv.set(ab.into());
}

fn buf_map_async<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::GpuBuffer) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'mapAsync' on 'GPUBuffer': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    // Coerce & validate mode (and optional offset/size) inside tc_scope so
    // throwing valueOf()/Symbol rejects the Promise instead of throwing sync.
    let mode = {
        v8::tc_scope!(let tc, scope);
        let Some(m) = args.get(0).uint32_value(tc) else {
            let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            if let Some(p) = make_rejected_with(tc, exc) {
                rv.set(p.into());
            }
            return;
        };
        for idx in [1, 2] {
            if args.length() > idx && !args.get(idx).is_undefined() {
                let Some(n) = args.get(idx).number_value(tc) else {
                    let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    if let Some(p) = make_rejected_with(tc, exc) {
                        rv.set(p.into());
                    }
                    return;
                };
                if !n.is_finite() || n < 0.0 {
                    if let Some(p) = make_rejected_dom_error(
                        tc,
                        "GPUBuffer.mapAsync range is invalid.",
                        "OperationError",
                    ) {
                        rv.set(p.into());
                    }
                    return;
                }
            }
        }
        m
    };
    if mode != 1 && mode != 2 {
        if let Some(p) = make_rejected_dom_error(
            scope,
            "GPUBuffer.mapAsync mode must be GPUMapMode.READ or GPUMapMode.WRITE.",
            "OperationError",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let map_result = WebIdlStore::with_state_mut::<GpuBufferState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuBuffer,
        |s| {
            if s.destroyed {
                return Err("GPUBuffer has been destroyed.");
            }
            if s.map_state != "unmapped" {
                return Err("GPUBuffer is already mapped or pending map.");
            }
            if (s.size as usize) > MAX_GPU_BUFFER_BYTES {
                return Err("GPUBuffer exceeds 64 MiB mapping limit.");
            }
            s.map_state = "mapped".to_string();
            Ok(s.size)
        },
    );
    let size = match map_result {
        Some(Ok(sz)) => sz,
        Some(Err(msg)) => {
            if let Some(p) = make_rejected_dom_error(scope, msg, "OperationError") {
                rv.set(p.into());
            }
            return;
        }
        None => return,
    };
    let ab = v8::ArrayBuffer::new(scope, size as usize);
    set_private(scope, args.this(), PRIV_BUF_ARRAY, ab.into());
    push_mapped_buffer(scope, args.this(), ab);
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn buf_unmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let _ = WebIdlStore::with_state_mut::<GpuBufferState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuBuffer,
        |s| s.map_state = "unmapped".to_string(),
    );
    detach_and_clear_mapped_buffers(scope, args.this());
}

fn buf_destroy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let _ = WebIdlStore::with_state_mut::<GpuBufferState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuBuffer,
        |s| {
            s.destroyed = true;
            s.map_state = "unmapped".to_string();
        },
    );
    detach_and_clear_mapped_buffers(scope, args.this());
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuBuffer)
        .getter("size", buf_get_size)
        .getter("usage", buf_get_usage)
        .getter("mapState", buf_get_map_state)
        .getter_setter("label", label_get, label_set)
        .method("destroy", buf_destroy, 0)
        .method("getMappedRange", buf_get_mapped_range, 0)
        .method_unchecked("mapAsync", buf_map_async, 1)
        .method("unmap", buf_unmap, 0)
        .finish();
}
