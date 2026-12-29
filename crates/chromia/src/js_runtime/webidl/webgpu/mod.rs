//! Native V8 WebGPU interfaces (`InterfaceId 237..=271`, 35 interfaces + 5
//! namespace objects: `GPUBufferUsage`, `GPUMapMode`, `GPUTextureUsage`,
//! `GPUShaderStage`, `GPUColorWrite`; all `[Exposed=(Window,Worker), SecureContext]`).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` GC-cycle roots.
//! - All per-realm singletons (`navigator.gpu`, `GPUAdapter` components, `GPUDevice`
//!   components, `GPUCanvasContext.canvas`, `GPUBuffer` mapped `ArrayBuffer`) live
//!   in `v8::Private` slots traced by V8 GC.
//! - Profile-coherent `GPUAdapterInfo` + `getPreferredCanvasFormat()`, `[SecureContext]`
//!   gating, and MobileIOS suppression match Chrome 148 & iOS Safari stealth rules.

mod adapter;
mod buffer;
mod canvas_ctx;
mod device;
mod errors;
mod namespaces;
mod resources;

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{
    define_on_global, delete_private, get_private, get_prop, install_template_on_global,
    install_transient_hook, set_private, throw_type_error, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::stealth::DeviceClass;
use adapter::{new_gpu_singleton, wire_setlike_iterators, AdapterInfoData};
use deno_core::{v8, JsRuntime};
use namespaces::{install_namespaces, WEBGPU_GLOBAL_NAMES};

const PRIV_WIN_GPU: &str = "__bo_win_gpu__";
const HOOK_GET_GPU: &str = "__bo_get_gpu";
const BINDER_GET_GPU: &str = "__bo_bind_gpu";
const HOOK_GPU_SET_SECURE: &str = "__bo_gpu_set_secure";

const WEBGPU_INTERFACE_IDS: &[InterfaceId] = &[
    InterfaceId::Gpu,
    InterfaceId::GpuAdapter,
    InterfaceId::GpuAdapterInfo,
    InterfaceId::GpuDevice,
    InterfaceId::GpuQueue,
    InterfaceId::GpuSupportedLimits,
    InterfaceId::GpuSupportedFeatures,
    InterfaceId::WgslLanguageFeatures,
    InterfaceId::GpuCanvasContext,
    InterfaceId::GpuDeviceLostInfo,
    InterfaceId::GpuError,
    InterfaceId::GpuValidationError,
    InterfaceId::GpuOutOfMemoryError,
    InterfaceId::GpuInternalError,
    InterfaceId::GpuUncapturedErrorEvent,
    InterfaceId::GpuPipelineError,
    InterfaceId::GpuCompilationInfo,
    InterfaceId::GpuCompilationMessage,
    InterfaceId::GpuBuffer,
    InterfaceId::GpuTexture,
    InterfaceId::GpuTextureView,
    InterfaceId::GpuSampler,
    InterfaceId::GpuBindGroupLayout,
    InterfaceId::GpuPipelineLayout,
    InterfaceId::GpuBindGroup,
    InterfaceId::GpuShaderModule,
    InterfaceId::GpuComputePipeline,
    InterfaceId::GpuRenderPipeline,
    InterfaceId::GpuCommandBuffer,
    InterfaceId::GpuCommandEncoder,
    InterfaceId::GpuRenderPassEncoder,
    InterfaceId::GpuComputePassEncoder,
    InterfaceId::GpuRenderBundle,
    InterfaceId::GpuRenderBundleEncoder,
    InterfaceId::GpuQuerySet,
];

fn read_secure_and_ios(scope: &v8::PinScope) -> (bool, bool) {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    if let Some(s) = op_state.try_borrow::<StealthState>() {
        let is_ios = s
            .profile
            .as_ref()
            .is_some_and(|p| matches!(p.device_class, DeviceClass::MobileIOS));
        (s.is_secure_context, is_ios)
    } else {
        (true, false)
    }
}

fn profile_preferred_canvas_format(scope: &v8::PinScope) -> &'static str {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    if let Some(s) = op_state.try_borrow::<StealthState>() {
        if let Some(ref p) = s.profile {
            if p.os_name.eq_ignore_ascii_case("Linux") || p.os_name.eq_ignore_ascii_case("Android")
            {
                return "rgba8unorm";
            }
        }
    }
    "bgra8unorm"
}

fn profile_gpu_info(scope: &v8::PinScope) -> AdapterInfoData {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    if let Some(s) = op_state.try_borrow::<StealthState>() {
        if let Some(ref p) = s.profile {
            let v_low = p.gpu_profile.unmasked_vendor.to_ascii_lowercase();
            let r_low = p.gpu_profile.unmasked_renderer.to_ascii_lowercase();
            if v_low.contains("nvidia") || r_low.contains("nvidia") || r_low.contains("geforce") {
                let arch = if r_low.contains("40") || r_low.contains("ada") {
                    "ada-lovelace"
                } else if r_low.contains("30") || r_low.contains("ampere") {
                    "ampere"
                } else {
                    "turing"
                };
                return AdapterInfoData {
                    vendor: "nvidia".to_string(),
                    architecture: arch.to_string(),
                    device: String::new(),
                    description: String::new(),
                    subgroup_min_size: 32,
                    subgroup_max_size: 32,
                    is_fallback: false,
                };
            }
            if v_low.contains("amd")
                || v_low.contains("ati")
                || r_low.contains("radeon")
                || r_low.contains("amd")
            {
                return AdapterInfoData {
                    vendor: "amd".to_string(),
                    architecture: "rdna-2".to_string(),
                    device: String::new(),
                    description: String::new(),
                    subgroup_min_size: 32,
                    subgroup_max_size: 64,
                    is_fallback: false,
                };
            }
            if v_low.contains("intel") || r_low.contains("intel") {
                return AdapterInfoData {
                    vendor: "intel".to_string(),
                    architecture: "gen-12lp".to_string(),
                    device: String::new(),
                    description: String::new(),
                    subgroup_min_size: 8,
                    subgroup_max_size: 32,
                    is_fallback: false,
                };
            }
            if v_low.contains("qualcomm") || r_low.contains("adreno") {
                return AdapterInfoData {
                    vendor: "qualcomm".to_string(),
                    architecture: "adreno-7xx".to_string(),
                    device: String::new(),
                    description: String::new(),
                    subgroup_min_size: 32,
                    subgroup_max_size: 64,
                    is_fallback: false,
                };
            }
        }
    }
    // Default / Apple Silicon macOS Metal profile (matches Chrome 148 + chrome_compat).
    AdapterInfoData {
        vendor: "apple".to_string(),
        architecture: "metal-3".to_string(),
        device: String::new(),
        description: String::new(),
        subgroup_min_size: 4,
        subgroup_max_size: 64,
        is_fallback: false,
    }
}

fn make_rejected_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    err: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    let _ = resolver.reject(scope, err);
    Some(resolver.get_promise(scope))
}

fn make_rejected_type_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let s = v8_str(scope, msg)?;
    let err = v8::Exception::type_error(scope, s);
    make_rejected_with(scope, err)
}

fn make_rejected_dom_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
    name: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let err: v8::Local<v8::Value> = if let Some(ex) =
        crate::js_runtime::webidl::dom_exception::new_dom_exception(scope, msg, name)
    {
        ex.into()
    } else {
        let s = v8_str(scope, &format!("{name}: {msg}"))?;
        v8::Exception::error(scope, s)
    };
    make_rejected_with(scope, err)
}

fn get_or_create_gpu<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_GPU) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::Gpu) {
                return Some(obj);
            }
        }
    }
    let gpu = new_gpu_singleton(scope)?;
    set_private(scope, global, PRIV_WIN_GPU, gpu.into());
    Some(gpu)
}

fn hook_get_gpu<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let (is_secure, is_ios) = read_secure_and_ios(scope);
    if !is_secure || is_ios {
        rv.set(v8::undefined(scope).into());
        return;
    }
    if let Some(gpu) = get_or_create_gpu(scope) {
        rv.set(gpu.into());
    }
}

fn hook_gpu_set_secure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let is_secure = args.length() >= 1 && args.get(0).boolean_value(scope);
    apply_secure_context(scope, is_secure);
    let global = scope.get_current_context().global(scope);
    if let Some(k) = v8_str(scope, HOOK_GPU_SET_SECURE) {
        let _ = global.delete(scope, k.into());
    }
}

fn nav_get_gpu_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    let this_val: v8::Local<v8::Value> = args.this().into();
    let valid_receiver = ["Navigator", "WorkerNavigator"].iter().any(|ctor_name| {
        get_prop(scope, global, ctor_name)
            .and_then(|c| v8::Local::<v8::Object>::try_from(c).ok())
            .and_then(|c| get_prop(scope, c, "prototype"))
            .and_then(|p| v8::Local::<v8::Object>::try_from(p).ok())
            .is_some_and(|proto| {
                let mut cur = v8::Local::<v8::Object>::try_from(this_val)
                    .ok()
                    .and_then(|o| o.get_prototype(scope));
                while let Some(pv) = cur {
                    if pv == proto {
                        return true;
                    }
                    cur = v8::Local::<v8::Object>::try_from(pv)
                        .ok()
                        .and_then(|o| o.get_prototype(scope));
                }
                false
            })
    });
    if !valid_receiver {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let (is_secure, is_ios) = read_secure_and_ios(scope);
    if !is_secure || is_ios {
        rv.set(v8::undefined(scope).into());
        return;
    }
    if let Some(gpu) = get_or_create_gpu(scope) {
        rv.set(gpu.into());
    }
}

fn sync_navigator_gpu_property(scope: &mut v8::PinScope, expose: bool) {
    let global = scope.get_current_context().global(scope);
    let Some(gpu_key) = v8_str(scope, "gpu") else {
        return;
    };
    for ctor_name in ["Navigator", "WorkerNavigator"] {
        let Some(proto) = get_prop(scope, global, ctor_name)
            .and_then(|c| v8::Local::<v8::Object>::try_from(c).ok())
            .and_then(|c| get_prop(scope, c, "prototype"))
            .and_then(|p| v8::Local::<v8::Object>::try_from(p).ok())
        else {
            continue;
        };
        if !expose {
            let _ = proto.delete(scope, gpu_key.into());
        } else if proto.has_own_property(scope, gpu_key.into()) != Some(true) {
            if let Some(getter) = v8::Function::builder(nav_get_gpu_cb)
                .length(0)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope)
            {
                if let Some(gname) = v8_str(scope, "get gpu") {
                    getter.set_name(gname);
                }
                let mut desc = v8::PropertyDescriptor::new_from_get_set(
                    getter.into(),
                    v8::undefined(scope).into(),
                );
                desc.set_enumerable(true);
                desc.set_configurable(true);
                let _ = proto.define_property(scope, gpu_key.into(), &desc);
            }
        }
    }
}

/// Apply Chrome-148-accurate `[SecureContext]` (and MobileIOS) gating for all
/// 35 WebGPU interfaces, 5 namespace objects, and `Navigator.prototype.gpu` /
/// `WorkerNavigator.prototype.gpu`.
pub fn apply_secure_context(scope: &mut v8::PinScope<'_, '_>, is_secure: bool) {
    let (_, is_ios) = read_secure_and_ios(scope);
    let expose = is_secure && !is_ios;
    let global = scope.get_current_context().global(scope);
    if expose {
        for &id in WEBGPU_INTERFACE_IDS {
            let _ = install_template_on_global(scope, id);
        }
        wire_setlike_iterators(scope);
        install_namespaces(scope);
    } else {
        for &name in WEBGPU_GLOBAL_NAMES {
            if let Some(k) = v8_str(scope, name) {
                let _ = global.delete(scope, k.into());
            }
        }
    }
    sync_navigator_gpu_property(scope, expose);
}

fn webgpu_context_hook(scope: &mut v8::PinScope) {
    let (is_secure, _) = read_secure_and_ios(scope);
    apply_secure_context(scope, is_secure);
}

/// Install all Wave 7 WebGPU interfaces (35) and namespace objects (5) into the
/// current Window or Worker realm.
pub fn install(scope: &mut v8::PinScope<'_, '_>, is_worker: bool) {
    errors::install(scope);
    buffer::install(scope);
    resources::install(scope);
    canvas_ctx::install(scope);
    device::install(scope);
    adapter::install(scope);

    WebIdlStore::register_context_hook(scope, webgpu_context_hook);
    webgpu_context_hook(scope);

    if let Some(gpu_hook) = v8::Function::builder(hook_get_gpu)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        install_transient_hook(scope, HOOK_GET_GPU, BINDER_GET_GPU, gpu_hook);
    }

    if !is_worker {
        if let Some(sec_hook) = v8::Function::builder(hook_gpu_set_secure)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            define_on_global(scope, HOOK_GPU_SET_SECURE, sec_hook.into());
        }
    }
}

/// Reset per-page cached `navigator.gpu` singleton and re-sync `[SecureContext]`
/// exposure on warm page reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope<'_, '_>) {
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_WIN_GPU);
    let (is_secure, _) = read_secure_and_ios(scope);
    apply_secure_context(scope, is_secure);
}

/// Create a native `GPUCanvasContext` bound to `canvas_obj` (`HTMLCanvasElement`
/// or `OffscreenCanvas`) for `canvas.getContext('webgpu')`.
pub fn new_gpu_canvas_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas_obj: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let (is_secure, is_ios) = read_secure_and_ios(scope);
    if !is_secure || is_ios {
        return None;
    }
    canvas_ctx::create_gpu_canvas_context(scope, canvas_obj)
}
