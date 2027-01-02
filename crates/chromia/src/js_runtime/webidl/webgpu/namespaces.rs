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

use crate::js_runtime::webidl::builder::{define_lazy_on_global, v8_str};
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

const NAMESPACES: [(&str, &[(&str, u32)]); 5] = [
    ("GPUBufferUsage", GPU_BUFFER_USAGE),
    ("GPUMapMode", GPU_MAP_MODE),
    ("GPUTextureUsage", GPU_TEXTURE_USAGE),
    ("GPUShaderStage", GPU_SHADER_STAGE),
    ("GPUColorWrite", GPU_COLOR_WRITE),
];

fn namespace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    entries: &[(&str, u32)],
) -> Option<v8::Local<'s, v8::Object>> {
    let namespace = v8::Object::new(scope);
    let tag = v8::Symbol::get_to_string_tag(scope).into();
    let attributes = v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM;
    let name = v8_str(scope, name)?.into();
    namespace.define_own_property(scope, tag, name, attributes)?;
    for &(key, value) in entries {
        let key = v8_str(scope, key)?.into();
        let value = v8::Integer::new_from_unsigned(scope, value).into();
        let attributes = v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE;
        namespace.define_own_property(scope, key, value, attributes)?;
    }
    Some(namespace)
}

/// Makes the namespace whose place in [`NAMESPACES`] is the data.
fn namespace_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let place = args.data().uint32_value(scope).unwrap_or(u32::MAX);
    let Some((name, entries)) = NAMESPACES.get(place as usize) else {
        return;
    };
    let Some(realm) = args.holder().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some(namespace) = namespace(scope, name, entries) {
        rv.set(namespace.into());
    }
}

/// Install all 5 WebGPU namespace objects onto `globalThis` in the current realm.
/// Each is made when a script first reads it.
pub(super) fn install_namespaces(scope: &mut v8::PinScope) {
    for (place, (name, _)) in (0..).zip(NAMESPACES) {
        let place = v8::Integer::new_from_unsigned(scope, place).into();
        define_lazy_on_global(scope, name, namespace_getter, place);
    }
}
