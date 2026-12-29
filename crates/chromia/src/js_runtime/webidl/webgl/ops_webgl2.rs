//! WebGL 2.0-specific handle & query callbacks (`WebGLQuery`, `WebGLSampler`,
//! `WebGLSync`, `WebGLTransformFeedback`, `WebGLVertexArrayObject`, uniform
//! blocks, and WebGL 2.0 buffer/sync/internalformat queries).

use deno_core::v8;

use super::handles::{extract_handle_id, new_webgl_handle};
use super::state::{clone_ctx_state, PRIV_BIND_TFO, PRIV_BIND_VAO};
use crate::js_runtime::webidl::builder::{delete_private, set_private};
use crate::js_runtime::webidl::store::InterfaceId;

// ---------------------------------------------------------------------------
// Queries (WebGLQuery)
// ---------------------------------------------------------------------------

pub(super) fn gl2_create_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let allocated = {
        let mut st = rc.borrow_mut();
        let len = st.queries.len();
        st.alloc_id(len).map(|id| {
            st.queries.insert(id);
            (st.ctx_id, id)
        })
    };
    if let Some((ctx_id, id)) = allocated {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlQuery, ctx_id, id) {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl2_delete_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    if let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlQuery) {
        let mut st = rc.borrow_mut();
        if st.ctx_id == cid {
            st.queries.remove(&id);
        }
    }
}

pub(super) fn gl2_is_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ok =
        extract_handle_id(scope, args.get(0), InterfaceId::WebGlQuery).is_some_and(|(cid, id)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.queries.contains(&id)
        });
    rv.set_bool(ok);
}

pub(super) fn gl2_get_query_parameter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(pname) = args.get(1).uint32_value(scope) else {
        return;
    };
    match pname {
        0x8867 => rv.set_bool(true), // QUERY_RESULT_AVAILABLE
        0x8866 => rv.set_uint32(0),  // QUERY_RESULT
        _ => rv.set_null(),
    }
}

// ---------------------------------------------------------------------------
// Samplers (WebGLSampler)
// ---------------------------------------------------------------------------

pub(super) fn gl2_create_sampler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let allocated = {
        let mut st = rc.borrow_mut();
        let len = st.samplers.len();
        st.alloc_id(len).map(|id| {
            st.samplers.insert(id);
            (st.ctx_id, id)
        })
    };
    if let Some((ctx_id, id)) = allocated {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlSampler, ctx_id, id) {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl2_delete_sampler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    if let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlSampler) {
        let mut st = rc.borrow_mut();
        if st.ctx_id == cid {
            st.samplers.remove(&id);
        }
    }
}

pub(super) fn gl2_is_sampler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ok = extract_handle_id(scope, args.get(0), InterfaceId::WebGlSampler).is_some_and(
        |(cid, id)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.samplers.contains(&id)
        },
    );
    rv.set_bool(ok);
}

// ---------------------------------------------------------------------------
// Sync objects (WebGLSync)
// ---------------------------------------------------------------------------

pub(super) fn gl2_fence_sync<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let Some(cond) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(flags) = args.get(1).uint32_value(scope) else {
        return;
    };
    if cond != 0x9117 || flags != 0 {
        // SYNC_GPU_COMMANDS_COMPLETE = 0x9117, flags must be 0
        rc.borrow_mut()
            .record_error(if flags != 0 { 0x0501 } else { 0x0500 });
        rv.set_null();
        return;
    }
    let allocated = {
        let mut st = rc.borrow_mut();
        let len = st.syncs.len();
        st.alloc_id(len).map(|id| {
            st.syncs.insert(id);
            (st.ctx_id, id)
        })
    };
    if let Some((ctx_id, id)) = allocated {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlSync, ctx_id, id) {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl2_delete_sync<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    if let Some((cid, id)) = extract_handle_id(scope, args.get(0), InterfaceId::WebGlSync) {
        let mut st = rc.borrow_mut();
        if st.ctx_id == cid {
            st.syncs.remove(&id);
        }
    }
}

pub(super) fn gl2_is_sync<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ok =
        extract_handle_id(scope, args.get(0), InterfaceId::WebGlSync).is_some_and(|(cid, id)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.syncs.contains(&id)
        });
    rv.set_bool(ok);
}

pub(super) fn gl2_client_wait_sync<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(0x911A); // ALREADY_SIGNALED
}

pub(super) fn gl2_get_sync_parameter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(pname) = args.get(1).uint32_value(scope) else {
        return;
    };
    match pname {
        0x9111 => rv.set_uint32(0x9117), // OBJECT_TYPE -> SYNC_FENCE
        0x9114 => rv.set_uint32(0x9119), // SYNC_STATUS -> SIGNALED
        0x9113 => rv.set_uint32(0x9117), // SYNC_CONDITION -> SYNC_GPU_COMMANDS_COMPLETE
        0x9115 => rv.set_uint32(0),      // SYNC_FLAGS
        _ => rv.set_null(),
    }
}

// ---------------------------------------------------------------------------
// Transform Feedback (WebGLTransformFeedback)
// ---------------------------------------------------------------------------

pub(super) fn gl2_create_transform_feedback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let allocated = {
        let mut st = rc.borrow_mut();
        let len = st.transform_feedbacks.len();
        st.alloc_id(len).map(|id| {
            st.transform_feedbacks.insert(id);
            (st.ctx_id, id)
        })
    };
    if let Some((ctx_id, id)) = allocated {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlTransformFeedback, ctx_id, id)
        {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl2_delete_transform_feedback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    if let Some((cid, id)) =
        extract_handle_id(scope, args.get(0), InterfaceId::WebGlTransformFeedback)
    {
        let unbind = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid {
                st.transform_feedbacks.remove(&id);
                if st.bound_transform_feedback == Some(id) {
                    st.bound_transform_feedback = None;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if unbind {
            delete_private(scope, this, PRIV_BIND_TFO);
        }
    }
}

pub(super) fn gl2_is_transform_feedback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ok = extract_handle_id(scope, args.get(0), InterfaceId::WebGlTransformFeedback)
        .is_some_and(|(cid, id)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.transform_feedbacks.contains(&id)
        });
    rv.set_bool(ok);
}

pub(super) fn gl2_bind_transform_feedback<'s>(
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
        rc.borrow_mut().bound_transform_feedback = None;
        delete_private(scope, this, PRIV_BIND_TFO);
    } else if let Some((cid, id)) =
        extract_handle_id(scope, arg, InterfaceId::WebGlTransformFeedback)
    {
        let ok = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid && st.transform_feedbacks.contains(&id) {
                st.bound_transform_feedback = Some(id);
                true
            } else {
                false
            }
        };
        if ok {
            set_private(scope, this, PRIV_BIND_TFO, arg);
        }
    }
}

// ---------------------------------------------------------------------------
// Vertex Array Objects (WebGLVertexArrayObject)
// ---------------------------------------------------------------------------

pub(super) fn gl2_create_vertex_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let allocated = {
        let mut st = rc.borrow_mut();
        let len = st.vertex_arrays.len();
        st.alloc_id(len).map(|id| {
            st.vertex_arrays.insert(id);
            (st.ctx_id, id)
        })
    };
    if let Some((ctx_id, id)) = allocated {
        if let Some(obj) = new_webgl_handle(scope, InterfaceId::WebGlVertexArrayObject, ctx_id, id)
        {
            rv.set(obj.into());
            return;
        }
    }
    rv.set_null();
}

pub(super) fn gl2_delete_vertex_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = clone_ctx_state(scope, this) else {
        return;
    };
    if let Some((cid, id)) =
        extract_handle_id(scope, args.get(0), InterfaceId::WebGlVertexArrayObject)
    {
        let unbind = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid {
                st.vertex_arrays.remove(&id);
                if st.bound_vertex_array == Some(id) {
                    st.bound_vertex_array = None;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if unbind {
            delete_private(scope, this, PRIV_BIND_VAO);
        }
    }
}

pub(super) fn gl2_is_vertex_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_ctx_state(scope, args.this()) else {
        return;
    };
    let ok = extract_handle_id(scope, args.get(0), InterfaceId::WebGlVertexArrayObject)
        .is_some_and(|(cid, id)| {
            let st = rc.borrow();
            st.ctx_id == cid && st.vertex_arrays.contains(&id)
        });
    rv.set_bool(ok);
}

pub(super) fn gl2_bind_vertex_array<'s>(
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
        rc.borrow_mut().bound_vertex_array = None;
        delete_private(scope, this, PRIV_BIND_VAO);
    } else if let Some((cid, id)) =
        extract_handle_id(scope, arg, InterfaceId::WebGlVertexArrayObject)
    {
        let ok = {
            let mut st = rc.borrow_mut();
            if st.ctx_id == cid && st.vertex_arrays.contains(&id) {
                st.bound_vertex_array = Some(id);
                true
            } else {
                false
            }
        };
        if ok {
            set_private(scope, this, PRIV_BIND_VAO, arg);
        }
    }
}

// ---------------------------------------------------------------------------
// WebGL 2.0 index/block queries
// ---------------------------------------------------------------------------

pub(super) fn gl2_get_uniform_block_index<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(0xFFFF_FFFF); // INVALID_INDEX
}

pub(super) fn gl2_get_frag_data_location<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(-1);
}
