//! Native V8 WebGPU resource, pipeline, encoder, and query-set interfaces
//! (`InterfaceId 256..=271`, all `[Exposed=(Window,Worker), SecureContext]`):
//! `GPUTexture`, `GPUTextureView`, `GPUSampler`, `GPUBindGroupLayout`,
//! `GPUPipelineLayout`, `GPUBindGroup`, `GPUShaderModule`,
//! `GPUComputePipeline`, `GPURenderPipeline`, `GPUCommandBuffer`,
//! `GPUCommandEncoder`, `GPURenderPassEncoder`, `GPUComputePassEncoder`,
//! `GPURenderBundle`, `GPURenderBundleEncoder`, `GPUQuerySet`.

use super::errors::new_compilation_info;
use super::make_rejected_type_error;
use crate::js_runtime::webidl::builder::{
    get_private, make_resolved_promise, set_private, to_rust_string, try_get_opt_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_LABEL: &str = "__bo_gpu_label__";

pub(super) struct GpuTextureState {
    pub width: u32,
    pub height: u32,
    pub depth_or_array_layers: u32,
    pub mip_level_count: u32,
    pub sample_count: u32,
    pub dimension: String,
    pub format: String,
    pub usage: u32,
    pub texture_binding_view_dimension: Option<String>,
}

pub(super) struct GpuQuerySetState {
    pub query_type: String,
    pub count: u32,
}

struct GpuHandleState;

pub(super) fn set_obj_label(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, label: &str) {
    if !label.is_empty() {
        if let Some(s) = v8_str(scope, label) {
            set_private(scope, obj, PRIV_LABEL, s.into());
        }
    }
}

pub(super) fn new_labeled_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: InterfaceId,
    label: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(scope, id, GpuHandleState)?;
    set_obj_label(scope, obj, label);
    Some(obj)
}

pub(super) fn new_gpu_texture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: GpuTextureState,
    label: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(scope, InterfaceId::GpuTexture, state)?;
    set_obj_label(scope, obj, label);
    Some(obj)
}

pub(super) fn new_gpu_query_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query_type: String,
    count: u32,
    label: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::GpuQuerySet,
        GpuQuerySetState { query_type, count },
    )?;
    set_obj_label(scope, obj, label);
    Some(obj)
}

// ---------------------------------------------------------------------------
// Shared label getter/setter (all GPUObjectBase interfaces)
// ---------------------------------------------------------------------------

pub(super) fn label_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_LABEL) {
        if v.is_string() {
            rv.set(v);
            return;
        }
    }
    if let Some(empty) = v8_str(scope, "") {
        rv.set(empty.into());
    }
}

pub(super) fn label_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(s) = to_rust_string(scope, args.get(0)) {
        if let Some(vs) = v8_str(scope, &s) {
            set_private(scope, args.this(), PRIV_LABEL, vs.into());
        }
    }
}

fn noop_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

// ---------------------------------------------------------------------------
// GPUTexture
// ---------------------------------------------------------------------------

fn tex_u32(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
    pick: fn(&GpuTextureState) -> u32,
) {
    let v = WebIdlStore::with_state::<GpuTextureState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuTexture,
        pick,
    )
    .unwrap_or(0);
    rv.set(v8::Integer::new_from_unsigned(scope, v).into());
}

fn tex_get_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tex_u32(scope, args, rv, |s| s.width);
}

fn tex_get_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tex_u32(scope, args, rv, |s| s.height);
}

fn tex_get_depth<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tex_u32(scope, args, rv, |s| s.depth_or_array_layers);
}

fn tex_get_mip<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tex_u32(scope, args, rv, |s| s.mip_level_count);
}

fn tex_get_samples<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tex_u32(scope, args, rv, |s| s.sample_count);
}

fn tex_get_usage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tex_u32(scope, args, rv, |s| s.usage);
}

fn tex_get_dim<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<GpuTextureState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuTexture,
        |s| s.dimension.clone(),
    )
    .unwrap_or_else(|| "2d".to_string());
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn tex_get_fmt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<GpuTextureState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuTexture,
        |s| s.format.clone(),
    )
    .unwrap_or_else(|| "bgra8unorm".to_string());
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn tex_get_binding_view_dim<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<GpuTextureState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuTexture,
        |s| s.texture_binding_view_dimension.clone(),
    )
    .flatten();
    match val {
        Some(ref s) => {
            if let Some(vs) = v8_str(scope, s) {
                rv.set(vs.into());
            }
        }
        None => rv.set(v8::null(scope).into()),
    }
}

fn read_opt_label(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Result<String, ()> {
    if val.is_undefined() || val.is_null() {
        return Ok(String::new());
    }
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
        Ok(try_get_opt_string(scope, obj, "label")?.unwrap_or_default())
    } else {
        Ok(String::new())
    }
}

fn tex_create_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(label) = read_opt_label(scope, args.get(0)) else {
        return;
    };
    if let Some(view) = new_labeled_handle(scope, InterfaceId::GpuTextureView, &label) {
        rv.set(view.into());
    }
}

// ---------------------------------------------------------------------------
// ShaderModule, Pipelines, CommandEncoder, BundleEncoder, QuerySet
// ---------------------------------------------------------------------------

fn shader_get_compilation_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::GpuShaderModule) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(info) = new_compilation_info(scope) {
        if let Some(p) = make_resolved_promise(scope, info.into()) {
            rv.set(p.into());
        }
    }
}

fn pipeline_get_bgl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(bgl) = new_labeled_handle(scope, InterfaceId::GpuBindGroupLayout, "") {
        rv.set(bgl.into());
    }
}

fn enc_begin_compute_pass<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(label) = read_opt_label(scope, args.get(0)) else {
        return;
    };
    if let Some(p) = new_labeled_handle(scope, InterfaceId::GpuComputePassEncoder, &label) {
        rv.set(p.into());
    }
}

fn enc_begin_render_pass<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(label) = read_opt_label(scope, args.get(0)) else {
        return;
    };
    if let Some(p) = new_labeled_handle(scope, InterfaceId::GpuRenderPassEncoder, &label) {
        rv.set(p.into());
    }
}

fn enc_finish<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(label) = read_opt_label(scope, args.get(0)) else {
        return;
    };
    if let Some(cb) = new_labeled_handle(scope, InterfaceId::GpuCommandBuffer, &label) {
        rv.set(cb.into());
    }
}

fn bundle_enc_finish<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(label) = read_opt_label(scope, args.get(0)) else {
        return;
    };
    if let Some(b) = new_labeled_handle(scope, InterfaceId::GpuRenderBundle, &label) {
        rv.set(b.into());
    }
}

fn qs_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<GpuQuerySetState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuQuerySet,
        |s| s.query_type.clone(),
    )
    .unwrap_or_else(|| "occlusion".to_string());
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn qs_get_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let n = WebIdlStore::with_state::<GpuQuerySetState, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuQuerySet,
        |s| s.count,
    )
    .unwrap_or(0);
    rv.set(v8::Integer::new_from_unsigned(scope, n).into());
}

fn install_label_only(scope: &mut v8::PinScope, id: InterfaceId) {
    InterfaceBuilder::illegal_constructor(scope, id)
        .getter_setter("label", label_get, label_set)
        .finish();
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuTexture)
        .getter("width", tex_get_width)
        .getter("height", tex_get_height)
        .getter("depthOrArrayLayers", tex_get_depth)
        .getter("mipLevelCount", tex_get_mip)
        .getter("sampleCount", tex_get_samples)
        .getter("dimension", tex_get_dim)
        .getter("format", tex_get_fmt)
        .getter("usage", tex_get_usage)
        .getter("textureBindingViewDimension", tex_get_binding_view_dim)
        .getter_setter("label", label_get, label_set)
        .method("createView", tex_create_view, 0)
        .method("destroy", noop_cb, 0)
        .finish();

    for id in [
        InterfaceId::GpuTextureView,
        InterfaceId::GpuSampler,
        InterfaceId::GpuBindGroupLayout,
        InterfaceId::GpuPipelineLayout,
        InterfaceId::GpuBindGroup,
        InterfaceId::GpuCommandBuffer,
        InterfaceId::GpuRenderBundle,
    ] {
        install_label_only(scope, id);
    }

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuShaderModule)
        .getter_setter("label", label_get, label_set)
        .method_unchecked("getCompilationInfo", shader_get_compilation_info, 0)
        .finish();

    for id in [
        InterfaceId::GpuComputePipeline,
        InterfaceId::GpuRenderPipeline,
    ] {
        InterfaceBuilder::illegal_constructor(scope, id)
            .getter_setter("label", label_get, label_set)
            .method("getBindGroupLayout", pipeline_get_bgl, 1)
            .finish();
    }

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuCommandEncoder)
        .getter_setter("label", label_get, label_set)
        .method("beginComputePass", enc_begin_compute_pass, 0)
        .method("beginRenderPass", enc_begin_render_pass, 1)
        .method("clearBuffer", noop_cb, 1)
        .method("copyBufferToBuffer", noop_cb, 2)
        .method("copyBufferToTexture", noop_cb, 3)
        .method("copyTextureToBuffer", noop_cb, 3)
        .method("copyTextureToTexture", noop_cb, 3)
        .method("finish", enc_finish, 0)
        .method("insertDebugMarker", noop_cb, 1)
        .method("popDebugGroup", noop_cb, 0)
        .method("pushDebugGroup", noop_cb, 1)
        .method("resolveQuerySet", noop_cb, 5)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuRenderPassEncoder)
        .getter_setter("label", label_get, label_set)
        .method("beginOcclusionQuery", noop_cb, 1)
        .method("draw", noop_cb, 1)
        .method("drawIndexed", noop_cb, 1)
        .method("drawIndexedIndirect", noop_cb, 2)
        .method("drawIndirect", noop_cb, 2)
        .method("end", noop_cb, 0)
        .method("endOcclusionQuery", noop_cb, 0)
        .method("executeBundles", noop_cb, 1)
        .method("insertDebugMarker", noop_cb, 1)
        .method("popDebugGroup", noop_cb, 0)
        .method("pushDebugGroup", noop_cb, 1)
        .method("setBindGroup", noop_cb, 2)
        .method("setBlendConstant", noop_cb, 1)
        .method("setIndexBuffer", noop_cb, 2)
        .method("setPipeline", noop_cb, 1)
        .method("setScissorRect", noop_cb, 4)
        .method("setStencilReference", noop_cb, 1)
        .method("setVertexBuffer", noop_cb, 2)
        .method("setViewport", noop_cb, 6)
        .method("writeTimestamp", noop_cb, 2)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuComputePassEncoder)
        .getter_setter("label", label_get, label_set)
        .method("dispatchWorkgroups", noop_cb, 1)
        .method("dispatchWorkgroupsIndirect", noop_cb, 2)
        .method("end", noop_cb, 0)
        .method("insertDebugMarker", noop_cb, 1)
        .method("popDebugGroup", noop_cb, 0)
        .method("pushDebugGroup", noop_cb, 1)
        .method("setBindGroup", noop_cb, 2)
        .method("setPipeline", noop_cb, 1)
        .method("writeTimestamp", noop_cb, 2)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuRenderBundleEncoder)
        .getter_setter("label", label_get, label_set)
        .method("draw", noop_cb, 1)
        .method("drawIndexed", noop_cb, 1)
        .method("drawIndexedIndirect", noop_cb, 2)
        .method("drawIndirect", noop_cb, 2)
        .method("finish", bundle_enc_finish, 0)
        .method("insertDebugMarker", noop_cb, 1)
        .method("popDebugGroup", noop_cb, 0)
        .method("pushDebugGroup", noop_cb, 1)
        .method("setBindGroup", noop_cb, 2)
        .method("setIndexBuffer", noop_cb, 2)
        .method("setPipeline", noop_cb, 1)
        .method("setVertexBuffer", noop_cb, 2)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuQuerySet)
        .getter("type", qs_get_type)
        .getter("count", qs_get_count)
        .getter_setter("label", label_get, label_set)
        .method("destroy", noop_cb, 0)
        .finish();
}
