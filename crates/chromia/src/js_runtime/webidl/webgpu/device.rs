//! Native V8 WebGPU `GPUDevice` (`EventTarget`) interface
//! (`[Exposed=(Window,Worker), SecureContext]`).

use super::adapter::{new_supported_features, new_supported_limits};
use super::buffer::{new_gpu_buffer, MAX_GPU_BUFFER_BYTES};
use super::canvas_ctx::new_gpu_queue;
use super::errors::new_device_lost_info;
use super::resources::{
    label_get, label_set, new_gpu_query_set, new_gpu_texture, new_labeled_handle, set_obj_label,
    GpuTextureState,
};
use super::{make_rejected_dom_error, make_rejected_type_error};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, make_resolved_promise, set_private, throw_range_error,
    throw_type_error, try_get_opt_bool, try_get_opt_f64, try_get_opt_string, try_get_opt_u32,
    try_get_prop, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const MAX_ERROR_SCOPES: usize = 1_024;
pub(super) const MAX_GPU_TEX_DIM: u32 = 16_384;

const PRIV_DEV_FEATURES: &str = "__bo_gpu_dev_feat__";
const PRIV_DEV_LIMITS: &str = "__bo_gpu_dev_lim__";
const PRIV_DEV_INFO: &str = "__bo_gpu_dev_info__";
const PRIV_DEV_QUEUE: &str = "__bo_gpu_dev_queue__";
const PRIV_DEV_LOST: &str = "__bo_gpu_dev_lost__";
const PRIV_DEV_LOST_RESOLVER: &str = "__bo_gpu_dev_lost_res__";
const PRIV_DEV_ONUNCAPTURED: &str = "__bo_gpu_dev_onuncap__";

struct GpuDeviceState {
    error_scopes: Vec<String>,
    destroyed: bool,
}

fn capture_resolve_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(holder) = v8::Local::<v8::Array>::try_from(args.data()) {
        let _ = holder.set_index(scope, 0, args.get(0));
    }
}

fn make_resolvable_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(v8::Local<'s, v8::Promise>, v8::Local<'s, v8::Function>)> {
    let global = scope.get_current_context().global(scope);
    let prom_ctor = get_prop(scope, global, "Promise")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let holder = v8::Array::new(scope, 1);
    let exec_fn = v8::Function::builder(capture_resolve_cb)
        .data(holder.into())
        .build(scope)?;
    let prom_obj = prom_ctor.new_instance(scope, &[exec_fn.into()])?;
    let prom = v8::Local::<v8::Promise>::try_from(v8::Local::<v8::Value>::from(prom_obj)).ok()?;
    let resolve_fn = holder
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    Some((prom, resolve_fn))
}

pub(super) fn new_gpu_device<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    label: String,
    adapter_info: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let dev = WebIdlStore::new_instance(
        scope,
        InterfaceId::GpuDevice,
        GpuDeviceState {
            error_scopes: Vec::new(),
            destroyed: false,
        },
    )?;
    set_obj_label(scope, dev, &label);
    let features = new_supported_features(scope)?;
    let limits = new_supported_limits(scope)?;
    let queue = new_gpu_queue(scope)?;
    let (lost_prom, lost_resolve) = make_resolvable_promise(scope)?;

    set_private(scope, dev, PRIV_DEV_FEATURES, features.into());
    set_private(scope, dev, PRIV_DEV_LIMITS, limits.into());
    set_private(scope, dev, PRIV_DEV_INFO, adapter_info.into());
    set_private(scope, dev, PRIV_DEV_QUEUE, queue.into());
    set_private(scope, dev, PRIV_DEV_LOST, lost_prom.into());
    set_private(scope, dev, PRIV_DEV_LOST_RESOLVER, lost_resolve.into());
    Some(dev)
}

// ---------------------------------------------------------------------------
// GPUDevice getters & setters
// ---------------------------------------------------------------------------

fn dev_priv_getter(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
    key: &str,
) {
    if let Some(v) = get_private(scope, args.this(), key) {
        if !v.is_undefined() {
            rv.set(v);
        }
    }
}

fn dev_get_features<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_priv_getter(scope, args, rv, PRIV_DEV_FEATURES);
}

fn dev_get_limits<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_priv_getter(scope, args, rv, PRIV_DEV_LIMITS);
}

fn dev_get_adapter_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_priv_getter(scope, args, rv, PRIV_DEV_INFO);
}

fn dev_get_queue<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_priv_getter(scope, args, rv, PRIV_DEV_QUEUE);
}

fn dev_get_lost<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_priv_getter(scope, args, rv, PRIV_DEV_LOST);
}

fn dev_get_onuncapturederror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_DEV_ONUNCAPTURED) {
        if v.is_function() {
            rv.set(v);
            return;
        }
    }
    rv.set(v8::null(scope).into());
}

fn dev_set_onuncapturederror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let v = args.get(0);
    if v.is_function() {
        set_private(scope, args.this(), PRIV_DEV_ONUNCAPTURED, v);
    } else {
        delete_private(scope, args.this(), PRIV_DEV_ONUNCAPTURED);
    }
}

// ---------------------------------------------------------------------------
// GPUDevice methods
// ---------------------------------------------------------------------------

fn read_desc_label(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Result<String, ()> {
    if val.is_undefined() || val.is_null() {
        return Ok(String::new());
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return Ok(String::new());
    };
    Ok(try_get_opt_string(scope, obj, "label")?.unwrap_or_default())
}

fn dev_create_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(dict) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'createBuffer' on 'GPUDevice': parameter 1 is not of type 'GPUBufferDescriptor'.",
        );
        return;
    };
    let Ok(size_f) = try_get_opt_f64(scope, dict, "size") else {
        return;
    };
    let Some(size_f) = size_f else {
        throw_type_error(
            scope,
            "Failed to execute 'createBuffer' on 'GPUDevice': Required member 'size' is undefined.",
        );
        return;
    };
    let size = if size_f.is_finite() && size_f >= 0.0 {
        size_f as u64
    } else {
        throw_range_error(scope, "GPUBuffer size is invalid");
        return;
    };
    let Ok(usage_opt) = try_get_opt_u32(scope, dict, "usage") else {
        return;
    };
    let Some(usage) = usage_opt else {
        throw_type_error(
            scope,
            "Failed to execute 'createBuffer' on 'GPUDevice': Required member 'usage' is undefined.",
        );
        return;
    };
    let Ok(mapped_opt) = try_get_opt_bool(scope, dict, "mappedAtCreation") else {
        return;
    };
    let Ok(label_opt) = try_get_opt_string(scope, dict, "label") else {
        return;
    };
    let mapped = mapped_opt.unwrap_or(false);
    if mapped && (size as usize) > MAX_GPU_BUFFER_BYTES {
        throw_range_error(scope, "GPUBuffer size exceeds 64 MiB limit");
        return;
    }
    if let Some(buf) = new_gpu_buffer(scope, size, usage, mapped, &label_opt.unwrap_or_default()) {
        rv.set(buf.into());
    }
}

fn parse_extent_3d(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Result<(u32, u32, u32), ()> {
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(val) {
        let len = arr.length();
        let mut dims = [1u32; 3];
        for (i, slot) in dims.iter_mut().enumerate() {
            if (i as u32) < len {
                let elem = arr.get_index(scope, i as u32).ok_or(())?;
                if !elem.is_undefined() {
                    *slot = elem.uint32_value(scope).ok_or(())?;
                }
            }
        }
        return Ok((
            dims[0].clamp(1, MAX_GPU_TEX_DIM),
            dims[1].clamp(1, MAX_GPU_TEX_DIM),
            dims[2].clamp(1, 2048),
        ));
    }
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
        let w = try_get_opt_u32(scope, obj, "width")?.unwrap_or(1);
        let h = try_get_opt_u32(scope, obj, "height")?.unwrap_or(1);
        let d = try_get_opt_u32(scope, obj, "depthOrArrayLayers")?.unwrap_or(1);
        return Ok((
            w.clamp(1, MAX_GPU_TEX_DIM),
            h.clamp(1, MAX_GPU_TEX_DIM),
            d.clamp(1, 2048),
        ));
    }
    Ok((1, 1, 1))
}

fn dev_create_texture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(dict) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'createTexture' on 'GPUDevice': parameter 1 is not of type 'GPUTextureDescriptor'.",
        );
        return;
    };
    let Ok(size_val) = try_get_prop(scope, dict, "size") else {
        return;
    };
    let Ok((width, height, depth)) = parse_extent_3d(scope, size_val) else {
        return;
    };
    let Ok(format_opt) = try_get_opt_string(scope, dict, "format") else {
        return;
    };
    let Ok(usage_opt) = try_get_opt_u32(scope, dict, "usage") else {
        return;
    };
    let Ok(mip) = try_get_opt_u32(scope, dict, "mipLevelCount") else {
        return;
    };
    let Ok(samples) = try_get_opt_u32(scope, dict, "sampleCount") else {
        return;
    };
    let Ok(dim) = try_get_opt_string(scope, dict, "dimension") else {
        return;
    };
    let Ok(label) = try_get_opt_string(scope, dict, "label") else {
        return;
    };
    let state = GpuTextureState {
        width,
        height,
        depth_or_array_layers: depth,
        mip_level_count: mip.unwrap_or(1).max(1),
        sample_count: samples.unwrap_or(1).max(1),
        dimension: dim.unwrap_or_else(|| "2d".to_string()),
        format: format_opt.unwrap_or_else(|| "rgba8unorm".to_string()),
        usage: usage_opt.unwrap_or(0),
        texture_binding_view_dimension: None,
    };
    if let Some(tex) = new_gpu_texture(scope, state, &label.unwrap_or_default()) {
        rv.set(tex.into());
    }
}

fn dev_create_query_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(dict) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'createQuerySet' on 'GPUDevice': parameter 1 is not of type 'GPUQuerySetDescriptor'.",
        );
        return;
    };
    let Ok(qtype) = try_get_opt_string(scope, dict, "type") else {
        return;
    };
    let Ok(count) = try_get_opt_u32(scope, dict, "count") else {
        return;
    };
    let Ok(label) = try_get_opt_string(scope, dict, "label") else {
        return;
    };
    if let Some(qs) = new_gpu_query_set(
        scope,
        qtype.unwrap_or_else(|| "occlusion".to_string()),
        count.unwrap_or(0).min(4096),
        &label.unwrap_or_default(),
    ) {
        rv.set(qs.into());
    }
}

fn dev_create_handle_cb(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
    id: InterfaceId,
) {
    let Ok(label) = read_desc_label(scope, args.get(0)) else {
        return;
    };
    if let Some(obj) = new_labeled_handle(scope, id, &label) {
        rv.set(obj.into());
    }
}

fn dev_create_bind_group<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_create_handle_cb(scope, args, rv, InterfaceId::GpuBindGroup);
}

fn dev_create_bind_group_layout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_create_handle_cb(scope, args, rv, InterfaceId::GpuBindGroupLayout);
}

fn dev_create_command_encoder<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_create_handle_cb(scope, args, rv, InterfaceId::GpuCommandEncoder);
}

fn dev_create_compute_pipeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_create_handle_cb(scope, args, rv, InterfaceId::GpuComputePipeline);
}

fn dev_create_pipeline_layout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_create_handle_cb(scope, args, rv, InterfaceId::GpuPipelineLayout);
}

fn dev_create_render_bundle_encoder<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_create_handle_cb(scope, args, rv, InterfaceId::GpuRenderBundleEncoder);
}

fn dev_create_render_pipeline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_create_handle_cb(scope, args, rv, InterfaceId::GpuRenderPipeline);
}

fn dev_create_sampler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_create_handle_cb(scope, args, rv, InterfaceId::GpuSampler);
}

fn dev_create_shader_module<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_create_handle_cb(scope, args, rv, InterfaceId::GpuShaderModule);
}

fn dev_create_pipeline_async(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
    id: InterfaceId,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::GpuDevice) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let label = {
        v8::tc_scope!(let tc, scope);
        match read_desc_label(tc, args.get(0)) {
            Ok(l) => l,
            Err(()) => {
                let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                if let Some(p) = super::make_rejected_with(tc, exc) {
                    rv.set(p.into());
                }
                return;
            }
        }
    };
    if let Some(obj) = new_labeled_handle(scope, id, &label) {
        if let Some(p) = make_resolved_promise(scope, obj.into()) {
            rv.set(p.into());
        }
    }
}

fn dev_create_compute_pipeline_async<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_create_pipeline_async(scope, args, rv, InterfaceId::GpuComputePipeline);
}

fn dev_create_render_pipeline_async<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    dev_create_pipeline_async(scope, args, rv, InterfaceId::GpuRenderPipeline);
}

fn dev_import_external_texture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(
        scope,
        "Failed to execute 'importExternalTexture' on 'GPUDevice': External video textures are not supported.",
    );
}

fn dev_destroy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let already = WebIdlStore::with_state_mut::<GpuDeviceState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuDevice,
        |s| {
            let prev = s.destroyed;
            s.destroyed = true;
            prev
        },
    )
    .unwrap_or(true);
    if !already {
        if let Some(res_val) = get_private(scope, args.this(), PRIV_DEV_LOST_RESOLVER) {
            if let Ok(resolve_fn) = v8::Local::<v8::Function>::try_from(res_val) {
                if let Some(info) =
                    new_device_lost_info(scope, "destroyed", "Device was destroyed.")
                {
                    let undef = v8::undefined(scope);
                    let _ = resolve_fn.call(scope, undef.into(), &[info.into()]);
                }
            }
        }
        delete_private(scope, args.this(), PRIV_DEV_LOST_RESOLVER);
    }
}

fn dev_push_error_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(filter) = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
    else {
        return;
    };
    if !matches!(filter.as_str(), "validation" | "out-of-memory" | "internal") {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'pushErrorScope' on 'GPUDevice': The provided value '{filter}' is not a valid enum value of type GPUErrorFilter."
            ),
        );
        return;
    }
    let _ = WebIdlStore::with_state_mut::<GpuDeviceState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuDevice,
        |s| {
            if s.error_scopes.len() < MAX_ERROR_SCOPES {
                s.error_scopes.push(filter);
            }
        },
    );
}

fn dev_pop_error_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::GpuDevice) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let popped = WebIdlStore::with_state_mut::<GpuDeviceState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuDevice,
        |s| s.error_scopes.pop(),
    )
    .flatten();
    if popped.is_none() {
        if let Some(p) = make_rejected_dom_error(
            scope,
            "No error scopes to pop on GPUDevice.",
            "OperationError",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let null_v = v8::null(scope);
    if let Some(p) = make_resolved_promise(scope, null_v.into()) {
        rv.set(p.into());
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuDevice)
        .inherit(InterfaceId::EventTarget)
        .getter("features", dev_get_features)
        .getter("limits", dev_get_limits)
        .getter("adapterInfo", dev_get_adapter_info)
        .getter("lost", dev_get_lost)
        .getter("queue", dev_get_queue)
        .getter_setter(
            "onuncapturederror",
            dev_get_onuncapturederror,
            dev_set_onuncapturederror,
        )
        .getter_setter("label", label_get, label_set)
        .method("createBindGroup", dev_create_bind_group, 1)
        .method("createBindGroupLayout", dev_create_bind_group_layout, 1)
        .method("createBuffer", dev_create_buffer, 1)
        .method("createCommandEncoder", dev_create_command_encoder, 0)
        .method("createComputePipeline", dev_create_compute_pipeline, 1)
        .method_unchecked(
            "createComputePipelineAsync",
            dev_create_compute_pipeline_async,
            1,
        )
        .method("createPipelineLayout", dev_create_pipeline_layout, 1)
        .method("createQuerySet", dev_create_query_set, 1)
        .method(
            "createRenderBundleEncoder",
            dev_create_render_bundle_encoder,
            1,
        )
        .method("createRenderPipeline", dev_create_render_pipeline, 1)
        .method_unchecked(
            "createRenderPipelineAsync",
            dev_create_render_pipeline_async,
            1,
        )
        .method("createSampler", dev_create_sampler, 0)
        .method("createShaderModule", dev_create_shader_module, 1)
        .method("createTexture", dev_create_texture, 1)
        .method("destroy", dev_destroy, 0)
        .method("importExternalTexture", dev_import_external_texture, 1)
        .method_unchecked("popErrorScope", dev_pop_error_scope, 0)
        .method("pushErrorScope", dev_push_error_scope, 1)
        .finish();
}
