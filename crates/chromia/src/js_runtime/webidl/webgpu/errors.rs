//! Native V8 WebGPU error, event, lost-info, and shader compilation interfaces:
//! - `GPUError` (illegal), `GPUValidationError`, `GPUOutOfMemoryError`, `GPUInternalError`
//! - `GPUUncapturedErrorEvent` (`Event`)
//! - `GPUPipelineError` (`DOMException`)
//! - `GPUDeviceLostInfo`
//! - `GPUCompilationInfo`, `GPUCompilationMessage`

use crate::js_runtime::webidl::builder::{
    get_private, require_construct_call, set_private, throw_type_error, to_rust_string,
    try_get_opt_bool, try_get_opt_string, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::dom_exception::wrap_dom_exception_subclass;
use crate::js_runtime::webidl::events::{current_timestamp, EventExtra, EventState};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_UEE_ERROR: &str = "__bo_gpu_uee_error__";
const PRIV_PE_REASON: &str = "__bo_gpu_pe_reason__";
const PRIV_CI_MESSAGES: &str = "__bo_gpu_ci_messages__";

struct GpuErrorState {
    message: String,
}

struct GpuDeviceLostInfoState {
    reason: String,
    message: String,
}

struct GpuCompilationInfoState;

struct GpuCompilationMessageState {
    message: String,
    msg_type: String,
    line_num: u64,
    line_pos: u64,
    offset: u64,
    length: u64,
}

pub(super) fn new_device_lost_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reason: &str,
    message: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::GpuDeviceLostInfo,
        GpuDeviceLostInfoState {
            reason: reason.to_string(),
            message: message.to_string(),
        },
    )
}

pub(super) fn new_compilation_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::GpuCompilationInfo,
        GpuCompilationInfoState,
    )?;
    let arr = v8::Array::new(scope, 0);
    let _ = arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    set_private(scope, obj, PRIV_CI_MESSAGES, arr.into());
    Some(obj)
}

fn gpu_error_get_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let msg = WebIdlStore::with_state::<GpuErrorState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuError,
        |s| s.message.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &msg) {
        rv.set(s.into());
    }
}

fn construct_gpu_error_subclass(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    id: InterfaceId,
) {
    let name = id.name();
    if !require_construct_call(scope, args, name) {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!("Failed to construct '{name}': 1 argument required, but only 0 present."),
        );
        return;
    }
    let Some(message) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    WebIdlStore::wrap(scope, args.this(), id, GpuErrorState { message });
}

fn gpu_validation_error_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    construct_gpu_error_subclass(scope, &args, InterfaceId::GpuValidationError);
}

fn gpu_oom_error_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    construct_gpu_error_subclass(scope, &args, InterfaceId::GpuOutOfMemoryError);
}

fn gpu_internal_error_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    construct_gpu_error_subclass(scope, &args, InterfaceId::GpuInternalError);
}

fn uee_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "GPUUncapturedErrorEvent") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'GPUUncapturedErrorEvent': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let init_val = args.get(1);
    let Ok(dict) = v8::Local::<v8::Object>::try_from(init_val) else {
        throw_type_error(
            scope,
            "Failed to construct 'GPUUncapturedErrorEvent': The provided value is not of type 'GPUUncapturedErrorEventInit'.",
        );
        return;
    };
    let Ok(bubbles) = try_get_opt_bool(scope, dict, "bubbles") else {
        return;
    };
    let Ok(cancelable) = try_get_opt_bool(scope, dict, "cancelable") else {
        return;
    };
    let Ok(composed) = try_get_opt_bool(scope, dict, "composed") else {
        return;
    };
    let Ok(err_val) = try_get_prop(scope, dict, "error") else {
        return;
    };
    if !WebIdlStore::is_instance(scope, err_val, InterfaceId::GpuError) {
        throw_type_error(
            scope,
            "Failed to construct 'GPUUncapturedErrorEvent': Failed to read the 'error' property from 'GPUUncapturedErrorEventInit': Failed to convert value to 'GPUError'.",
        );
        return;
    }
    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        ev_type,
        bubbles.unwrap_or(false),
        cancelable.unwrap_or(false),
        composed.unwrap_or(false),
        ts,
        EventExtra::Base,
    )));
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::GpuUncapturedErrorEvent,
        state,
    );
    set_private(scope, args.this(), PRIV_UEE_ERROR, err_val);
}

fn uee_get_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_UEE_ERROR) {
        if !v.is_undefined() {
            rv.set(v);
            return;
        }
    }
    rv.set(v8::null(scope).into());
}

fn pipeline_error_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "GPUPipelineError") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'GPUPipelineError': 1 argument required, but only 0 present.",
        );
        return;
    }
    let msg_val = args.get(0);
    let message = if msg_val.is_undefined() {
        String::new()
    } else {
        let Some(s) = to_rust_string(scope, msg_val) else {
            return;
        };
        s
    };
    let opt_val = args.get(1);
    let Ok(opt_obj) = v8::Local::<v8::Object>::try_from(opt_val) else {
        throw_type_error(
            scope,
            "Failed to construct 'GPUPipelineError': The provided value is not of type 'GPUPipelineErrorInit'.",
        );
        return;
    };
    let reason = match try_get_opt_string(scope, opt_obj, "reason") {
        Ok(Some(r)) if r == "validation" || r == "internal" => r,
        Ok(Some(bad)) => {
            throw_type_error(
                scope,
                &format!(
                    "Failed to construct 'GPUPipelineError': The provided value '{bad}' is not a valid enum value of type GPUPipelineErrorReason."
                ),
            );
            return;
        }
        Ok(None) => {
            throw_type_error(
                scope,
                "Failed to construct 'GPUPipelineError': Required member 'reason' is undefined.",
            );
            return;
        }
        Err(()) => return,
    };
    wrap_dom_exception_subclass(
        scope,
        args.this(),
        InterfaceId::GpuPipelineError,
        message,
        "GPUPipelineError".to_string(),
    );
    if let Some(rv_str) = v8_str(scope, &reason) {
        set_private(scope, args.this(), PRIV_PE_REASON, rv_str.into());
    }
}

fn pipeline_error_get_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_PE_REASON) {
        if v.is_string() {
            rv.set(v);
            return;
        }
    }
    if let Some(s) = v8_str(scope, "validation") {
        rv.set(s.into());
    }
}

fn lost_get_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<GpuDeviceLostInfoState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuDeviceLostInfo,
        |s| s.reason.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn lost_get_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<GpuDeviceLostInfoState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuDeviceLostInfo,
        |s| s.message.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn ci_get_messages<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_CI_MESSAGES) {
        if v.is_array() {
            rv.set(v);
            return;
        }
    }
    let arr = v8::Array::new(scope, 0);
    let _ = arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    rv.set(arr.into());
}

fn cm_get_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<GpuCompilationMessageState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuCompilationMessage,
        |s| s.message.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn cm_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<GpuCompilationMessageState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuCompilationMessage,
        |s| s.msg_type.clone(),
    )
    .unwrap_or_else(|| "info".to_string());
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn cm_get_u64(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
    pick: fn(&GpuCompilationMessageState) -> u64,
) {
    let n = WebIdlStore::with_state::<GpuCompilationMessageState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuCompilationMessage,
        pick,
    )
    .unwrap_or(0);
    rv.set(v8::Number::new(scope, n as f64).into());
}

fn cm_get_line_num<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    cm_get_u64(scope, args, rv, |s| s.line_num);
}

fn cm_get_line_pos<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    cm_get_u64(scope, args, rv, |s| s.line_pos);
}

fn cm_get_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    cm_get_u64(scope, args, rv, |s| s.offset);
}

fn cm_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    cm_get_u64(scope, args, rv, |s| s.length);
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuError)
        .getter("message", gpu_error_get_message)
        .finish();
    InterfaceBuilder::new(
        scope,
        InterfaceId::GpuValidationError,
        gpu_validation_error_ctor,
        1,
    )
    .inherit(InterfaceId::GpuError)
    .finish();
    InterfaceBuilder::new(
        scope,
        InterfaceId::GpuOutOfMemoryError,
        gpu_oom_error_ctor,
        1,
    )
    .inherit(InterfaceId::GpuError)
    .finish();
    InterfaceBuilder::new(
        scope,
        InterfaceId::GpuInternalError,
        gpu_internal_error_ctor,
        1,
    )
    .inherit(InterfaceId::GpuError)
    .finish();
    InterfaceBuilder::new(scope, InterfaceId::GpuUncapturedErrorEvent, uee_ctor, 2)
        .inherit(InterfaceId::Event)
        .getter("error", uee_get_error)
        .finish();
    InterfaceBuilder::new(scope, InterfaceId::GpuPipelineError, pipeline_error_ctor, 1)
        .inherit(InterfaceId::DomException)
        .getter("reason", pipeline_error_get_reason)
        .finish();
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuDeviceLostInfo)
        .getter("reason", lost_get_reason)
        .getter("message", lost_get_message)
        .finish();
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuCompilationInfo)
        .getter("messages", ci_get_messages)
        .finish();
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuCompilationMessage)
        .getter("message", cm_get_message)
        .getter("type", cm_get_type)
        .getter("lineNum", cm_get_line_num)
        .getter("linePos", cm_get_line_pos)
        .getter("offset", cm_get_offset)
        .getter("length", cm_get_length)
        .finish();
}
