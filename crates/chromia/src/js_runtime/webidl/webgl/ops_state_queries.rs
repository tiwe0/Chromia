//! WebGL state-machine setters and parameter/extension/precision queries
//! shared by `WebGLRenderingContext` and `WebGL2RenderingContext`.

use deno_core::v8;

use super::gpu_surface::{
    build_extension_object, get_parameter_v8, resolve_gpu_surface, resolve_shader_precision,
};
use super::handles::new_shader_precision;
use super::ops_core::clamp_unit;
use super::state::{attrs_to_v8_object, clone_ctx_state, MAX_WEBGL_DIM};
use crate::js_runtime::webidl::builder::{throw_type_error, to_rust_string, v8_str};

// ---------------------------------------------------------------------------
// Queries (fingerprint-critical & state queries)
// ---------------------------------------------------------------------------

pub(super) fn gl_get_parameter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    let Some(pname) = args.get(0).uint32_value(scope) else {
        return;
    };
    let val = {
        let st = rc.borrow();
        if st.context_lost {
            v8::null(scope).into()
        } else {
            get_parameter_v8(scope, this, &st, pname)
        }
    };
    rv.set(val);
}

pub(super) fn gl_get_supported_extensions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let (lost, is_v2) = {
        let st = rc.borrow();
        (st.context_lost, st.is_webgl2)
    };
    if lost {
        rv.set_null();
        return;
    }
    let gpu = resolve_gpu_surface(scope, is_v2);
    let arr = v8::Array::new(scope, gpu.extensions.len() as i32);
    for (idx, ext) in gpu.extensions.iter().enumerate() {
        if let Some(s) = v8_str(scope, ext) {
            arr.set_index(scope, idx as u32, s.into());
        }
    }
    rv.set(arr.into());
}

pub(super) fn gl_get_extension<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getExtension' on 'WebGLRenderingContext': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let (lost, is_v2) = {
        let st = rc.borrow();
        (st.context_lost, st.is_webgl2)
    };
    if lost {
        rv.set_null();
        return;
    }
    let ext = build_extension_object(scope, args.this(), &name, is_v2);
    rv.set(ext);
}

pub(super) fn gl_get_context_attributes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let (lost, attrs) = {
        let st = rc.borrow();
        (st.context_lost, st.attrs.clone())
    };
    if lost {
        rv.set_null();
        return;
    }
    let obj = attrs_to_v8_object(scope, &attrs);
    rv.set(obj.into());
}

pub(super) fn gl_is_context_lost<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rv.set_bool(rc.borrow().context_lost);
    }
}

pub(super) fn gl_get_shader_precision_format<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    if rc.borrow().context_lost {
        rv.set_null();
        return;
    }
    let Some(shader_type) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(prec_type) = args.get(1).uint32_value(scope) else {
        return;
    };
    let Some([rmin, rmax, prec]) = resolve_shader_precision(scope, shader_type, prec_type) else {
        rc.borrow_mut().record_error(0x0500); // INVALID_ENUM
        rv.set_null();
        return;
    };
    if let Some(obj) = new_shader_precision(scope, rmin, rmax, prec) {
        rv.set(obj.into());
    } else {
        rv.set_null();
    }
}

pub(super) fn gl_get_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        let mut st = rc.borrow_mut();
        let err = st.last_error;
        st.last_error = 0;
        rv.set_uint32(err);
    }
}

pub(super) fn gl_check_framebuffer_status<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(0x8CD5); // FRAMEBUFFER_COMPLETE
}

pub(super) fn gl_enable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(cap) = args.get(0).uint32_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().enabled_caps.insert(cap);
    }
}

pub(super) fn gl_disable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(cap) = args.get(0).uint32_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().enabled_caps.remove(&cap);
    }
}

pub(super) fn gl_is_enabled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(cap) = args.get(0).uint32_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rv.set_bool(rc.borrow().enabled_caps.contains(&cap));
    }
}

pub(super) fn gl_clear_depth<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(d) = args.get(0).number_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().clear_depth = clamp_unit(d as f32);
    }
}

pub(super) fn gl_clear_stencil<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = args.get(0).int32_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().clear_stencil = s;
    }
}

pub(super) fn gl_color_mask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let r = args.get(0).boolean_value(scope);
    let g = args.get(1).boolean_value(scope);
    let b = args.get(2).boolean_value(scope);
    let a = args.get(3).boolean_value(scope);
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().color_mask = [r, g, b, a];
    }
}

pub(super) fn gl_depth_mask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let flag = args.get(0).boolean_value(scope);
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().depth_mask = flag;
    }
}

pub(super) fn gl_depth_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    let Some(f) = args.get(1).number_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().depth_range = [clamp_unit(n as f32), clamp_unit(f as f32)];
    }
}

pub(super) fn gl_blend_color<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(r) = args.get(0).number_value(scope) else {
        return;
    };
    let Some(g) = args.get(1).number_value(scope) else {
        return;
    };
    let Some(b) = args.get(2).number_value(scope) else {
        return;
    };
    let Some(a) = args.get(3).number_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().blend_color = [r as f32, g as f32, b as f32, a as f32];
    }
}

pub(super) fn gl_line_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(w_raw) = args.get(0).number_value(scope) else {
        return;
    };
    let w = w_raw as f32;
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        let mut st = rc.borrow_mut();
        if w <= 0.0 || w.is_nan() {
            st.record_error(0x0501);
        } else {
            st.line_width = w;
        }
    }
}

pub(super) fn gl_pixel_storei<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(pname) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(param) = args.get(1).int32_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        let mut st = rc.borrow_mut();
        match pname {
            0x0D05 => st.pack_alignment = param,
            0x0CF5 => st.unpack_alignment = param,
            0x9240 => st.unpack_flip_y = param != 0,
            0x9241 => st.unpack_premultiply_alpha = param != 0,
            0x9243 => st.unpack_colorspace_conversion = param as u32,
            _ => {}
        }
    }
}

pub(super) fn gl_drawing_buffer_storage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(fmt) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(w) = args.get(1).uint32_value(scope) else {
        return;
    };
    let Some(h) = args.get(2).uint32_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        let mut st = rc.borrow_mut();
        st.drawing_buffer_format = fmt;
        st.custom_storage_dims = true;
        st.width = w.min(MAX_WEBGL_DIM);
        st.height = h.min(MAX_WEBGL_DIM);
        st.canvas_id = -1;
    }
}

pub(super) fn gl_make_xr_compatible<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        rc.borrow_mut().attrs.xr_compatible = true;
    }
    if let Some(resolver) = v8::PromiseResolver::new(scope) {
        let undef = v8::undefined(scope);
        resolver.resolve(scope, undef.into());
        rv.set(resolver.get_promise(scope).into());
    }
}

pub(super) fn gl_get_buffer_parameter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some(target) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(pname) = args.get(1).uint32_value(scope) else {
        return;
    };
    let st = rc.borrow();
    let bid = match target {
        0x8892 => st.bound_array_buffer,
        0x8893 => st.bound_element_buffer,
        _ => None,
    };
    let Some(rec) = bid.and_then(|id| st.buffers.get(&id)) else {
        rv.set_null();
        return;
    };
    match pname {
        0x8764 => rv.set_int32(rec.size as i32), // BUFFER_SIZE
        0x8765 => rv.set_uint32(rec.usage),      // BUFFER_USAGE
        _ => rv.set_null(),
    }
}

pub(super) fn gl_get_vertex_attrib_offset<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(0);
}

pub(super) fn gl_return_null<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

pub(super) fn gl_noop<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}
