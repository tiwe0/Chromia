//! Native V8 WebGPU entry-point & adapter interfaces:
//! - `GPU` (`navigator.gpu`), `GPUAdapter`, `GPUAdapterInfo`
//! - `GPUSupportedLimits` (all 35 Chrome 148 bucketed prototype getters)
//! - `GPUSupportedFeatures` & `WGSLLanguageFeatures` (`readonly setlike<DOMString>`)

use super::device::new_gpu_device;
use super::{make_rejected_type_error, profile_gpu_info, profile_preferred_canvas_format};
use crate::js_runtime::webidl::builder::{
    get_private, make_array_iterator, make_resolved_promise, set_private,
    set_symbol_iterator_alias, throw_type_error, to_rust_string, try_get_opt_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_GPU_WGSL: &str = "__bo_gpu_wgsl__";
const PRIV_ADAPTER_FEATURES: &str = "__bo_gpu_ad_feat__";
const PRIV_ADAPTER_LIMITS: &str = "__bo_gpu_ad_lim__";
const PRIV_ADAPTER_INFO: &str = "__bo_gpu_ad_info__";

/// Chrome 148 standard bucketed WebGPU limits (35 properties).
const LIMIT_SPECS: &[(&str, f64)] = &[
    ("maxTextureDimension1D", 16384.0),
    ("maxTextureDimension2D", 16384.0),
    ("maxTextureDimension3D", 2048.0),
    ("maxTextureArrayLayers", 2048.0),
    ("maxBindGroups", 4.0),
    ("maxBindGroupsPlusVertexBuffers", 24.0),
    ("maxBindingsPerBindGroup", 1000.0),
    ("maxDynamicUniformBuffersPerPipelineLayout", 8.0),
    ("maxDynamicStorageBuffersPerPipelineLayout", 8.0),
    ("maxSampledTexturesPerShaderStage", 16.0),
    ("maxSamplersPerShaderStage", 16.0),
    ("maxStorageBuffersPerShaderStage", 10.0),
    ("maxStorageTexturesPerShaderStage", 8.0),
    ("maxUniformBuffersPerShaderStage", 12.0),
    ("maxUniformBufferBindingSize", 65536.0),
    ("maxStorageBufferBindingSize", 134217728.0),
    ("minUniformBufferOffsetAlignment", 256.0),
    ("minStorageBufferOffsetAlignment", 256.0),
    ("maxVertexBuffers", 8.0),
    ("maxBufferSize", 268435456.0),
    ("maxVertexAttributes", 30.0),
    ("maxVertexBufferArrayStride", 2048.0),
    ("maxInterStageShaderVariables", 16.0),
    ("maxColorAttachments", 8.0),
    ("maxColorAttachmentBytesPerSample", 32.0),
    ("maxComputeWorkgroupStorageSize", 32768.0),
    ("maxComputeInvocationsPerWorkgroup", 1024.0),
    ("maxComputeWorkgroupSizeX", 1024.0),
    ("maxComputeWorkgroupSizeY", 1024.0),
    ("maxComputeWorkgroupSizeZ", 64.0),
    ("maxComputeWorkgroupsPerDimension", 65535.0),
    ("maxStorageBuffersInFragmentStage", 8.0),
    ("maxStorageTexturesInFragmentStage", 4.0),
    ("maxStorageBuffersInVertexStage", 8.0),
    ("maxStorageTexturesInVertexStage", 4.0),
];

const DEFAULT_ADAPTER_FEATURES: &[&str] = &[
    "depth-clip-control",
    "depth32float-stencil8",
    "texture-compression-bc",
    "texture-compression-etc2",
    "texture-compression-astc",
    "timestamp-query",
    "indirect-first-instance",
    "shader-f16",
    "rg11b10ufloat-renderable",
    "bgra8unorm-storage",
    "float32-filterable",
];

const DEFAULT_WGSL_FEATURES: &[&str] = &[
    "packed_4x8_integer_dot_product",
    "subgroup_uniformity",
    "linear_indexing",
    "subgroup_id",
    "readonly_and_readwrite_storage_textures",
    "unrestricted_pointer_parameters",
    "pointer_composite_access",
    "texture_and_sampler_let",
    "uniform_buffer_standard_layout",
];

struct GpuState;
struct GpuAdapterState;
struct GpuLimitsState;

#[derive(Clone)]
pub(super) struct AdapterInfoData {
    pub vendor: String,
    pub architecture: String,
    pub device: String,
    pub description: String,
    pub subgroup_min_size: u32,
    pub subgroup_max_size: u32,
    pub is_fallback: bool,
}

struct FeatureSetState {
    items: Vec<String>,
}

pub(super) fn new_gpu_singleton<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let gpu = WebIdlStore::new_instance(scope, InterfaceId::Gpu, GpuState)?;
    let wgsl = new_wgsl_language_features(scope)?;
    set_private(scope, gpu, PRIV_GPU_WGSL, wgsl.into());
    Some(gpu)
}

pub(super) fn new_supported_limits<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::GpuSupportedLimits, GpuLimitsState)
}

pub(super) fn new_supported_features<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::GpuSupportedFeatures,
        FeatureSetState {
            items: DEFAULT_ADAPTER_FEATURES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        },
    )
}

fn new_wgsl_language_features<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::WgslLanguageFeatures,
        FeatureSetState {
            items: DEFAULT_WGSL_FEATURES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        },
    )
}

pub(super) fn new_adapter_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: AdapterInfoData,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::GpuAdapterInfo, data)
}

fn new_gpu_adapter<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let adapter = WebIdlStore::new_instance(scope, InterfaceId::GpuAdapter, GpuAdapterState)?;
    let features = new_supported_features(scope)?;
    let limits = new_supported_limits(scope)?;
    let info = new_adapter_info(scope, profile_gpu_info(scope))?;
    set_private(scope, adapter, PRIV_ADAPTER_FEATURES, features.into());
    set_private(scope, adapter, PRIV_ADAPTER_LIMITS, limits.into());
    set_private(scope, adapter, PRIV_ADAPTER_INFO, info.into());
    Some(adapter)
}

// ---------------------------------------------------------------------------
// GPU.prototype
// ---------------------------------------------------------------------------

fn gpu_get_wgsl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_GPU_WGSL) {
        if WebIdlStore::is_instance(scope, v, InterfaceId::WgslLanguageFeatures) {
            rv.set(v);
            return;
        }
    }
    if let Some(wgsl) = new_wgsl_language_features(scope) {
        set_private(scope, args.this(), PRIV_GPU_WGSL, wgsl.into());
        rv.set(wgsl.into());
    }
}

fn gpu_get_preferred_format<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let fmt = profile_preferred_canvas_format(scope);
    if let Some(s) = v8_str(scope, fmt) {
        rv.set(s.into());
    }
}

fn gpu_request_adapter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Gpu) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    // Validate optional GPURequestAdapterOptions dictionary if provided.
    let opt = args.get(0);
    if !opt.is_undefined() && !opt.is_null() {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(opt) else {
            if let Some(p) = make_rejected_type_error(
                scope,
                "Failed to execute 'requestAdapter' on 'GPU': The provided value is not of type 'GPURequestAdapterOptions'.",
            ) {
                rv.set(p.into());
            }
            return;
        };
        v8::tc_scope!(let tc, scope);
        if let Ok(Some(pref)) = try_get_opt_string(tc, obj, "powerPreference") {
            if pref != "low-power" && pref != "high-performance" {
                if let Some(p) = make_rejected_type_error(
                    tc,
                    &format!(
                        "Failed to execute 'requestAdapter' on 'GPU': The provided value '{pref}' is not a valid enum value of type GPUPowerPreference."
                    ),
                ) {
                    rv.set(p.into());
                }
                return;
            }
        } else if let Some(exc) = tc.exception() {
            if let Some(p) = super::make_rejected_with(tc, exc) {
                rv.set(p.into());
            }
            return;
        }
    }
    let val: v8::Local<v8::Value> = new_gpu_adapter(scope)
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into());
    if let Some(p) = make_resolved_promise(scope, val) {
        rv.set(p.into());
    }
}

// ---------------------------------------------------------------------------
// GPUAdapter.prototype
// ---------------------------------------------------------------------------

fn adapter_get_features<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_ADAPTER_FEATURES) {
        if !v.is_undefined() {
            rv.set(v);
        }
    }
}

fn adapter_get_limits<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_ADAPTER_LIMITS) {
        if !v.is_undefined() {
            rv.set(v);
        }
    }
}

fn adapter_get_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_ADAPTER_INFO) {
        if !v.is_undefined() {
            rv.set(v);
        }
    }
}

fn adapter_request_device<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::GpuAdapter) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let label = {
        let opt = args.get(0);
        if opt.is_undefined() || opt.is_null() {
            String::new()
        } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(opt) {
            v8::tc_scope!(let tc, scope);
            match try_get_opt_string(tc, obj, "label") {
                Ok(s) => s.unwrap_or_default(),
                Err(()) => {
                    let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    if let Some(p) = super::make_rejected_with(tc, exc) {
                        rv.set(p.into());
                    }
                    return;
                }
            }
        } else {
            if let Some(p) = make_rejected_type_error(
                scope,
                "Failed to execute 'requestDevice' on 'GPUAdapter': The provided value is not of type 'GPUDeviceDescriptor'.",
            ) {
                rv.set(p.into());
            }
            return;
        }
    };
    let info_obj = get_private(scope, args.this(), PRIV_ADAPTER_INFO)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .or_else(|| new_adapter_info(scope, profile_gpu_info(scope)));
    let Some(info_obj) = info_obj else {
        return;
    };
    let Some(device) = new_gpu_device(scope, label, info_obj) else {
        return;
    };
    if let Some(p) = make_resolved_promise(scope, device.into()) {
        rv.set(p.into());
    }
}

// ---------------------------------------------------------------------------
// GPUAdapterInfo.prototype
// ---------------------------------------------------------------------------

fn info_str_getter(
    scope: &mut v8::PinScope,
    args: v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
    pick: fn(&AdapterInfoData) -> &str,
) {
    let s = WebIdlStore::with_state::<AdapterInfoData, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuAdapterInfo,
        |d| pick(d).to_string(),
    )
    .unwrap_or_default();
    if let Some(vs) = v8_str(scope, &s) {
        rv.set(vs.into());
    }
}

fn info_get_vendor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    info_str_getter(scope, args, rv, |d| &d.vendor);
}

fn info_get_arch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    info_str_getter(scope, args, rv, |d| &d.architecture);
}

fn info_get_device<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    info_str_getter(scope, args, rv, |d| &d.device);
}

fn info_get_desc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    info_str_getter(scope, args, rv, |d| &d.description);
}

fn info_get_sg_min<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let n = WebIdlStore::with_state::<AdapterInfoData, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuAdapterInfo,
        |d| d.subgroup_min_size,
    )
    .unwrap_or(4);
    rv.set(v8::Integer::new_from_unsigned(scope, n).into());
}

fn info_get_sg_max<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let n = WebIdlStore::with_state::<AdapterInfoData, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuAdapterInfo,
        |d| d.subgroup_max_size,
    )
    .unwrap_or(64);
    rv.set(v8::Integer::new_from_unsigned(scope, n).into());
}

fn info_get_is_fallback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let b = WebIdlStore::with_state::<AdapterInfoData, _>(
        scope,
        args.this().into(),
        InterfaceId::GpuAdapterInfo,
        |d| d.is_fallback,
    )
    .unwrap_or(false);
    rv.set(v8::Boolean::new(scope, b).into());
}

// ---------------------------------------------------------------------------
// GPUSupportedLimits.prototype (35 bucketed getters via callback data)
// ---------------------------------------------------------------------------

fn limit_getter_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(args.data());
}

fn limits_illegal_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(scope, "Illegal constructor");
}

fn install_supported_limits(scope: &mut v8::PinScope) {
    WebIdlStore::ensure(scope);
    let tmpl = v8::FunctionTemplate::builder(limits_illegal_ctor)
        .length(0)
        .build(scope);
    if let Some(name) = v8_str(scope, "GPUSupportedLimits") {
        tmpl.set_class_name(name);
        let tag_sym = v8::Symbol::get_to_string_tag(scope);
        tmpl.prototype_template(scope).set_with_attr(
            tag_sym.into(),
            name.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    tmpl.read_only_prototype();
    tmpl.instance_template(scope)
        .set_internal_field_count(crate::js_runtime::webidl::store::INTERNAL_FIELD_COUNT);
    let sig = v8::Signature::new(scope, tmpl);
    let proto = tmpl.prototype_template(scope);
    for &(prop, val) in LIMIT_SPECS {
        let num = v8::Number::new(scope, val);
        let getter = v8::FunctionTemplate::builder(limit_getter_cb)
            .length(0)
            .data(num.into())
            .signature(sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope);
        if let Some(gname) = v8_str(scope, &format!("get {prop}")) {
            getter.set_class_name(gname);
        }
        if let Some(k) = v8_str(scope, prop) {
            proto.set_accessor_property(k.into(), Some(getter), None, v8::PropertyAttribute::NONE);
        }
    }
    WebIdlStore::register_template(scope, InterfaceId::GpuSupportedLimits, tmpl);
    let _ = crate::js_runtime::webidl::builder::install_template_on_global(
        scope,
        InterfaceId::GpuSupportedLimits,
    );
}

// ---------------------------------------------------------------------------
// GPUSupportedFeatures & WGSLLanguageFeatures (readonly setlike<DOMString>)
// ---------------------------------------------------------------------------

fn feature_items(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<Vec<String>> {
    WebIdlStore::with_state::<FeatureSetState, _>(
        scope,
        val,
        InterfaceId::GpuSupportedFeatures,
        |s| s.items.clone(),
    )
    .or_else(|| {
        WebIdlStore::with_state::<FeatureSetState, _>(
            scope,
            val,
            InterfaceId::WgslLanguageFeatures,
            |s| s.items.clone(),
        )
    })
}

fn feat_get_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let len = feature_items(scope, args.this().into())
        .map(|v| v.len())
        .unwrap_or(0);
    rv.set(v8::Integer::new_from_unsigned(scope, len as u32).into());
}

fn feat_has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(needle) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let found =
        feature_items(scope, args.this().into()).is_some_and(|v| v.iter().any(|s| s == &needle));
    rv.set(v8::Boolean::new(scope, found).into());
}

fn feat_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let items = feature_items(scope, args.this().into()).unwrap_or_default();
    let vals: Vec<v8::Local<v8::Value>> = items
        .iter()
        .filter_map(|s| v8_str(scope, s).map(Into::into))
        .collect();
    if let Some(iter) = make_array_iterator(scope, &vals) {
        rv.set(iter);
    }
}

fn feat_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let items = feature_items(scope, args.this().into()).unwrap_or_default();
    let pairs: Vec<v8::Local<v8::Value>> = items
        .iter()
        .filter_map(|s| {
            let vs = v8_str(scope, s)?;
            let pair = v8::Array::new(scope, 2);
            let _ = pair.set_index(scope, 0, vs.into());
            let _ = pair.set_index(scope, 1, vs.into());
            Some(pair.into())
        })
        .collect();
    if let Some(iter) = make_array_iterator(scope, &pairs) {
        rv.set(iter);
    }
}

fn feat_for_each<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        throw_type_error(scope, "forEach callback is not a function");
        return;
    };
    let this_arg = args.get(1);
    let items = feature_items(scope, args.this().into()).unwrap_or_default();
    let this_obj: v8::Local<v8::Value> = args.this().into();
    for item in items {
        let Some(vs) = v8_str(scope, &item) else {
            continue;
        };
        if cb
            .call(scope, this_arg, &[vs.into(), vs.into(), this_obj])
            .is_none()
        {
            return;
        }
    }
}

fn install_setlike(scope: &mut v8::PinScope, id: InterfaceId) {
    InterfaceBuilder::illegal_constructor(scope, id)
        .getter("size", feat_get_size)
        .method("entries", feat_entries, 0)
        .method("forEach", feat_for_each, 1)
        .method("has", feat_has, 1)
        .method("keys", feat_values, 0)
        .method("values", feat_values, 0)
        .finish();
}

pub(super) fn wire_setlike_iterators(scope: &mut v8::PinScope) {
    set_symbol_iterator_alias(scope, InterfaceId::GpuSupportedFeatures, "values");
    set_symbol_iterator_alias(scope, InterfaceId::WgslLanguageFeatures, "values");
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Gpu)
        .getter("wgslLanguageFeatures", gpu_get_wgsl)
        .method("getPreferredCanvasFormat", gpu_get_preferred_format, 0)
        .method_unchecked("requestAdapter", gpu_request_adapter, 0)
        .finish();
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuAdapter)
        .getter("features", adapter_get_features)
        .getter("limits", adapter_get_limits)
        .getter("info", adapter_get_info)
        .method_unchecked("requestDevice", adapter_request_device, 0)
        .finish();
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GpuAdapterInfo)
        .getter("vendor", info_get_vendor)
        .getter("architecture", info_get_arch)
        .getter("device", info_get_device)
        .getter("description", info_get_desc)
        .getter("subgroupMinSize", info_get_sg_min)
        .getter("subgroupMaxSize", info_get_sg_max)
        .getter("isFallbackAdapter", info_get_is_fallback)
        .finish();
    install_supported_limits(scope);
    install_setlike(scope, InterfaceId::GpuSupportedFeatures);
    install_setlike(scope, InterfaceId::WgslLanguageFeatures);
    wire_setlike_iterators(scope);
}
