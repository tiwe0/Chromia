//! Stealth-backed WebGL 1.0 & WebGL 2.0 GPU surface resolution (`FIX-D2`),
//! Firefox coherence, `getParameter`, `getSupportedExtensions`, `getExtension`,
//! and `getShaderPrecisionFormat`.
//!
//! Reads `StealthState` directly from `JsRuntime::op_state_from(scope)` so
//! parameter queries never round-trip through JS ops or JSON serialization.

use std::collections::HashMap;

use deno_core::{JsRuntime, v8};

use super::state::{
    PRIV_BIND_ARRAY_BUF, PRIV_BIND_ELEM_BUF, PRIV_BIND_FBO, PRIV_BIND_PROGRAM, PRIV_BIND_RBO,
    PRIV_BIND_TEX_2D, PRIV_BIND_TEX_CUBE, PRIV_BIND_TFO, PRIV_BIND_VAO, WebGlContextState,
    clone_ctx_state, new_f32_array, new_i32_array,
};
use super::webgl2_params::{
    get_webgl1_default_param_v8, get_webgl2_param_v8, is_webgl2_only_param,
};
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{get_private, v8_str};

/// Resolved WebGL surface snapshot for a given context version (`is_webgl2`).
pub(super) struct ResolvedGpuSurface {
    pub vendor: String,
    pub renderer: String,
    pub version: String,
    pub shading_lang: String,
    pub unmasked_vendor: String,
    pub unmasked_renderer: String,
    pub extensions: Vec<String>,
    pub params: HashMap<u32, serde_json::Value>,
    pub shader_prec: HashMap<(u32, u32), [i32; 3]>,
}

/// Default WebGL 1.0 extension list captured from Chrome 147 on macOS arm64
/// (used when no stealth profile is active or the profile omits an explicit
/// extension list).
const DEFAULT_WEBGL1_EXTENSIONS: &[&str] = &[
    "ANGLE_instanced_arrays",
    "EXT_blend_minmax",
    "EXT_clip_control",
    "EXT_color_buffer_half_float",
    "EXT_depth_clamp",
    "EXT_disjoint_timer_query",
    "EXT_float_blend",
    "EXT_frag_depth",
    "EXT_polygon_offset_clamp",
    "EXT_sRGB",
    "EXT_shader_texture_lod",
    "EXT_texture_compression_bptc",
    "EXT_texture_compression_rgtc",
    "EXT_texture_filter_anisotropic",
    "EXT_texture_mirror_clamp_to_edge",
    "KHR_parallel_shader_compile",
    "OES_element_index_uint",
    "OES_fbo_render_mipmap",
    "OES_standard_derivatives",
    "OES_texture_float",
    "OES_texture_float_linear",
    "OES_texture_half_float",
    "OES_texture_half_float_linear",
    "OES_vertex_array_object",
    "WEBGL_blend_func_extended",
    "WEBGL_color_buffer_float",
    "WEBGL_compressed_texture_astc",
    "WEBGL_compressed_texture_etc",
    "WEBGL_compressed_texture_etc1",
    "WEBGL_compressed_texture_s3tc",
    "WEBGL_compressed_texture_s3tc_srgb",
    "WEBGL_debug_renderer_info",
    "WEBGL_debug_shaders",
    "WEBGL_depth_texture",
    "WEBGL_draw_buffers",
    "WEBGL_lose_context",
    "WEBGL_multi_draw",
    "WEBGL_polygon_mode",
];

/// Default WebGL 2.0 extension list captured from Chrome 147 on macOS arm64.
const DEFAULT_WEBGL2_EXTENSIONS: &[&str] = &[
    "EXT_clip_control",
    "EXT_color_buffer_float",
    "EXT_color_buffer_half_float",
    "EXT_conservative_depth",
    "EXT_depth_clamp",
    "EXT_disjoint_timer_query_webgl2",
    "EXT_float_blend",
    "EXT_polygon_offset_clamp",
    "EXT_render_snorm",
    "EXT_texture_compression_bptc",
    "EXT_texture_compression_rgtc",
    "EXT_texture_filter_anisotropic",
    "EXT_texture_mirror_clamp_to_edge",
    "EXT_texture_norm16",
    "KHR_parallel_shader_compile",
    "NV_shader_noperspective_interpolation",
    "OES_draw_buffers_indexed",
    "OES_sample_variables",
    "OES_shader_multisample_interpolation",
    "OES_texture_float_linear",
    "WEBGL_blend_func_extended",
    "WEBGL_clip_cull_distance",
    "WEBGL_compressed_texture_astc",
    "WEBGL_compressed_texture_etc",
    "WEBGL_compressed_texture_etc1",
    "WEBGL_compressed_texture_s3tc",
    "WEBGL_compressed_texture_s3tc_srgb",
    "WEBGL_debug_renderer_info",
    "WEBGL_debug_shaders",
    "WEBGL_lose_context",
    "WEBGL_multi_draw",
    "WEBGL_polygon_mode",
    "WEBGL_provoking_vertex",
    "WEBGL_render_shared_exponent",
    "WEBGL_stencil_texturing",
];

fn default_params_map() -> HashMap<u32, serde_json::Value> {
    use serde_json::json;
    let entries: &[(u32, serde_json::Value)] = &[
        (0x0D33, json!(16384)),          // MAX_TEXTURE_SIZE
        (0x851C, json!(16384)),          // MAX_CUBE_MAP_TEXTURE_SIZE
        (0x84E8, json!(16384)),          // MAX_RENDERBUFFER_SIZE
        (0x8073, json!(2048)),           // MAX_3D_TEXTURE_SIZE
        (0x8869, json!(16)),             // MAX_VERTEX_ATTRIBS
        (0x8DFB, json!(1024)),           // MAX_VERTEX_UNIFORM_VECTORS
        (0x8DFC, json!(31)),             // MAX_VARYING_VECTORS
        (0x8DFD, json!(1024)),           // MAX_FRAGMENT_UNIFORM_VECTORS
        (0x8872, json!(16)),             // MAX_TEXTURE_IMAGE_UNITS
        (0x8B4C, json!(16)),             // MAX_VERTEX_TEXTURE_IMAGE_UNITS
        (0x8B4D, json!(32)),             // MAX_COMBINED_TEXTURE_IMAGE_UNITS
        (0x846D, json!([1.0, 511.0])),   // ALIASED_POINT_SIZE_RANGE
        (0x846E, json!([1.0, 1.0])),     // ALIASED_LINE_WIDTH_RANGE
        (0x0D3A, json!([16384, 16384])), // MAX_VIEWPORT_DIMS
        (0x0D56, json!(24)),             // DEPTH_BITS
        (0x0D57, json!(0)),              // STENCIL_BITS
        (0x80A8, json!(1)),              // SAMPLE_BUFFERS
        (0x80A9, json!(4)),              // SAMPLES
        (0x0D50, json!(4)),              // SUBPIXEL_BITS
        (0x0D52, json!(8)),              // RED_BITS
        (0x0D53, json!(8)),              // GREEN_BITS
        (0x0D54, json!(8)),              // BLUE_BITS
        (0x0D55, json!(8)),              // ALPHA_BITS
        (0x84FF, json!(16)),             // MAX_TEXTURE_MAX_ANISOTROPY_EXT
        (0x88FF, json!(2048)),           // MAX_ARRAY_TEXTURE_LAYERS
        (0x8CDF, json!(8)),              // MAX_COLOR_ATTACHMENTS
        (0x8824, json!(8)),              // MAX_DRAW_BUFFERS
        (0x8D57, json!(4)),              // MAX_SAMPLES
        (0x8A2B, json!(12)),             // MAX_VERTEX_UNIFORM_BLOCKS
        (0x8A2D, json!(12)),             // MAX_FRAGMENT_UNIFORM_BLOCKS
        (0x8A2E, json!(24)),             // MAX_COMBINED_UNIFORM_BLOCKS
        (0x8A2F, json!(72)),             // MAX_UNIFORM_BUFFER_BINDINGS
        (0x8A30, json!(65536)),          // MAX_UNIFORM_BLOCK_SIZE
    ];
    entries.iter().cloned().collect()
}

fn default_shader_precision() -> HashMap<(u32, u32), [i32; 3]> {
    let mut map = HashMap::with_capacity(12);
    for &st in &[0x8B31u32, 0x8B30u32] {
        map.insert((st, 0x8DF0), [127, 127, 23]); // LOW_FLOAT
        map.insert((st, 0x8DF1), [127, 127, 23]); // MEDIUM_FLOAT
        map.insert((st, 0x8DF2), [127, 127, 23]); // HIGH_FLOAT
        map.insert((st, 0x8DF3), [15, 14, 0]); // LOW_INT
        map.insert((st, 0x8DF4), [31, 30, 0]); // MEDIUM_INT
        map.insert((st, 0x8DF5), [31, 30, 0]); // HIGH_INT
    }
    map
}

/// Resolve the active WebGL 1.0 or WebGL 2.0 GPU surface directly from
/// `StealthState` in `OpState` (with exact Chrome 147 macOS M3 fallback,
/// `FIX-D2` WebGL1/WebGL2 surface split, and Firefox UA coherence).
pub(super) fn resolve_gpu_surface(scope: &mut v8::PinScope, is_webgl2: bool) -> ResolvedGpuSurface {
    let mut vendor = "WebKit".to_string();
    let mut renderer = "WebKit WebGL".to_string();
    let mut version = "WebGL 2.0 (OpenGL ES 3.0 Chromium)".to_string();
    let mut shading_lang = "WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)".to_string();
    let mut unmasked_vendor = "Google Inc. (Apple)".to_string();
    let mut unmasked_renderer =
        "ANGLE (Apple, ANGLE Metal Renderer: Apple M3, Unspecified Version)".to_string();
    let mut extensions: Vec<String> = Vec::new();
    let mut params = default_params_map();
    let mut shader_prec = default_shader_precision();
    let mut is_firefox = false;
    let mut webgl1_override: Option<(String, String, Vec<String>)> = None;

    let op_state_rc = JsRuntime::op_state_from(scope);
    if let Ok(state) = op_state_rc.try_borrow()
        && let Some(stealth) = state.try_borrow::<StealthState>()
        && let Some(p) = stealth.profile.as_ref()
    {
        let gpu = &p.gpu_profile;
        if !gpu.vendor.is_empty() {
            vendor = gpu.vendor.clone();
        }
        if !gpu.renderer.is_empty() {
            renderer = gpu.renderer.clone();
        }
        if !gpu.unmasked_vendor.is_empty() {
            unmasked_vendor = gpu.unmasked_vendor.clone();
        }
        if !gpu.unmasked_renderer.is_empty() {
            unmasked_renderer = gpu.unmasked_renderer.clone();
        }
        if !gpu.version.is_empty() {
            version = gpu.version.clone();
        }
        if !gpu.shading_language_version.is_empty() {
            shading_lang = gpu.shading_language_version.clone();
        }
        if !gpu.extensions.is_empty() {
            extensions = gpu.extensions.clone();
        }
        for (k, v) in &gpu.params {
            params.insert(*k, v.clone());
        }
        for &(st, pt, arr) in &gpu.shader_precision {
            shader_prec.insert((st, pt), arr);
        }
        is_firefox = p.user_agent.contains("Firefox/");
        if let Some(w1) = gpu.webgl1.as_ref() {
            webgl1_override = Some((
                w1.version.clone(),
                w1.shading_language_version.clone(),
                w1.extensions.clone(),
            ));
        }
    }

    // Firefox WebGL coherence: Gecko reports "Mozilla" for VENDOR / RENDERER
    // and UNMASKED_*_WEBGL, without "(OpenGL ES ... Chromium)" suffixes.
    if is_firefox {
        vendor = "Mozilla".to_string();
        renderer = "Mozilla".to_string();
        unmasked_vendor = "Mozilla".to_string();
        unmasked_renderer = "Mozilla".to_string();
        version = "WebGL 2.0".to_string();
        shading_lang = "WebGL GLSL ES 3.00".to_string();
    }

    // FIX-D2: WebGL 1.0 context surface split.
    if !is_webgl2 {
        if version.starts_with("WebGL 2") {
            version = if is_firefox {
                "WebGL 1.0".to_string()
            } else {
                "WebGL 1.0 (OpenGL ES 2.0 Chromium)".to_string()
            };
            shading_lang = if is_firefox {
                "WebGL GLSL ES 1.0".to_string()
            } else {
                "WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)".to_string()
            };
        }
        if !is_firefox && let Some((w1_ver, w1_sl, w1_ext)) = webgl1_override {
            if !w1_ver.is_empty() {
                version = w1_ver;
            }
            if !w1_sl.is_empty() {
                shading_lang = w1_sl;
            }
            if !w1_ext.is_empty() {
                extensions = w1_ext;
            }
        }
    }

    if is_webgl2 {
        // `WEBGL_draw_buffers` is a WebGL 1.0-only extension (promoted to core
        // `drawBuffers` / `MAX_DRAW_BUFFERS` in WebGL 2.0); real Chrome returns
        // `null` for `gl2.getExtension("WEBGL_draw_buffers")`.
        extensions.retain(|e| !e.eq_ignore_ascii_case("WEBGL_draw_buffers"));
    }

    if extensions.is_empty() {
        let fallback = if is_webgl2 {
            DEFAULT_WEBGL2_EXTENSIONS
        } else {
            DEFAULT_WEBGL1_EXTENSIONS
        };
        extensions = fallback.iter().map(|&s| s.to_string()).collect();
    }

    ResolvedGpuSurface {
        vendor,
        renderer,
        version,
        shading_lang,
        unmasked_vendor,
        unmasked_renderer,
        extensions,
        params,
        shader_prec,
    }
}

/// Convert a catalog `serde_json::Value` for `getParameter(pname)` into its
/// spec-accurate V8 value (`Float32Array` / `Int32Array` for range/dims enums,
/// numbers/booleans/strings otherwise).
fn catalog_param_to_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pname: u32,
    val: &serde_json::Value,
) -> v8::Local<'s, v8::Value> {
    match val {
        serde_json::Value::Null => v8::null(scope).into(),
        serde_json::Value::Bool(b) => v8::Boolean::new(scope, *b).into(),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if let Ok(i32v) = i32::try_from(i) {
                    return v8::Integer::new(scope, i32v).into();
                }
                return v8::Number::new(scope, i as f64).into();
            }
            v8::Number::new(scope, n.as_f64().unwrap_or(0.0)).into()
        }
        serde_json::Value::String(s) => v8_str(scope, s)
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into()),
        serde_json::Value::Array(arr) => {
            // Range parameters return Float32Array; MAX_VIEWPORT_DIMS returns Int32Array.
            if pname == 0x846D || pname == 0x846E {
                let floats: Vec<f32> = arr
                    .iter()
                    .map(|x| x.as_f64().unwrap_or(0.0) as f32)
                    .collect();
                if let Some(ta) = new_f32_array(scope, &floats) {
                    return ta;
                }
            }
            if pname == 0x0D3A {
                let ints: Vec<i32> = arr.iter().map(|x| x.as_i64().unwrap_or(0) as i32).collect();
                if let Some(ta) = new_i32_array(scope, &ints) {
                    return ta;
                }
            }
            let out = v8::Array::new(scope, arr.len() as i32);
            for (idx, elem) in arr.iter().enumerate() {
                let ev = catalog_param_to_v8(scope, 0, elem);
                out.set_index(scope, idx as u32, ev);
            }
            out.into()
        }
        serde_json::Value::Object(_) => v8::null(scope).into(),
    }
}

/// Evaluate `gl.getParameter(pname)` combining identity strings, live context
/// state, bound object private slots, and stealth GPU catalog values.
pub(super) fn get_parameter_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
    ctx: &WebGlContextState,
    pname: u32,
) -> v8::Local<'s, v8::Value> {
    // 1. Live mutable WebGL state parameters (no stealth lookup needed).
    match pname {
        0x0BA2 => {
            // VIEWPORT -> Int32Array(4)
            return new_i32_array(scope, &ctx.viewport).unwrap_or_else(|| v8::null(scope).into());
        }
        0x0C10 => {
            // SCISSOR_BOX -> Int32Array(4)
            return new_i32_array(scope, &ctx.scissor_box)
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x0C22 => {
            // COLOR_CLEAR_VALUE -> Float32Array(4)
            return new_f32_array(scope, &ctx.clear_color)
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x8005 => {
            // BLEND_COLOR -> Float32Array(4)
            return new_f32_array(scope, &ctx.blend_color)
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x0B70 => {
            // DEPTH_RANGE -> Float32Array(2)
            return new_f32_array(scope, &ctx.depth_range)
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x0B73 => return v8::Number::new(scope, f64::from(ctx.clear_depth)).into(), // DEPTH_CLEAR_VALUE
        0x0B91 => return v8::Integer::new(scope, ctx.clear_stencil).into(), // STENCIL_CLEAR_VALUE
        0x0B21 => return v8::Number::new(scope, f64::from(ctx.line_width)).into(), // LINE_WIDTH
        0x84E0 => return v8::Integer::new_from_unsigned(scope, ctx.active_texture).into(), // ACTIVE_TEXTURE
        0x0D05 => return v8::Integer::new(scope, ctx.pack_alignment).into(), // PACK_ALIGNMENT
        0x0CF5 => return v8::Integer::new(scope, ctx.unpack_alignment).into(), // UNPACK_ALIGNMENT
        0x9240 => return v8::Boolean::new(scope, ctx.unpack_flip_y).into(),  // UNPACK_FLIP_Y_WEBGL
        0x9241 => return v8::Boolean::new(scope, ctx.unpack_premultiply_alpha).into(), // UNPACK_PREMULTIPLY_ALPHA_WEBGL
        0x9243 => {
            // UNPACK_COLORSPACE_CONVERSION_WEBGL
            return v8::Integer::new_from_unsigned(scope, ctx.unpack_colorspace_conversion).into();
        }
        0x0B72 => return v8::Boolean::new(scope, ctx.depth_mask).into(), // DEPTH_WRITEMASK
        // Drawing-buffer bit depths & MSAA (live from WebGLContextAttributes)
        0x0D50 => return v8::Integer::new(scope, 4).into(), // SUBPIXEL_BITS
        0x0D52..=0x0D54 => return v8::Integer::new(scope, 8).into(), // RED/GREEN/BLUE_BITS
        0x0D55 => return v8::Integer::new(scope, if ctx.attrs.alpha { 8 } else { 0 }).into(), // ALPHA_BITS
        0x0D56 => return v8::Integer::new(scope, if ctx.attrs.depth { 24 } else { 0 }).into(), // DEPTH_BITS
        0x0D57 => return v8::Integer::new(scope, if ctx.attrs.stencil { 8 } else { 0 }).into(), // STENCIL_BITS
        0x80A8 => return v8::Integer::new(scope, if ctx.attrs.antialias { 1 } else { 0 }).into(), // SAMPLE_BUFFERS
        0x80A9 => return v8::Integer::new(scope, if ctx.attrs.antialias { 4 } else { 0 }).into(), // SAMPLES
        0x80AA => return v8::Number::new(scope, 1.0).into(), // SAMPLE_COVERAGE_VALUE
        0x80AB => return v8::Boolean::new(scope, false).into(), // SAMPLE_COVERAGE_INVERT
        0x0C23 => {
            // COLOR_WRITEMASK -> Array[4] of bool
            let arr = v8::Array::new(scope, 4);
            for (i, &b) in ctx.color_mask.iter().enumerate() {
                let bv = v8::Boolean::new(scope, b);
                arr.set_index(scope, i as u32, bv.into());
            }
            return arr.into();
        }
        // Boolean capability enables
        0x0BE2 | 0x0B44 | 0x0B71 | 0x0BD0 | 0x8037 | 0x809E | 0x80A0 | 0x0C11 | 0x0B90 => {
            return v8::Boolean::new(scope, ctx.enabled_caps.contains(&pname)).into();
        }
        // Bound WebGL object slots (stored in v8::Private, zero v8::Global cycles)
        0x8B8D => {
            return get_private(scope, this, PRIV_BIND_PROGRAM)
                .filter(|v| !v.is_undefined())
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x8894 => {
            return get_private(scope, this, PRIV_BIND_ARRAY_BUF)
                .filter(|v| !v.is_undefined())
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x8895 => {
            return get_private(scope, this, PRIV_BIND_ELEM_BUF)
                .filter(|v| !v.is_undefined())
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x8CA6 => {
            return get_private(scope, this, PRIV_BIND_FBO)
                .filter(|v| !v.is_undefined())
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x8CA7 => {
            return get_private(scope, this, PRIV_BIND_RBO)
                .filter(|v| !v.is_undefined())
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x8069 => {
            return get_private(scope, this, PRIV_BIND_TEX_2D)
                .filter(|v| !v.is_undefined())
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x8514 => {
            return get_private(scope, this, PRIV_BIND_TEX_CUBE)
                .filter(|v| !v.is_undefined())
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x85B5 if ctx.is_webgl2 => {
            return get_private(scope, this, PRIV_BIND_VAO)
                .filter(|v| !v.is_undefined())
                .unwrap_or_else(|| v8::null(scope).into());
        }
        0x8E25 if ctx.is_webgl2 => {
            return get_private(scope, this, PRIV_BIND_TFO)
                .filter(|v| !v.is_undefined())
                .unwrap_or_else(|| v8::null(scope).into());
        }
        _ => {}
    }

    // 2. GPU surface strings & catalog parameters.
    let gpu = resolve_gpu_surface(scope, ctx.is_webgl2);
    match pname {
        0x1F00 => v8_str(scope, &gpu.vendor)
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into()),
        0x1F01 => v8_str(scope, &gpu.renderer)
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into()),
        0x1F02 => v8_str(scope, &gpu.version)
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into()),
        0x8B8C => v8_str(scope, &gpu.shading_lang)
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into()),
        0x9245 => v8_str(scope, &gpu.unmasked_vendor)
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into()),
        0x9246 => v8_str(scope, &gpu.unmasked_renderer)
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into()),
        _ => {
            if ctx.is_webgl2 {
                if let Some(val) = get_webgl2_param_v8(scope, &gpu.params, pname) {
                    return val;
                }
            } else if is_webgl2_only_param(pname) {
                return v8::null(scope).into();
            }
            if let Some(v) = gpu.params.get(&pname) {
                return catalog_param_to_v8(scope, pname, v);
            }
            get_webgl1_default_param_v8(scope, pname).unwrap_or_else(|| v8::null(scope).into())
        }
    }
}

/// Build the extension object for a supported extension name (ASCII
/// case-insensitive per WebGL §5.14.14; constants match Khronos specs and
/// unsupported names return `null`).
pub(super) fn build_extension_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx_obj: v8::Local<'s, v8::Object>,
    name: &str,
    is_webgl2: bool,
) -> v8::Local<'s, v8::Value> {
    let gpu = resolve_gpu_surface(scope, is_webgl2);
    let supported = gpu.extensions.iter().any(|e| e.eq_ignore_ascii_case(name));
    if !supported && !name.eq_ignore_ascii_case("WEBGL_debug_renderer_info") {
        return v8::null(scope).into();
    }

    let obj = v8::Object::new(scope);
    let set_const = |s: &mut v8::PinScope, o: v8::Local<v8::Object>, k: &str, v: u32| {
        if let Some(ks) = v8_str(s, k) {
            let nv = v8::Integer::new_from_unsigned(s, v);
            let _ = o.define_own_property(
                s,
                ks.into(),
                nv.into(),
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
            );
        }
    };

    match name.to_ascii_lowercase().as_str() {
        "webgl_debug_renderer_info" => {
            set_const(scope, obj, "UNMASKED_VENDOR_WEBGL", 0x9245);
            set_const(scope, obj, "UNMASKED_RENDERER_WEBGL", 0x9246);
        }
        "ext_texture_filter_anisotropic" => {
            set_const(scope, obj, "TEXTURE_MAX_ANISOTROPY_EXT", 0x84FE);
            set_const(scope, obj, "MAX_TEXTURE_MAX_ANISOTROPY_EXT", 0x84FF);
        }
        "webgl_compressed_texture_s3tc" => {
            set_const(scope, obj, "COMPRESSED_RGB_S3TC_DXT1_EXT", 0x83F0);
            set_const(scope, obj, "COMPRESSED_RGBA_S3TC_DXT1_EXT", 0x83F1);
            set_const(scope, obj, "COMPRESSED_RGBA_S3TC_DXT3_EXT", 0x83F2);
            set_const(scope, obj, "COMPRESSED_RGBA_S3TC_DXT5_EXT", 0x83F3);
        }
        "webgl_compressed_texture_s3tc_srgb" => {
            set_const(scope, obj, "COMPRESSED_SRGB_S3TC_DXT1_EXT", 0x8C4C);
            set_const(scope, obj, "COMPRESSED_SRGB_ALPHA_S3TC_DXT1_EXT", 0x8C4D);
            set_const(scope, obj, "COMPRESSED_SRGB_ALPHA_S3TC_DXT3_EXT", 0x8C4E);
            set_const(scope, obj, "COMPRESSED_SRGB_ALPHA_S3TC_DXT5_EXT", 0x8C4F);
        }
        "webgl_depth_texture" => {
            set_const(scope, obj, "UNSIGNED_INT_24_8_WEBGL", 0x84FA);
        }
        "oes_texture_half_float" => {
            set_const(scope, obj, "HALF_FLOAT_OES", 0x8D61);
        }
        "oes_vertex_array_object" => {
            set_const(scope, obj, "VERTEX_ARRAY_BINDING_OES", 0x85B5);
        }
        "angle_instanced_arrays" => {
            set_const(scope, obj, "VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE", 0x88FE);
        }
        "ext_srgb" => {
            set_const(scope, obj, "SRGB_EXT", 0x8C40);
            set_const(scope, obj, "SRGB_ALPHA_EXT", 0x8C42);
            set_const(scope, obj, "SRGB8_ALPHA8_EXT", 0x8C43);
            set_const(
                scope,
                obj,
                "FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING_EXT",
                0x8210,
            );
        }
        "ext_blend_minmax" => {
            set_const(scope, obj, "MIN_EXT", 0x8007);
            set_const(scope, obj, "MAX_EXT", 0x8008);
        }
        "webgl_color_buffer_float" => {
            set_const(scope, obj, "RGBA32F_EXT", 0x8814);
            set_const(scope, obj, "RGB32F_EXT", 0x8815);
            set_const(
                scope,
                obj,
                "FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT",
                0x8211,
            );
            set_const(scope, obj, "UNSIGNED_NORMALIZED_EXT", 0x8C17);
        }
        "khr_parallel_shader_compile" => {
            set_const(scope, obj, "COMPLETION_STATUS_KHR", 0x91B1);
        }
        "webgl_draw_buffers" => {
            set_const(scope, obj, "MAX_COLOR_ATTACHMENTS_WEBGL", 0x8CDF);
            set_const(scope, obj, "MAX_DRAW_BUFFERS_WEBGL", 0x8824);
            for i in 0..16u32 {
                set_const(
                    scope,
                    obj,
                    &format!("COLOR_ATTACHMENT{i}_WEBGL"),
                    0x8CE0 + i,
                );
                set_const(scope, obj, &format!("DRAW_BUFFER{i}_WEBGL"), 0x8825 + i);
            }
            if let Some(k) = v8_str(scope, "drawBuffersWEBGL")
                && let Some(f) = v8::Function::builder(ext_draw_buffers_webgl_cb)
                    .length(1)
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .build(scope)
            {
                let _ = obj.set(scope, k.into(), f.into());
            }
        }
        "webgl_lose_context" => {
            if let Some(k) = v8_str(scope, "loseContext")
                && let Some(f) = v8::Function::builder(ext_lose_context_cb)
                    .length(0)
                    .data(ctx_obj.into())
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .build(scope)
            {
                let _ = obj.set(scope, k.into(), f.into());
            }
            if let Some(k) = v8_str(scope, "restoreContext")
                && let Some(f) = v8::Function::builder(ext_restore_context_cb)
                    .length(0)
                    .data(ctx_obj.into())
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .build(scope)
            {
                let _ = obj.set(scope, k.into(), f.into());
            }
        }
        _ => {}
    }

    obj.into()
}

fn ext_draw_buffers_webgl_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    // Spec no-op stub for `WEBGL_draw_buffers.prototype.drawBuffersWEBGL(buffers)`.
}

fn ext_lose_context_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(ctx_obj) = v8::Local::<v8::Object>::try_from(args.data())
        && let Some(rc) = clone_ctx_state(scope, ctx_obj)
    {
        rc.borrow_mut().context_lost = true;
    }
}

fn ext_restore_context_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(ctx_obj) = v8::Local::<v8::Object>::try_from(args.data())
        && let Some(rc) = clone_ctx_state(scope, ctx_obj)
    {
        rc.borrow_mut().context_lost = false;
    }
}

/// Resolve `[rangeMin, rangeMax, precision]` for `getShaderPrecisionFormat`.
pub(super) fn resolve_shader_precision(
    scope: &mut v8::PinScope,
    shader_type: u32,
    precision_type: u32,
) -> Option<[i32; 3]> {
    if shader_type != 0x8B30 && shader_type != 0x8B31 {
        return None;
    }
    if !(0x8DF0..=0x8DF5).contains(&precision_type) {
        return None;
    }
    let gpu = resolve_gpu_surface(scope, true);
    Some(
        gpu.shader_prec
            .get(&(shader_type, precision_type))
            .copied()
            .unwrap_or([127, 127, 23]),
    )
}
