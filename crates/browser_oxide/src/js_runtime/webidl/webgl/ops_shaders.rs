//! Stateful WebGL 1.0 shader and program operations (`WebGLShader`,
//! `WebGLProgram`, `WebGLActiveInfo`, `WebGLUniformLocation`).

use deno_core::v8;

use super::handles::{extract_handle_id, new_active_info, new_uniform_location, new_webgl_handle};
use super::state::{
    clone_ctx_state, ProgramRecord, ShaderRecord, MAX_ATTRIB_LOCATIONS_PER_PROGRAM,
    MAX_SHADER_SOURCE_BYTES, MAX_TOTAL_SHADER_SOURCE_BYTES, PRIV_BIND_PROGRAM,
};
use crate::js_runtime::webidl::builder::{delete_private, set_private, to_rust_string, v8_str};
use crate::js_runtime::webidl::store::InterfaceId;

// ---------------------------------------------------------------------------
// Shaders
// ---------------------------------------------------------------------------

pub(super) fn gl_create_shader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some(shader_type) = args.get(0).uint32_value(scope) else {
        return;
    };
    if shader_type != 0x8B30 && shader_type != 0x8B31 {
        rc.borrow_mut().record_error(0x0500); // INVALID_ENUM
        rv.set_null();
        return;
    }
    let allocated = {
        let mut st = rc.borrow_mut();
        let len = st.shaders.len();
        st.alloc_id(len).map(|id| {
            st.shaders.insert(
                id,
                ShaderRecord {
                    shader_type,
                    source: String::new(),
                    compiled: false,
                    deleted: false,
                },
            );
            (st.ctx_id, id)
        })
    };
    if let Some((ctx_id, id)) = allocated {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlShader, ctx_id, id) {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl_delete_shader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    if let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlShader) {
        let mut st = rc.borrow_mut();
        if st.ctx_id == cid {
            let freed = if let Some(sh) = st.shaders.get_mut(&id) {
                sh.deleted = true;
                let len = sh.source.len();
                sh.source.clear();
                sh.source.shrink_to_fit();
                len
            } else {
                0
            };
            st.total_shader_source_bytes = st.total_shader_source_bytes.saturating_sub(freed);
            st.maybe_prune_shader(id);
        }
    }
}

pub(super) fn gl_is_shader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ok =
        extract_handle_id(scope, args.get(0), InterfaceId::WebGlShader).is_some_and(|(cid, id)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.shaders.get(&id).is_some_and(|s| !s.deleted)
        });
    rv.set_bool(ok);
}

pub(super) fn gl_shader_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some(src) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    if src.len() > MAX_SHADER_SOURCE_BYTES {
        rc.borrow_mut().record_error(0x0505);
        return;
    }
    if let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlShader) {
        let mut st = rc.borrow_mut();
        if st.ctx_id == cid {
            if let Some(old_len) = st.shaders.get(&id).map(|s| s.source.len()) {
                let next_total = st
                    .total_shader_source_bytes
                    .saturating_sub(old_len)
                    .saturating_add(src.len());
                if next_total > MAX_TOTAL_SHADER_SOURCE_BYTES {
                    st.record_error(0x0505);
                    return;
                }
                if let Some(sh) = st.shaders.get_mut(&id) {
                    sh.source = src;
                    st.total_shader_source_bytes = next_total;
                }
            }
        }
    }
}

pub(super) fn gl_get_shader_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let src_opt =
        extract_handle_id(scope, args.get(0), InterfaceId::WebGlShader).and_then(|(cid, id)| {
            let st = rc.borrow();
            if st.ctx_id == cid {
                st.shaders.get(&id).map(|s| s.source.clone())
            } else {
                None
            }
        });
    if let Some(src) = src_opt {
        if let Some(s) = v8_str(scope, &src) {
            rv.set(s.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl_compile_shader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    if let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlShader) {
        let mut st = rc.borrow_mut();
        if st.ctx_id == cid {
            if let Some(sh) = st.shaders.get_mut(&id) {
                sh.compiled = true;
            }
        }
    }
}

pub(super) fn gl_get_shader_parameter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some(pname) = args.get(1).uint32_value(scope) else {
        return;
    };
    let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlShader) else {
        rv.set_null();
        return;
    };
    let st = rc.borrow();
    if st.ctx_id != cid {
        rv.set_null();
        return;
    }
    let Some(sh) = st.shaders.get(&id) else {
        rv.set_null();
        return;
    };
    match pname {
        0x8B4F => rv.set_uint32(sh.shader_type), // SHADER_TYPE
        0x8B80 => rv.set_bool(sh.deleted),       // DELETE_STATUS
        0x8B81 => rv.set_bool(sh.compiled),      // COMPILE_STATUS
        _ => rv.set_null(),
    }
}

pub(super) fn gl_get_shader_info_log<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

// ---------------------------------------------------------------------------
// Programs
// ---------------------------------------------------------------------------

pub(super) fn gl_create_program<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let allocated = {
        let mut st = rc.borrow_mut();
        let len = st.programs.len();
        st.alloc_id(len).map(|id| {
            st.programs.insert(id, ProgramRecord::default());
            (st.ctx_id, id)
        })
    };
    if let Some((ctx_id, id)) = allocated {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlProgram, ctx_id, id) {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl_delete_program<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    if let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram) {
        let unbind_prog = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid {
                let detached = st
                    .programs
                    .remove(&id)
                    .map(|p| p.attached_shaders)
                    .unwrap_or_default();
                for sid in detached {
                    st.maybe_prune_shader(sid);
                }
                if st.current_program == Some(id) {
                    st.current_program = None;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if unbind_prog {
            delete_private(scope, this, PRIV_BIND_PROGRAM);
        }
    }
}

pub(super) fn gl_is_program<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ok = extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram).is_some_and(
        |(cid, id)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.programs.get(&id).is_some_and(|p| !p.deleted)
        },
    );
    rv.set_bool(ok);
}

pub(super) fn gl_attach_shader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some((pcid, pid)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram) else {
        return;
    };
    let Some((scid, sid)) = extract_handle_id(scope, args.get(1), InterfaceId::WebGlShader) else {
        return;
    };
    let mut st = rc.borrow_mut();
    if st.ctx_id == pcid && st.ctx_id == scid && st.shaders.contains_key(&sid) {
        if let Some(pr) = st.programs.get_mut(&pid) {
            if !pr.attached_shaders.contains(&sid) {
                pr.attached_shaders.push(sid);
            }
        }
    }
}

pub(super) fn gl_detach_shader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some((pcid, pid)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram) else {
        return;
    };
    let Some((scid, sid)) = extract_handle_id(scope, args.get(1), InterfaceId::WebGlShader) else {
        return;
    };
    let mut st = rc.borrow_mut();
    if st.ctx_id == pcid && st.ctx_id == scid {
        if let Some(pr) = st.programs.get_mut(&pid) {
            pr.attached_shaders.retain(|&x| x != sid);
        }
        st.maybe_prune_shader(sid);
    }
}

pub(super) fn gl_get_attached_shaders<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ids_opt =
        extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram).and_then(|(cid, pid)| {
            let st = rc.borrow();
            if st.ctx_id == cid {
                st.programs
                    .get(&pid)
                    .map(|p| (st.ctx_id, p.attached_shaders.clone()))
            } else {
                None
            }
        });
    let Some((ctx_id, ids)) = ids_opt else {
        rv.set_null();
        return;
    };
    let arr = v8::Array::new(scope, ids.len() as i32);
    for (idx, sid) in ids.into_iter().enumerate() {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlShader, ctx_id, sid) {
            arr.set_index(scope, idx as u32, obj.into());
        }
    }
    rv.set(arr.into());
}

pub(super) fn gl_link_program<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    if let Some((cid, pid)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram) {
        let mut st = rc.borrow_mut();
        if st.ctx_id == cid {
            if let Some(pr) = st.programs.get_mut(&pid) {
                pr.linked = true;
            }
        }
    }
}

pub(super) fn gl_validate_program<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    if let Some((cid, pid)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram) {
        let mut st = rc.borrow_mut();
        if st.ctx_id == cid {
            if let Some(pr) = st.programs.get_mut(&pid) {
                pr.validated = true;
            }
        }
    }
}

pub(super) fn gl_use_program<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    let arg = args.get(0);
    if arg.is_null() || arg.is_undefined() {
        rc.borrow_mut().current_program = None;
        delete_private(scope, this, PRIV_BIND_PROGRAM);
        return;
    }
    if let Some((cid, pid)) = extract_handle_id(scope, arg, InterfaceId::WebGlProgram) {
        let matched = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid && st.programs.contains_key(&pid) {
                st.current_program = Some(pid);
                true
            } else {
                false
            }
        };
        if matched {
            set_private(scope, this, PRIV_BIND_PROGRAM, arg);
        }
    }
}

pub(super) fn gl_get_program_parameter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some(pname) = args.get(1).uint32_value(scope) else {
        return;
    };
    let Some((cid, pid)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram) else {
        rv.set_null();
        return;
    };
    let st = rc.borrow();
    if st.ctx_id != cid {
        rv.set_null();
        return;
    }
    let Some(pr) = st.programs.get(&pid) else {
        rv.set_null();
        return;
    };
    match pname {
        0x8B80 => rv.set_bool(pr.deleted),   // DELETE_STATUS
        0x8B82 => rv.set_bool(pr.linked),    // LINK_STATUS
        0x8B83 => rv.set_bool(pr.validated), // VALIDATE_STATUS
        0x8B85 => rv.set_int32(pr.attached_shaders.len() as i32), // ATTACHED_SHADERS
        0x8B86 => rv.set_int32(pr.active_uniforms.len() as i32), // ACTIVE_UNIFORMS
        0x8B89 => rv.set_int32(pr.active_attribs.len() as i32), // ACTIVE_ATTRIBUTES
        _ => rv.set_null(),
    }
}

pub(super) fn gl_get_program_info_log<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

pub(super) fn gl_bind_attrib_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some(index) = args.get(1).int32_value(scope) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(2)) else {
        return;
    };
    if let Some((cid, pid)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram) {
        let mut st = rc.borrow_mut();
        if st.ctx_id == cid {
            if let Some(pr) = st.programs.get_mut(&pid) {
                if pr.attrib_locations.contains_key(&name)
                    || pr.attrib_locations.len() < MAX_ATTRIB_LOCATIONS_PER_PROGRAM
                {
                    pr.attrib_locations.insert(name, index);
                } else {
                    st.record_error(0x0501);
                }
            }
        }
    }
}

pub(super) fn gl_get_attrib_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    if let Some((cid, pid)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram) {
        let st = rc.borrow();
        if st.ctx_id == cid {
            if let Some(pr) = st.programs.get(&pid) {
                let loc = pr.attrib_locations.get(&name).copied().unwrap_or(0);
                rv.set_int32(loc);
                return;
            }
        }
    }
    rv.set_int32(-1);
}

pub(super) fn gl_get_uniform_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    if to_rust_string(scope, args.get(1)).is_none() {
        return;
    }
    let matched = extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram).is_some_and(
        |(cid, pid)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.programs.contains_key(&pid)
        },
    );
    if matched {
        if let Some(loc) = new_uniform_location(scope) {
            rv.set(loc.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl_get_active_attrib<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some(idx_u32) = args.get(1).uint32_value(scope) else {
        return;
    };
    let idx = idx_u32 as usize;
    let info =
        extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram).and_then(|(cid, pid)| {
            let st = rc.borrow();
            if st.ctx_id == cid {
                st.programs
                    .get(&pid)
                    .and_then(|p| p.active_attribs.get(idx).cloned())
            } else {
                None
            }
        });
    if let Some((name, size, ty)) = info {
        if let Some(obj) = new_active_info(scope, size, ty, name) {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl_get_active_uniform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some(idx_u32) = args.get(1).uint32_value(scope) else {
        return;
    };
    let idx = idx_u32 as usize;
    let info =
        extract_handle_id(scope, args.get(0), InterfaceId::WebGlProgram).and_then(|(cid, pid)| {
            let st = rc.borrow();
            if st.ctx_id == cid {
                st.programs
                    .get(&pid)
                    .and_then(|p| p.active_uniforms.get(idx).cloned())
            } else {
                None
            }
        });
    if let Some((name, size, ty)) = info {
        if let Some(obj) = new_active_info(scope, size, ty, name) {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}
