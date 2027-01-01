//! Native V8 WebGPU namespace objects (`[Exposed=(Window,Worker), SecureContext]`):
//! - `GPUBufferUsage`
//! - `GPUMapMode`
//! - `GPUTextureUsage`
//! - `GPUShaderStage`
//! - `GPUColorWrite`
//!
//! Matches Chrome 148 exact descriptors:
//! - Global binding: `{ writable: true, enumerable: false, configurable: true }`
//! - Extensible object with `Object.prototype` and `Symbol.toStringTag`
//!   (`{ writable: false, enumerable: false, configurable: true }`)
//! - Constant properties: `{ writable: false, enumerable: true, configurable: false }`

use crate::js_runtime::webidl::builder::{define_on_global, get_prop, v8_str};
use deno_core::v8;

/// All 40 WebGPU global identifiers (35 interfaces + 5 namespace objects)
/// gated on `[SecureContext]` and non-iOS profiles.
pub(super) const WEBGPU_GLOBAL_NAMES: &[&str] = &[
    // 35 interfaces (InterfaceId 237..=271)
    "GPU",
    "GPUAdapter",
    "GPUAdapterInfo",
    "GPUDevice",
    "GPUQueue",
    "GPUSupportedLimits",
    "GPUSupportedFeatures",
    "WGSLLanguageFeatures",
    "GPUCanvasContext",
    "GPUDeviceLostInfo",
    "GPUError",
    "GPUValidationError",
    "GPUOutOfMemoryError",
    "GPUInternalError",
    "GPUUncapturedErrorEvent",
    "GPUPipelineError",
    "GPUCompilationInfo",
    "GPUCompilationMessage",
    "GPUBuffer",
    "GPUTexture",
    "GPUTextureView",
    "GPUSampler",
    "GPUBindGroupLayout",
    "GPUPipelineLayout",
    "GPUBindGroup",
    "GPUShaderModule",
    "GPUComputePipeline",
    "GPURenderPipeline",
    "GPUCommandBuffer",
    "GPUCommandEncoder",
    "GPURenderPassEncoder",
    "GPUComputePassEncoder",
    "GPURenderBundle",
    "GPURenderBundleEncoder",
    "GPUQuerySet",
    // 5 namespace objects
    "GPUBufferUsage",
    "GPUMapMode",
    "GPUTextureUsage",
    "GPUShaderStage",
    "GPUColorWrite",
];

const GPU_BUFFER_USAGE: &[(&str, u32)] = &[
    ("MAP_READ", 0x0001),
    ("MAP_WRITE", 0x0002),
    ("COPY_SRC", 0x0004),
    ("COPY_DST", 0x0008),
    ("INDEX", 0x0010),
    ("VERTEX", 0x0020),
    ("UNIFORM", 0x0040),
    ("STORAGE", 0x0080),
    ("INDIRECT", 0x0100),
    ("QUERY_RESOLVE", 0x0200),
];

const GPU_MAP_MODE: &[(&str, u32)] = &[("READ", 0x0001), ("WRITE", 0x0002)];

const GPU_TEXTURE_USAGE: &[(&str, u32)] = &[
    ("COPY_SRC", 0x01),
    ("COPY_DST", 0x02),
    ("TEXTURE_BINDING", 0x04),
    ("STORAGE_BINDING", 0x08),
    ("RENDER_ATTACHMENT", 0x10),
    ("TRANSIENT_ATTACHMENT", 0x20),
];

const GPU_SHADER_STAGE: &[(&str, u32)] = &[("VERTEX", 0x1), ("FRAGMENT", 0x2), ("COMPUTE", 0x4)];

const GPU_COLOR_WRITE: &[(&str, u32)] = &[
    ("RED", 0x1),
    ("GREEN", 0x2),
    ("BLUE", 0x4),
    ("ALPHA", 0x8),
    ("ALL", 0xF),
];

fn build_namespace_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    entries: &[(&str, u32)],
) -> v8::Local<'s, v8::Object> {
    let obj = v8::Object::new(scope);
    let tag_sym = v8::Symbol::get_to_string_tag(scope);
    if let Some(tag_val) = v8_str(scope, name) {
        let _ = obj.define_own_property(
            scope,
            tag_sym.into(),
            tag_val.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    for &(k, v) in entries {
        if let Some(ks) = v8_str(scope, k) {
            let num = v8::Integer::new_from_unsigned(scope, v);
            let _ = obj.define_own_property(
                scope,
                ks.into(),
                num.into(),
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
            );
        }
    }
    obj
}

/// Construct one WebGPU namespace object by name without touching `globalThis`
/// (used by lazy data property getters).
pub(crate) fn create_namespace_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let entries = match name {
        "GPUBufferUsage" => GPU_BUFFER_USAGE,
        "GPUMapMode" => GPU_MAP_MODE,
        "GPUTextureUsage" => GPU_TEXTURE_USAGE,
        "GPUShaderStage" => GPU_SHADER_STAGE,
        "GPUColorWrite" => GPU_COLOR_WRITE,
        _ => return None,
    };
    Some(build_namespace_obj(scope, name, entries))
}

fn define_namespace(scope: &mut v8::PinScope, name: &str, entries: &[(&str, u32)]) {
    let global = scope.get_current_context().global(scope);
    if get_prop(scope, global, name).is_some_and(|v| v.is_object()) {
        return;
    }
    let obj = build_namespace_obj(scope, name, entries);
    define_on_global(scope, name, obj.into());
}

/// Install all 5 WebGPU namespace objects onto `globalThis` in the current realm.
pub(super) fn install_namespaces(scope: &mut v8::PinScope) {
    define_namespace(scope, "GPUBufferUsage", GPU_BUFFER_USAGE);
    define_namespace(scope, "GPUMapMode", GPU_MAP_MODE);
    define_namespace(scope, "GPUTextureUsage", GPU_TEXTURE_USAGE);
    define_namespace(scope, "GPUShaderStage", GPU_SHADER_STAGE);
    define_namespace(scope, "GPUColorWrite", GPU_COLOR_WRITE);
}
