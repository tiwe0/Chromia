//! Stateful WebGL 1.0 buffer, texture, framebuffer, and renderbuffer
//! operations (`WebGLBuffer`, `WebGLTexture`, `WebGLFramebuffer`,
//! `WebGLRenderbuffer`).

use deno_core::v8;

use super::handles::{extract_handle_id, new_webgl_handle};
use super::state::{
    clone_ctx_state, BufferRecord, MAX_WEBGL_BUFFER_BYTES, PRIV_BIND_ARRAY_BUF, PRIV_BIND_ELEM_BUF,
    PRIV_BIND_FBO, PRIV_BIND_RBO, PRIV_BIND_TEX_2D, PRIV_BIND_TEX_CUBE,
};
use crate::js_runtime::webidl::builder::{delete_private, set_private};
use crate::js_runtime::webidl::store::InterfaceId;

// ---------------------------------------------------------------------------
// Buffers, Textures, Framebuffers, Renderbuffers
// ---------------------------------------------------------------------------

pub(super) fn gl_create_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let allocated = {
        let mut st = rc.borrow_mut();
        let len = st.buffers.len();
        st.alloc_id(len).map(|id| {
            st.buffers.insert(id, BufferRecord::default());
            (st.ctx_id, id)
        })
    };
    if let Some((ctx_id, id)) = allocated {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlBuffer, ctx_id, id) {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl_delete_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    if let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlBuffer) {
        let (unbind_arr, unbind_elem) = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid {
                st.buffers.remove(&id);
                let ua = st.bound_array_buffer == Some(id);
                if ua {
                    st.bound_array_buffer = None;
                }
                let ue = st.bound_element_buffer == Some(id);
                if ue {
                    st.bound_element_buffer = None;
                }
                (ua, ue)
            } else {
                (false, false)
            }
        };
        if unbind_arr {
            delete_private(scope, this, PRIV_BIND_ARRAY_BUF);
        }
        if unbind_elem {
            delete_private(scope, this, PRIV_BIND_ELEM_BUF);
        }
    }
}

pub(super) fn gl_is_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ok =
        extract_handle_id(scope, args.get(0), InterfaceId::WebGlBuffer).is_some_and(|(cid, id)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.buffers.contains_key(&id)
        });
    rv.set_bool(ok);
}

pub(super) fn gl_bind_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    let Some(target) = args.get(0).uint32_value(scope) else {
        return;
    };
    let slot = match target {
        0x8892 => PRIV_BIND_ARRAY_BUF,
        0x8893 => PRIV_BIND_ELEM_BUF,
        _ => return,
    };
    let arg = args.get(1);
    if arg.is_null() || arg.is_undefined() {
        let mut st = rc.borrow_mut();
        if target == 0x8892 {
            st.bound_array_buffer = None;
        } else {
            st.bound_element_buffer = None;
        }
        delete_private(scope, this, slot);
        return;
    }
    if let Some((cid, id)) = extract_handle_id(scope, arg, InterfaceId::WebGlBuffer) {
        let ok = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid && st.buffers.contains_key(&id) {
                if target == 0x8892 {
                    st.bound_array_buffer = Some(id);
                } else {
                    st.bound_element_buffer = Some(id);
                }
                true
            } else {
                false
            }
        };
        if ok {
            set_private(scope, this, slot, arg);
        }
    }
}

pub(super) fn gl_buffer_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some(target) = args.get(0).uint32_value(scope) else {
        return;
    };
    let data_arg = args.get(1);
    let Some(usage) = args.get(2).uint32_value(scope) else {
        return;
    };
    let byte_len = if let Ok(abv) = v8::Local::<v8::ArrayBufferView>::try_from(data_arg) {
        abv.byte_length()
    } else if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(data_arg) {
        ab.byte_length()
    } else if data_arg.is_number() {
        let Some(n) = data_arg.number_value(scope) else {
            return;
        };
        if n < 0.0 || !n.is_finite() {
            rc.borrow_mut().record_error(0x0501);
            return;
        }
        n as usize
    } else {
        0
    };
    if byte_len > MAX_WEBGL_BUFFER_BYTES {
        rc.borrow_mut().record_error(0x0505);
        return;
    }
    let mut st = rc.borrow_mut();
    let bid = match target {
        0x8892 => st.bound_array_buffer,
        0x8893 => st.bound_element_buffer,
        _ => None,
    };
    if let Some(rec) = bid.and_then(|id| st.buffers.get_mut(&id)) {
        rec.size = byte_len;
        rec.usage = usage;
    }
}

pub(super) fn gl_create_texture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let allocated = {
        let mut st = rc.borrow_mut();
        let len = st.textures.len();
        st.alloc_id(len).map(|id| {
            st.textures.insert(id);
            (st.ctx_id, id)
        })
    };
    if let Some((ctx_id, id)) = allocated {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlTexture, ctx_id, id) {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl_delete_texture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    if let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlTexture) {
        let (unbind_2d, unbind_cube) = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid {
                st.textures.remove(&id);
                let u2d = st.bound_texture_2d == Some(id);
                if u2d {
                    st.bound_texture_2d = None;
                }
                let ucb = st.bound_texture_cube == Some(id);
                if ucb {
                    st.bound_texture_cube = None;
                }
                (u2d, ucb)
            } else {
                (false, false)
            }
        };
        if unbind_2d {
            delete_private(scope, this, PRIV_BIND_TEX_2D);
        }
        if unbind_cube {
            delete_private(scope, this, PRIV_BIND_TEX_CUBE);
        }
    }
}

pub(super) fn gl_is_texture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ok = extract_handle_id(scope, args.get(0), InterfaceId::WebGlTexture).is_some_and(
        |(cid, id)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.textures.contains(&id)
        },
    );
    rv.set_bool(ok);
}

pub(super) fn gl_bind_texture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    let Some(target) = args.get(0).uint32_value(scope) else {
        return;
    };
    let slot = match target {
        0x0DE1 => PRIV_BIND_TEX_2D,
        0x8513 => PRIV_BIND_TEX_CUBE,
        _ => return,
    };
    let arg = args.get(1);
    if arg.is_null() || arg.is_undefined() {
        let mut st = rc.borrow_mut();
        if target == 0x0DE1 {
            st.bound_texture_2d = None;
        } else {
            st.bound_texture_cube = None;
        }
        delete_private(scope, this, slot);
    } else if let Some((cid, id)) = extract_handle_id(scope, arg, InterfaceId::WebGlTexture) {
        let ok = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid && st.textures.contains(&id) {
                if target == 0x0DE1 {
                    st.bound_texture_2d = Some(id);
                } else {
                    st.bound_texture_cube = Some(id);
                }
                true
            } else {
                false
            }
        };
        if ok {
            set_private(scope, this, slot, arg);
        }
    }
}

pub(super) fn gl_active_texture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(unit) = args.get(0).uint32_value(scope) else {
        return;
    };
    if let Some(rc) = clone_ctx_state(scope, args.this()) {
        if (0x84C0..=0x84DF).contains(&unit) {
            rc.borrow_mut().active_texture = unit;
        } else {
            rc.borrow_mut().record_error(0x0500);
        }
    }
}

pub(super) fn gl_create_framebuffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let allocated = {
        let mut st = rc.borrow_mut();
        let len = st.framebuffers.len();
        st.alloc_id(len).map(|id| {
            st.framebuffers.insert(id);
            (st.ctx_id, id)
        })
    };
    if let Some((ctx_id, id)) = allocated {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlFramebuffer, ctx_id, id) {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl_delete_framebuffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    if let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlFramebuffer) {
        let unbind = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid {
                st.framebuffers.remove(&id);
                if st.bound_framebuffer == Some(id) {
                    st.bound_framebuffer = None;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if unbind {
            delete_private(scope, this, PRIV_BIND_FBO);
        }
    }
}

pub(super) fn gl_is_framebuffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ok = extract_handle_id(scope, args.get(0), InterfaceId::WebGlFramebuffer).is_some_and(
        |(cid, id)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.framebuffers.contains(&id)
        },
    );
    rv.set_bool(ok);
}

pub(super) fn gl_bind_framebuffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    let arg = args.get(1);
    if arg.is_null() || arg.is_undefined() {
        rc.borrow_mut().bound_framebuffer = None;
        delete_private(scope, this, PRIV_BIND_FBO);
    } else if let Some((cid, id)) = extract_handle_id(scope, arg, InterfaceId::WebGlFramebuffer) {
        let ok = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid && st.framebuffers.contains(&id) {
                st.bound_framebuffer = Some(id);
                true
            } else {
                false
            }
        };
        if ok {
            set_private(scope, this, PRIV_BIND_FBO, arg);
        }
    }
}

pub(super) fn gl_create_renderbuffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let allocated = {
        let mut st = rc.borrow_mut();
        let len = st.renderbuffers.len();
        st.alloc_id(len).map(|id| {
            st.renderbuffers.insert(id);
            (st.ctx_id, id)
        })
    };
    if let Some((ctx_id, id)) = allocated {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlRenderbuffer, ctx_id, id) {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl_delete_renderbuffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    if let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlRenderbuffer) {
        let unbind = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid {
                st.renderbuffers.remove(&id);
                if st.bound_renderbuffer == Some(id) {
                    st.bound_renderbuffer = None;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if unbind {
            delete_private(scope, this, PRIV_BIND_RBO);
        }
    }
}

pub(super) fn gl_is_renderbuffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ok = extract_handle_id(scope, args.get(0), InterfaceId::WebGlRenderbuffer).is_some_and(
        |(cid, id)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.renderbuffers.contains(&id)
        },
    );
    rv.set_bool(ok);
}

pub(super) fn gl_bind_renderbuffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    let arg = args.get(1);
    if arg.is_null() || arg.is_undefined() {
        rc.borrow_mut().bound_renderbuffer = None;
        delete_private(scope, this, PRIV_BIND_RBO);
    } else if let Some((cid, id)) = extract_handle_id(scope, arg, InterfaceId::WebGlRenderbuffer) {
        let ok = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid && st.renderbuffers.contains(&id) {
                st.bound_renderbuffer = Some(id);
                true
            } else {
                false
            }
        };
        if ok {
            set_private(scope, this, PRIV_BIND_RBO, arg);
        }
    }
}
