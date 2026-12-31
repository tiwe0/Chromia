//! WebGL 2.0 `getParameter()` limits, WebGL 2.0 pipeline state defaults, and
//! WebGL 1.0 pipeline state defaults for [`super::gpu_surface::get_parameter_v8`].
//!
//! Keeps `gpu_surface.rs` modular and ensures BrowserLeaks / WebGL2 conformance
//! queries never return `null`/`undefined` for standard WebGL 2.0 limits, while
//! deriving component limits coherently from the active GPU profile's vector
//! limits (`MAX_VARYING_VECTORS`, `MAX_*_UNIFORM_VECTORS`).

use std::collections::HashMap;

use deno_core::v8;

/// Construct a V8 `Uint32Array` populated safely from `vals` (zero `unsafe`).
fn new_u32_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    vals: &[u32],
) -> Option<v8::Local<'s, v8::Value>> {
    let mut bytes = Vec::with_capacity(vals.len() * 4);
    for &u in vals {
        bytes.extend_from_slice(&u.to_ne_bytes());
    }
    let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
    v8::Uint32Array::new(scope, ab, 0, vals.len()).map(Into::into)
}

/// Read an integer limit from the resolved GPU parameter catalog, falling back
/// to `default` when absent or non-numeric.
fn catalog_i32(params: &HashMap<u32, serde_json::Value>, pname: u32, default: i32) -> i32 {
    params
        .get(&pname)
        .and_then(|v| v.as_i64())
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(default)
}

/// Returns `true` for GLenum parameters that are defined only in WebGL 2.0
/// (OpenGL ES 3.0) so WebGL 1.0 contexts do not falsely answer WebGL 2.0-only
/// queries when a GPU profile carries mixed catalog entries.
pub(super) fn is_webgl2_only_param(pname: u32) -> bool {
    matches!(
        pname,
        0x8073 // MAX_3D_TEXTURE_SIZE
            | 0x88FF // MAX_ARRAY_TEXTURE_LAYERS
            | 0x9247 // MAX_CLIENT_WAIT_TIMEOUT_WEBGL
            | 0x8A33 // MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS
            | 0x8A2E // MAX_COMBINED_UNIFORM_BLOCKS
            | 0x8A31 // MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS
            | 0x8D6B // MAX_ELEMENT_INDEX
            | 0x80E9 // MAX_ELEMENTS_INDICES
            | 0x80E8 // MAX_ELEMENTS_VERTICES
            | 0x9125 // MAX_FRAGMENT_INPUT_COMPONENTS
            | 0x8A2D // MAX_FRAGMENT_UNIFORM_BLOCKS
            | 0x8B49 // MAX_FRAGMENT_UNIFORM_COMPONENTS
            | 0x8905 // MAX_PROGRAM_TEXEL_OFFSET
            | 0x8904 // MIN_PROGRAM_TEXEL_OFFSET
            | 0x8D57 // MAX_SAMPLES
            | 0x9111 // MAX_SERVER_WAIT_TIMEOUT
            | 0x84FD // MAX_TEXTURE_LOD_BIAS
            | 0x8C8A // MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS
            | 0x8C8B // MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS
            | 0x8C80 // MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS
            | 0x8A30 // MAX_UNIFORM_BLOCK_SIZE
            | 0x8A2F // MAX_UNIFORM_BUFFER_BINDINGS
            | 0x8B4B // MAX_VARYING_COMPONENTS
            | 0x9122 // MAX_VERTEX_OUTPUT_COMPONENTS
            | 0x8A2B // MAX_VERTEX_UNIFORM_BLOCKS
            | 0x8B4A // MAX_VERTEX_UNIFORM_COMPONENTS
            | 0x8A34 // UNIFORM_BUFFER_OFFSET_ALIGNMENT
            | 0x0C02 // READ_BUFFER
            | 0x8B8B // FRAGMENT_SHADER_DERIVATIVE_HINT
            | 0x0D02 // PACK_ROW_LENGTH
            | 0x0D03 // PACK_SKIP_ROWS
            | 0x0D04 // PACK_SKIP_PIXELS
            | 0x0CF2 // UNPACK_ROW_LENGTH
            | 0x0CF3 // UNPACK_SKIP_ROWS
            | 0x0CF4 // UNPACK_SKIP_PIXELS
            | 0x806D // UNPACK_SKIP_IMAGES
            | 0x806E // UNPACK_IMAGE_HEIGHT
            | 0x8C89 // RASTERIZER_DISCARD
            | 0x8E24 // TRANSFORM_FEEDBACK_ACTIVE
            | 0x8E23 // TRANSFORM_FEEDBACK_PAUSED
    )
}

/// Resolve WebGL 2.0 `getParameter(pname)` values (hardware limits + default
/// WebGL 2.0 pipeline state). Component limits are derived coherently from the
/// resolved GPU profile's vector limits so cross-parameter checks always agree.
pub(super) fn get_webgl2_param_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    gpu_params: &HashMap<u32, serde_json::Value>,
    pname: u32,
) -> Option<v8::Local<'s, v8::Value>> {
    let max_varying_vecs = catalog_i32(gpu_params, 0x8DFC, 31);
    let max_vert_uniform_vecs = catalog_i32(gpu_params, 0x8DFB, 1024);
    let max_frag_uniform_vecs = catalog_i32(gpu_params, 0x8DFD, 1024);
    let max_vert_blocks = catalog_i32(gpu_params, 0x8A2B, 12);
    let max_frag_blocks = catalog_i32(gpu_params, 0x8A2D, 12);
    let max_block_size = catalog_i32(gpu_params, 0x8A30, 65_536);

    let max_varying_components = max_varying_vecs.saturating_mul(4);
    let max_vert_uniform_components = max_vert_uniform_vecs.saturating_mul(4);
    let max_frag_uniform_components = max_frag_uniform_vecs.saturating_mul(4);
    let block_components = max_block_size / 4;
    let combined_vert_components = max_vert_blocks
        .saturating_mul(block_components)
        .saturating_add(max_vert_uniform_components);
    let combined_frag_components = max_frag_blocks
        .saturating_mul(block_components)
        .saturating_add(max_frag_uniform_components);

    let val: v8::Local<'s, v8::Value> = match pname {
        // Texture & framebuffer limits
        0x8073 => v8::Integer::new(scope, catalog_i32(gpu_params, 0x8073, 2048)).into(), // MAX_3D_TEXTURE_SIZE
        0x88FF => v8::Integer::new(scope, catalog_i32(gpu_params, 0x88FF, 2048)).into(), // MAX_ARRAY_TEXTURE_LAYERS
        0x8CDF => v8::Integer::new(scope, catalog_i32(gpu_params, 0x8CDF, 8)).into(), // MAX_COLOR_ATTACHMENTS
        0x8824 => v8::Integer::new(scope, catalog_i32(gpu_params, 0x8824, 8)).into(), // MAX_DRAW_BUFFERS
        0x8D57 => v8::Integer::new(scope, catalog_i32(gpu_params, 0x8D57, 4)).into(), // MAX_SAMPLES

        // Draw-element index/vertex limits
        0x80E8 => v8::Integer::new(scope, catalog_i32(gpu_params, 0x80E8, i32::MAX)).into(), // MAX_ELEMENTS_VERTICES
        0x80E9 => v8::Integer::new(scope, catalog_i32(gpu_params, 0x80E9, i32::MAX)).into(), // MAX_ELEMENTS_INDICES
        0x8D6B => v8::Number::new(scope, 4_294_967_294.0).into(), // MAX_ELEMENT_INDEX (2^32 - 2)

        // Shader varying & uniform component limits (cross-consistent with vector limits)
        0x8B4B => v8::Integer::new(scope, max_varying_components).into(), // MAX_VARYING_COMPONENTS
        0x9122 => v8::Integer::new(scope, max_varying_components).into(), // MAX_VERTEX_OUTPUT_COMPONENTS
        0x9125 => v8::Integer::new(scope, max_varying_components).into(), // MAX_FRAGMENT_INPUT_COMPONENTS
        0x8B4A => v8::Integer::new(scope, max_vert_uniform_components).into(), // MAX_VERTEX_UNIFORM_COMPONENTS
        0x8B49 => v8::Integer::new(scope, max_frag_uniform_components).into(), // MAX_FRAGMENT_UNIFORM_COMPONENTS
        0x8A2B => v8::Integer::new(scope, max_vert_blocks).into(), // MAX_VERTEX_UNIFORM_BLOCKS
        0x8A2D => v8::Integer::new(scope, max_frag_blocks).into(), // MAX_FRAGMENT_UNIFORM_BLOCKS
        0x8A2E => v8::Integer::new(
            scope,
            catalog_i32(gpu_params, 0x8A2E, max_vert_blocks + max_frag_blocks),
        )
        .into(), // MAX_COMBINED_UNIFORM_BLOCKS
        0x8A2F => v8::Integer::new(scope, catalog_i32(gpu_params, 0x8A2F, 72)).into(), // MAX_UNIFORM_BUFFER_BINDINGS
        0x8A30 => v8::Integer::new(scope, max_block_size).into(), // MAX_UNIFORM_BLOCK_SIZE
        0x8A31 => v8::Integer::new(scope, combined_vert_components).into(), // MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS
        0x8A33 => v8::Integer::new(scope, combined_frag_components).into(), // MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS
        0x8A34 => v8::Integer::new(scope, catalog_i32(gpu_params, 0x8A34, 256)).into(), // UNIFORM_BUFFER_OFFSET_ALIGNMENT

        // Texel offset, LOD bias, sync wait timeouts
        0x8904 => v8::Integer::new(scope, -8).into(), // MIN_PROGRAM_TEXEL_OFFSET
        0x8905 => v8::Integer::new(scope, 7).into(),  // MAX_PROGRAM_TEXEL_OFFSET
        0x84FD => v8::Number::new(scope, 2.0).into(), // MAX_TEXTURE_LOD_BIAS
        0x9111 => v8::Integer::new(scope, 0).into(),  // MAX_SERVER_WAIT_TIMEOUT
        0x9247 => v8::Integer::new(scope, 0).into(),  // MAX_CLIENT_WAIT_TIMEOUT_WEBGL

        // Transform feedback limits
        0x8C8A => v8::Integer::new(scope, 64).into(), // MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS
        0x8C8B => v8::Integer::new(scope, 4).into(),  // MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS
        0x8C80 => v8::Integer::new(scope, 4).into(),  // MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS

        // WebGL 2.0 default framebuffer / pixel-store / transform-feedback pipeline state
        0x0C02 | 0x8825 => v8::Integer::new_from_unsigned(scope, 0x0405).into(), // READ_BUFFER / DRAW_BUFFER0 = BACK
        0x8826..=0x8834 => v8::Integer::new(scope, 0).into(), // DRAW_BUFFER1..=DRAW_BUFFER15 = NONE
        0x8B8B => v8::Integer::new_from_unsigned(scope, 0x1100).into(), // FRAGMENT_SHADER_DERIVATIVE_HINT = DONT_CARE
        0x0D02 | 0x0D03 | 0x0D04 | 0x0CF2 | 0x0CF3 | 0x0CF4 | 0x806D | 0x806E => {
            v8::Integer::new(scope, 0).into()
        }
        0x8C89 | 0x8E24 | 0x8E23 => v8::Boolean::new(scope, false).into(),
        _ => return None,
    };
    Some(val)
}

/// Resolve standard WebGL 1.0 (and shared WebGL 2.0) default pipeline state
/// parameters when not overridden by mutable per-context state or GPU catalog.
pub(super) fn get_webgl1_default_param_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pname: u32,
) -> Option<v8::Local<'s, v8::Value>> {
    let val: v8::Local<'s, v8::Value> = match pname {
        0x8B9A => v8::Integer::new_from_unsigned(scope, 0x1401).into(), // IMPLEMENTATION_COLOR_READ_TYPE = UNSIGNED_BYTE
        0x8B9B => v8::Integer::new_from_unsigned(scope, 0x1908).into(), // IMPLEMENTATION_COLOR_READ_FORMAT = RGBA
        0x0B45 => v8::Integer::new_from_unsigned(scope, 0x0405).into(), // CULL_FACE_MODE = BACK
        0x0B46 => v8::Integer::new_from_unsigned(scope, 0x0901).into(), // FRONT_FACE = CCW
        0x0B74 => v8::Integer::new_from_unsigned(scope, 0x0201).into(), // DEPTH_FUNC = LESS
        0x8009 | 0x883D => v8::Integer::new_from_unsigned(scope, 0x8006).into(), // BLEND_EQUATION_RGB/ALPHA = FUNC_ADD
        0x80C9 | 0x80CB => v8::Integer::new(scope, 1).into(), // BLEND_SRC_RGB/ALPHA = ONE
        0x80C8 | 0x80CA => v8::Integer::new(scope, 0).into(), // BLEND_DST_RGB/ALPHA = ZERO
        0x8192 => v8::Integer::new_from_unsigned(scope, 0x1100).into(), // GENERATE_MIPMAP_HINT = DONT_CARE
        0x8038 | 0x2A00 => v8::Number::new(scope, 0.0).into(), // POLYGON_OFFSET_FACTOR / UNITS
        0x0B92 | 0x8800 => v8::Integer::new_from_unsigned(scope, 0x0207).into(), // STENCIL[_BACK]_FUNC = ALWAYS
        0x0B94 | 0x0B95 | 0x0B96 | 0x8801 | 0x8802 | 0x8803 => {
            v8::Integer::new_from_unsigned(scope, 0x1E00).into() // KEEP
        }
        0x0B97 | 0x8CA3 => v8::Integer::new(scope, 0).into(), // STENCIL[_BACK]_REF
        0x0B93 | 0x0B98 | 0x8CA4 | 0x8CA5 => {
            v8::Integer::new_from_unsigned(scope, 0x7FFF_FFFF).into() // STENCIL[_BACK]_{VALUE_MASK,WRITEMASK}
        }
        0x86A3 => new_u32_array(scope, &[]).unwrap_or_else(|| v8::null(scope).into()), // COMPRESSED_TEXTURE_FORMATS
        // WEBGL_draw_buffers (WebGL 1.0 extension) defaults
        0x8824 | 0x8CDF => v8::Integer::new(scope, 8).into(), // MAX_DRAW_BUFFERS_WEBGL / MAX_COLOR_ATTACHMENTS_WEBGL
        0x8825 => v8::Integer::new_from_unsigned(scope, 0x0405).into(), // DRAW_BUFFER0_WEBGL = BACK
        0x8826..=0x8834 => v8::Integer::new(scope, 0).into(), // DRAW_BUFFER1..=15_WEBGL = NONE
        _ => return None,
    };
    Some(val)
}
