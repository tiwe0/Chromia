//! Native V8 WebGPU `GPUQueue` and `GPUCanvasContext` interfaces
//! (`[Exposed=(Window,Worker), SecureContext]`).

use super::device::MAX_GPU_TEX_DIM;
use super::make_rejected_type_error;
use super::resources::{label_get, label_set, new_gpu_texture, GpuTextureState};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_resolved_promise, set_private, throw_dom_exception,
    throw_type_error, try_get_opt_string, try_get_opt_u32, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::canvas::canvas_dimensions;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_CTX_CANVAS: &str = "__bo_gpu_ctx_canvas__";
const PRIV_CTX_DEVICE: &str = "__bo_gpu_ctx_device__";

struct GpuQueueState;

#[derive(Clone)]
struct GpuCanvasConfig {
    format: String,
    usage: u32,
    color_space: String,
    tone_mapping_mode: String,
    alpha_mode: String,
}

struct GpuCanvasContextState {
    config: Option<GpuCanvasConfig>,
}

pub(super) fn new_gpu_queue<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::GpuQueue, GpuQueueState)
}

pub(super) fn create_gpu_canvas_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas_obj: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let ctx = WebIdlStore::new_instance(
        scope,
        InterfaceId::GpuCanvasContext,
        GpuCanvasContextState { config: None },
    )?;
    set_private(scope, ctx, PRIV_CTX_CANVAS, canvas_obj.into());
    Some(ctx)
}

// ---------------------------------------------------------------------------
// GPUQueue
// ---------------------------------------------------------------------------

fn queue_noop<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn queue_on_submitted_work_done<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::GpuQueue) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

// ---------------------------------------------------------------------------
// GPUCanvasContext
// ---------------------------------------------------------------------------

fn ctx_get_canvas<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_CTX_CANVAS) {
        if !v.is_undefined() {
            rv.set(v);
        }
    }
}

fn ctx_configure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(dict) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'configure' on 'GPUCanvasContext': parameter 1 is not of type 'GPUCanvasConfiguration'.",
        );
        return;
    };
    let Ok(dev_val) = try_get_prop(scope, dict, "device") else {
        return;
    };
    if !WebIdlStore::is_instance(scope, dev_val, InterfaceId::GpuDevice) {
        throw_type_error(
            scope,
            "Failed to execute 'configure' on 'GPUCanvasContext': Failed to read the 'device' property from 'GPUCanvasConfiguration': Failed to convert value to 'GPUDevice'.",
        );
        return;
    }
    let Ok(format_opt) = try_get_opt_string(scope, dict, "format") else {
        return;
    };
    let Some(format) = format_opt else {
        throw_type_error(
            scope,
            "Failed to execute 'configure' on 'GPUCanvasContext': Required member 'format' is undefined.",
        );
        return;
    };
    let Ok(usage) = try_get_opt_u32(scope, dict, "usage") else {
        return;
    };
    let Ok(color_space) = try_get_opt_string(scope, dict, "colorSpace") else {
        return;
    };
    let Ok(alpha_mode) = try_get_opt_string(scope, dict, "alphaMode") else {
        return;
    };
    let cfg = GpuCanvasConfig {
        format,
        usage: usage.unwrap_or(0x10),
        color_space: color_space.unwrap_or_else(|| "srgb".to_string()),
        tone_mapping_mode: "standard".to_string(),
        alpha_mode: alpha_mode.unwrap_or_else(|| "opaque".to_string()),
    };
    let _ = WebIdlStore::with_state_mut::<GpuCanvasContextState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuCanvasContext,
        |s| s.config = Some(cfg),
    );
    set_private(scope, args.this(), PRIV_CTX_DEVICE, dev_val);
}

fn ctx_get_configuration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let cfg = WebIdlStore::with_state::<GpuCanvasContextState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuCanvasContext,
        |s| s.config.clone(),
    )
    .flatten();
    let Some(cfg) = cfg else {
        rv.set(v8::null(scope).into());
        return;
    };
    let out = v8::Object::new(scope);
    if let Some(dev) = get_private(scope, args.this(), PRIV_CTX_DEVICE) {
        if let Some(k) = v8_str(scope, "device") {
            let _ = out.set(scope, k.into(), dev);
        }
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "format"), v8_str(scope, &cfg.format)) {
        let _ = out.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "usage") {
        let v = v8::Integer::new_from_unsigned(scope, cfg.usage);
        let _ = out.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "viewFormats") {
        let empty = v8::Array::new(scope, 0);
        let _ = out.set(scope, k.into(), empty.into());
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "colorSpace"), v8_str(scope, &cfg.color_space)) {
        let _ = out.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "toneMapping") {
        let tm = v8::Object::new(scope);
        if let (Some(mk), Some(mv)) = (v8_str(scope, "mode"), v8_str(scope, &cfg.tone_mapping_mode))
        {
            let _ = tm.set(scope, mk.into(), mv.into());
        }
        let _ = out.set(scope, k.into(), tm.into());
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "alphaMode"), v8_str(scope, &cfg.alpha_mode)) {
        let _ = out.set(scope, k.into(), v.into());
    }
    rv.set(out.into());
}

fn ctx_get_current_texture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let cfg = WebIdlStore::with_state::<GpuCanvasContextState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuCanvasContext,
        |s| s.config.clone(),
    )
    .flatten();
    let Some(cfg) = cfg else {
        throw_dom_exception(
            scope,
            "GPUCanvasContext is not configured.",
            "InvalidStateError",
        );
        return;
    };
    let (w, h) = get_private(scope, args.this(), PRIV_CTX_CANVAS)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .map(|c| canvas_dimensions(scope, c))
        .unwrap_or((300, 150));
    let tex_state = GpuTextureState {
        width: w.clamp(1, MAX_GPU_TEX_DIM),
        height: h.clamp(1, MAX_GPU_TEX_DIM),
        depth_or_array_layers: 1,
        mip_level_count: 1,
        sample_count: 1,
        dimension: "2d".to_string(),
        format: cfg.format,
        usage: cfg.usage,
        texture_binding_view_dimension: None,
    };
    if let Some(tex) = new_gpu_texture(scope, tex_state, "") {
        rv.set(tex.into());
    }
}

fn ctx_unconfigure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let _ = WebIdlStore::with_state_mut::<GpuCanvasContextState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuCanvasContext,
        |s| s.config = None,
    );
    delete_private(scope, args.this(), PRIV_CTX_DEVICE);
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuQueue)
        .getter_setter("label", label_get, label_set)
        .method("copyExternalImageToTexture", queue_noop, 3)
        .method_unchecked("onSubmittedWorkDone", queue_on_submitted_work_done, 0)
        .method("submit", queue_noop, 1)
        .method("writeBuffer", queue_noop, 3)
        .method("writeTexture", queue_noop, 4)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuCanvasContext)
        .getter("canvas", ctx_get_canvas)
        .method("configure", ctx_configure, 1)
        .method("getConfiguration", ctx_get_configuration, 0)
        .method("getCurrentTexture", ctx_get_current_texture, 0)
        .method("unconfigure", ctx_unconfigure, 0)
        .finish();
}
