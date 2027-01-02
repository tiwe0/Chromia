//! Registration of native `WebGLRenderingContext` (`183`, 298 constants,
//! 6 accessors, 138 methods) and `WebGL2RenderingContext` (`184`, parent `None`,
//! 559 constants including `TIMEOUT_IGNORED = -1`, 6 accessors, 226 methods).
//!
//! Every constant, accessor, method name, and method `.length` matches Chrome 148
//! byte-for-byte.

use deno_core::v8;

use super::constants::{WEBGL1_CONSTANTS, WEBGL2_EXTRA_CONSTANTS};
use super::ops_buffers::{
    gl_active_texture, gl_bind_buffer, gl_bind_framebuffer, gl_bind_renderbuffer, gl_bind_texture,
    gl_buffer_data, gl_create_buffer, gl_create_framebuffer, gl_create_renderbuffer,
    gl_create_texture, gl_delete_buffer, gl_delete_framebuffer, gl_delete_renderbuffer,
    gl_delete_texture, gl_is_buffer, gl_is_framebuffer, gl_is_renderbuffer, gl_is_texture,
};
use super::ops_core::{
    gl_clear, gl_clear_color, gl_get_canvas, gl_get_drawing_buffer_color_space,
    gl_get_drawing_buffer_format, gl_get_drawing_buffer_height, gl_get_drawing_buffer_width,
    gl_get_unpack_color_space, gl_read_pixels, gl_scissor, gl_set_drawing_buffer_color_space,
    gl_set_unpack_color_space, gl_viewport,
};
use super::ops_shaders::{
    gl_attach_shader, gl_bind_attrib_location, gl_compile_shader, gl_create_program,
    gl_create_shader, gl_delete_program, gl_delete_shader, gl_detach_shader, gl_get_active_attrib,
    gl_get_active_uniform, gl_get_attached_shaders, gl_get_attrib_location,
    gl_get_program_info_log, gl_get_program_parameter, gl_get_shader_info_log,
    gl_get_shader_parameter, gl_get_shader_source, gl_get_uniform_location, gl_is_program,
    gl_is_shader, gl_link_program, gl_shader_source, gl_use_program, gl_validate_program,
};
use super::ops_state_queries::{
    gl_blend_color, gl_check_framebuffer_status, gl_clear_depth, gl_clear_stencil, gl_color_mask,
    gl_depth_mask, gl_depth_range, gl_disable, gl_drawing_buffer_storage, gl_enable,
    gl_get_buffer_parameter, gl_get_context_attributes, gl_get_error, gl_get_extension,
    gl_get_parameter, gl_get_shader_precision_format, gl_get_supported_extensions,
    gl_get_vertex_attrib_offset, gl_is_context_lost, gl_is_enabled, gl_line_width,
    gl_make_xr_compatible, gl_noop, gl_pixel_storei, gl_return_null,
};
use super::ops_webgl2::{
    gl2_bind_transform_feedback, gl2_bind_vertex_array, gl2_client_wait_sync, gl2_create_query,
    gl2_create_sampler, gl2_create_transform_feedback, gl2_create_vertex_array, gl2_delete_query,
    gl2_delete_sampler, gl2_delete_sync, gl2_delete_transform_feedback, gl2_delete_vertex_array,
    gl2_fence_sync, gl2_get_frag_data_location, gl2_get_query_parameter, gl2_get_sync_parameter,
    gl2_get_uniform_block_index, gl2_is_query, gl2_is_sampler, gl2_is_sync,
    gl2_is_transform_feedback, gl2_is_vertex_array,
};
use crate::js_runtime::webidl::builder::InterfaceBuilder;
use crate::js_runtime::webidl::store::InterfaceId;

/// Attach all 298 WebGL 1.0 constants, 6 accessors, and 138 methods onto `b`
/// (shared identically between `WebGLRenderingContext` and
/// `WebGL2RenderingContext`, since WebGL2 does NOT inherit WebGL1 in Chrome 148).
fn add_webgl1_surface<'s, 'p, 'i>(
    mut b: InterfaceBuilder<'s, 'p, 'i>,
) -> InterfaceBuilder<'s, 'p, 'i> {
    for &(name, val) in WEBGL1_CONSTANTS {
        b = b.constant_u32(name, val);
    }

    b.getter("canvas", gl_get_canvas)
        .getter("drawingBufferWidth", gl_get_drawing_buffer_width)
        .getter("drawingBufferHeight", gl_get_drawing_buffer_height)
        .getter_setter(
            "drawingBufferColorSpace",
            gl_get_drawing_buffer_color_space,
            gl_set_drawing_buffer_color_space,
        )
        .getter_setter(
            "unpackColorSpace",
            gl_get_unpack_color_space,
            gl_set_unpack_color_space,
        )
        .getter("drawingBufferFormat", gl_get_drawing_buffer_format)
        // 138 WebGL 1.0 methods (exact Chrome 148 names & .length arities)
        .method("activeTexture", gl_active_texture, 1)
        .method("attachShader", gl_attach_shader, 2)
        .method("bindAttribLocation", gl_bind_attrib_location, 3)
        .method("bindBuffer", gl_bind_buffer, 2)
        .method("bindFramebuffer", gl_bind_framebuffer, 2)
        .method("bindRenderbuffer", gl_bind_renderbuffer, 2)
        .method("bindTexture", gl_bind_texture, 2)
        .method("blendColor", gl_blend_color, 4)
        .method("blendEquation", gl_noop, 1)
        .method("blendEquationSeparate", gl_noop, 2)
        .method("blendFunc", gl_noop, 2)
        .method("blendFuncSeparate", gl_noop, 4)
        .method("bufferData", gl_buffer_data, 3)
        .method("bufferSubData", gl_noop, 3)
        .method("checkFramebufferStatus", gl_check_framebuffer_status, 1)
        .method("clear", gl_clear, 1)
        .method("clearColor", gl_clear_color, 4)
        .method("clearDepth", gl_clear_depth, 1)
        .method("clearStencil", gl_clear_stencil, 1)
        .method("colorMask", gl_color_mask, 4)
        .method("compileShader", gl_compile_shader, 1)
        .method("compressedTexImage2D", gl_noop, 7)
        .method("compressedTexSubImage2D", gl_noop, 8)
        .method("copyTexImage2D", gl_noop, 8)
        .method("copyTexSubImage2D", gl_noop, 8)
        .method("createBuffer", gl_create_buffer, 0)
        .method("createFramebuffer", gl_create_framebuffer, 0)
        .method("createProgram", gl_create_program, 0)
        .method("createRenderbuffer", gl_create_renderbuffer, 0)
        .method("createShader", gl_create_shader, 1)
        .method("createTexture", gl_create_texture, 0)
        .method("cullFace", gl_noop, 1)
        .method("deleteBuffer", gl_delete_buffer, 1)
        .method("deleteFramebuffer", gl_delete_framebuffer, 1)
        .method("deleteProgram", gl_delete_program, 1)
        .method("deleteRenderbuffer", gl_delete_renderbuffer, 1)
        .method("deleteShader", gl_delete_shader, 1)
        .method("deleteTexture", gl_delete_texture, 1)
        .method("depthFunc", gl_noop, 1)
        .method("depthMask", gl_depth_mask, 1)
        .method("depthRange", gl_depth_range, 2)
        .method("detachShader", gl_detach_shader, 2)
        .method("disable", gl_disable, 1)
        .method("disableVertexAttribArray", gl_noop, 1)
        .method("drawArrays", gl_noop, 3)
        .method("drawElements", gl_noop, 4)
        .method("drawingBufferStorage", gl_drawing_buffer_storage, 3)
        .method("enable", gl_enable, 1)
        .method("enableVertexAttribArray", gl_noop, 1)
        .method("finish", gl_noop, 0)
        .method("flush", gl_noop, 0)
        .method("framebufferRenderbuffer", gl_noop, 4)
        .method("framebufferTexture2D", gl_noop, 5)
        .method("frontFace", gl_noop, 1)
        .method("generateMipmap", gl_noop, 1)
        .method("getActiveAttrib", gl_get_active_attrib, 2)
        .method("getActiveUniform", gl_get_active_uniform, 2)
        .method("getAttachedShaders", gl_get_attached_shaders, 1)
        .method("getAttribLocation", gl_get_attrib_location, 2)
        .method("getBufferParameter", gl_get_buffer_parameter, 2)
        .method("getContextAttributes", gl_get_context_attributes, 0)
        .method("getError", gl_get_error, 0)
        .method("getExtension", gl_get_extension, 1)
        .method("getFramebufferAttachmentParameter", gl_return_null, 3)
        .method("getParameter", gl_get_parameter, 1)
        .method("getProgramInfoLog", gl_get_program_info_log, 1)
        .method("getProgramParameter", gl_get_program_parameter, 2)
        .method("getRenderbufferParameter", gl_return_null, 2)
        .method("getShaderInfoLog", gl_get_shader_info_log, 1)
        .method("getShaderParameter", gl_get_shader_parameter, 2)
        .method(
            "getShaderPrecisionFormat",
            gl_get_shader_precision_format,
            2,
        )
        .method("getShaderSource", gl_get_shader_source, 1)
        .method("getSupportedExtensions", gl_get_supported_extensions, 0)
        .method("getTexParameter", gl_return_null, 2)
        .method("getUniform", gl_return_null, 2)
        .method("getUniformLocation", gl_get_uniform_location, 2)
        .method("getVertexAttrib", gl_return_null, 2)
        .method("getVertexAttribOffset", gl_get_vertex_attrib_offset, 2)
        .method("hint", gl_noop, 2)
        .method("isBuffer", gl_is_buffer, 1)
        .method("isContextLost", gl_is_context_lost, 0)
        .method("isEnabled", gl_is_enabled, 1)
        .method("isFramebuffer", gl_is_framebuffer, 1)
        .method("isProgram", gl_is_program, 1)
        .method("isRenderbuffer", gl_is_renderbuffer, 1)
        .method("isShader", gl_is_shader, 1)
        .method("isTexture", gl_is_texture, 1)
        .method("lineWidth", gl_line_width, 1)
        .method("linkProgram", gl_link_program, 1)
        .method("makeXRCompatible", gl_make_xr_compatible, 0)
        .method("pixelStorei", gl_pixel_storei, 2)
        .method("polygonOffset", gl_noop, 2)
        .method("readPixels", gl_read_pixels, 7)
        .method("renderbufferStorage", gl_noop, 4)
        .method("sampleCoverage", gl_noop, 2)
        .method("scissor", gl_scissor, 4)
        .method("shaderSource", gl_shader_source, 2)
        .method("stencilFunc", gl_noop, 3)
        .method("stencilFuncSeparate", gl_noop, 4)
        .method("stencilMask", gl_noop, 1)
        .method("stencilMaskSeparate", gl_noop, 2)
        .method("stencilOp", gl_noop, 3)
        .method("stencilOpSeparate", gl_noop, 4)
        .method("texImage2D", gl_noop, 6)
        .method("texParameterf", gl_noop, 3)
        .method("texParameteri", gl_noop, 3)
        .method("texSubImage2D", gl_noop, 7)
        .method("uniform1f", gl_noop, 2)
        .method("uniform1fv", gl_noop, 2)
        .method("uniform1i", gl_noop, 2)
        .method("uniform1iv", gl_noop, 2)
        .method("uniform2f", gl_noop, 3)
        .method("uniform2fv", gl_noop, 2)
        .method("uniform2i", gl_noop, 3)
        .method("uniform2iv", gl_noop, 2)
        .method("uniform3f", gl_noop, 4)
        .method("uniform3fv", gl_noop, 2)
        .method("uniform3i", gl_noop, 4)
        .method("uniform3iv", gl_noop, 2)
        .method("uniform4f", gl_noop, 5)
        .method("uniform4fv", gl_noop, 2)
        .method("uniform4i", gl_noop, 5)
        .method("uniform4iv", gl_noop, 2)
        .method("uniformMatrix2fv", gl_noop, 3)
        .method("uniformMatrix3fv", gl_noop, 3)
        .method("uniformMatrix4fv", gl_noop, 3)
        .method("useProgram", gl_use_program, 1)
        .method("validateProgram", gl_validate_program, 1)
        .method("vertexAttrib1f", gl_noop, 2)
        .method("vertexAttrib1fv", gl_noop, 2)
        .method("vertexAttrib2f", gl_noop, 3)
        .method("vertexAttrib2fv", gl_noop, 2)
        .method("vertexAttrib3f", gl_noop, 4)
        .method("vertexAttrib3fv", gl_noop, 2)
        .method("vertexAttrib4f", gl_noop, 5)
        .method("vertexAttrib4fv", gl_noop, 2)
        .method("vertexAttribPointer", gl_noop, 6)
        .method("viewport", gl_viewport, 4)
}

/// Attach all 260 extra `u32` WebGL 2.0 constants and all 88 WebGL 2.0-only
/// methods onto `b` (exact Chrome 148 names & `.length` arities).
fn add_webgl2_extra_surface<'s, 'p, 'i>(
    mut b: InterfaceBuilder<'s, 'p, 'i>,
) -> InterfaceBuilder<'s, 'p, 'i> {
    for &(name, val) in WEBGL2_EXTRA_CONSTANTS {
        // The only negative constant. Chrome lists it before the last one.
        if name == "MAX_CLIENT_WAIT_TIMEOUT_WEBGL" {
            b = b.constant_i32("TIMEOUT_IGNORED", -1);
        }
        b = b.constant_u32(name, val);
    }

    b.method("beginQuery", gl_noop, 2)
        .method("beginTransformFeedback", gl_noop, 1)
        .method("bindBufferBase", gl_noop, 3)
        .method("bindBufferRange", gl_noop, 5)
        .method("bindSampler", gl_noop, 2)
        .method("bindTransformFeedback", gl2_bind_transform_feedback, 2)
        .method("bindVertexArray", gl2_bind_vertex_array, 1)
        .method("blitFramebuffer", gl_noop, 10)
        .method("clearBufferfi", gl_noop, 4)
        .method("clearBufferfv", gl_noop, 3)
        .method("clearBufferiv", gl_noop, 3)
        .method("clearBufferuiv", gl_noop, 3)
        .method("clientWaitSync", gl2_client_wait_sync, 3)
        .method("compressedTexImage3D", gl_noop, 8)
        .method("compressedTexSubImage3D", gl_noop, 10)
        .method("copyBufferSubData", gl_noop, 5)
        .method("copyTexSubImage3D", gl_noop, 9)
        .method("createQuery", gl2_create_query, 0)
        .method("createSampler", gl2_create_sampler, 0)
        .method("createTransformFeedback", gl2_create_transform_feedback, 0)
        .method("createVertexArray", gl2_create_vertex_array, 0)
        .method("deleteQuery", gl2_delete_query, 1)
        .method("deleteSampler", gl2_delete_sampler, 1)
        .method("deleteSync", gl2_delete_sync, 1)
        .method("deleteTransformFeedback", gl2_delete_transform_feedback, 1)
        .method("deleteVertexArray", gl2_delete_vertex_array, 1)
        .method("drawArraysInstanced", gl_noop, 4)
        .method("drawBuffers", gl_noop, 1)
        .method("drawElementsInstanced", gl_noop, 5)
        .method("drawRangeElements", gl_noop, 6)
        .method("endQuery", gl_noop, 1)
        .method("endTransformFeedback", gl_noop, 0)
        .method("fenceSync", gl2_fence_sync, 2)
        .method("framebufferTextureLayer", gl_noop, 5)
        .method("getActiveUniformBlockName", gl_return_null, 2)
        .method("getActiveUniformBlockParameter", gl_return_null, 3)
        .method("getActiveUniforms", gl_return_null, 3)
        .method("getBufferSubData", gl_noop, 3)
        .method("getFragDataLocation", gl2_get_frag_data_location, 2)
        .method("getIndexedParameter", gl_return_null, 2)
        .method("getInternalformatParameter", gl_return_null, 3)
        .method("getQuery", gl_return_null, 2)
        .method("getQueryParameter", gl2_get_query_parameter, 2)
        .method("getSamplerParameter", gl_return_null, 2)
        .method("getSyncParameter", gl2_get_sync_parameter, 2)
        .method("getTransformFeedbackVarying", gl_return_null, 2)
        .method("getUniformBlockIndex", gl2_get_uniform_block_index, 2)
        .method("getUniformIndices", gl_return_null, 2)
        .method("invalidateFramebuffer", gl_noop, 2)
        .method("invalidateSubFramebuffer", gl_noop, 6)
        .method("isQuery", gl2_is_query, 1)
        .method("isSampler", gl2_is_sampler, 1)
        .method("isSync", gl2_is_sync, 1)
        .method("isTransformFeedback", gl2_is_transform_feedback, 1)
        .method("isVertexArray", gl2_is_vertex_array, 1)
        .method("pauseTransformFeedback", gl_noop, 0)
        .method("readBuffer", gl_noop, 1)
        .method("renderbufferStorageMultisample", gl_noop, 5)
        .method("resumeTransformFeedback", gl_noop, 0)
        .method("samplerParameterf", gl_noop, 3)
        .method("samplerParameteri", gl_noop, 3)
        .method("texImage3D", gl_noop, 10)
        .method("texStorage2D", gl_noop, 5)
        .method("texStorage3D", gl_noop, 6)
        .method("texSubImage3D", gl_noop, 11)
        .method("transformFeedbackVaryings", gl_noop, 3)
        .method("uniform1ui", gl_noop, 2)
        .method("uniform1uiv", gl_noop, 2)
        .method("uniform2ui", gl_noop, 3)
        .method("uniform2uiv", gl_noop, 2)
        .method("uniform3ui", gl_noop, 4)
        .method("uniform3uiv", gl_noop, 2)
        .method("uniform4ui", gl_noop, 5)
        .method("uniform4uiv", gl_noop, 2)
        .method("uniformBlockBinding", gl_noop, 3)
        .method("uniformMatrix2x3fv", gl_noop, 3)
        .method("uniformMatrix2x4fv", gl_noop, 3)
        .method("uniformMatrix3x2fv", gl_noop, 3)
        .method("uniformMatrix3x4fv", gl_noop, 3)
        .method("uniformMatrix4x2fv", gl_noop, 3)
        .method("uniformMatrix4x3fv", gl_noop, 3)
        .method("vertexAttribDivisor", gl_noop, 2)
        .method("vertexAttribI4i", gl_noop, 5)
        .method("vertexAttribI4iv", gl_noop, 2)
        .method("vertexAttribI4ui", gl_noop, 5)
        .method("vertexAttribI4uiv", gl_noop, 2)
        .method("vertexAttribIPointer", gl_noop, 5)
        .method("waitSync", gl_noop, 3)
}

/// Install both `WebGLRenderingContext` (`183`) and `WebGL2RenderingContext`
/// (`184`, parent `None`) in the active realm.
pub(super) fn install_contexts(scope: &mut v8::PinScope) {
    let b1 = InterfaceBuilder::illegal_constructor(scope, InterfaceId::WebGlRenderingContext);
    add_webgl1_surface(b1).finish();

    let b2 = InterfaceBuilder::illegal_constructor(scope, InterfaceId::WebGl2RenderingContext);
    let b2 = add_webgl1_surface(b2);
    add_webgl2_extra_surface(b2).finish();
}
