//! Native V8 implementations of all 16 non-context WebGL interfaces
//! (`InterfaceId 182, 185..=199`, all `[Exposed=(Window,Worker)]`, Chrome 148):
//! - `WebGLObject` (`182`, illegal ctor, parent `None`)
//! - 11 `WebGLObject` subclasses (`189..=199`): `WebGLBuffer`,
//!   `WebGLFramebuffer`, `WebGLProgram`, `WebGLQuery`, `WebGLRenderbuffer`,
//!   `WebGLSampler`, `WebGLShader`, `WebGLSync`, `WebGLTexture`,
//!   `WebGLTransformFeedback`, `WebGLVertexArrayObject`
//! - `WebGLActiveInfo` (`185`: `size`, `type`, `name`)
//! - `WebGLShaderPrecisionFormat` (`186`: `rangeMin`, `rangeMax`, `precision`)
//! - `WebGLUniformLocation` (`187`)
//! - `WebGLContextEvent` (`188`, constructable len 1, parent `Event`, `statusMessage`)

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use crate::js_runtime::webidl::builder::{
    get_private, require_construct_call, set_private, throw_type_error, to_rust_string,
    try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::events::{current_timestamp, EventExtra, EventState};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_WCE_STATUS_MSG: &str = "__bo_wce_status_msg__";

/// Pure-POD handle identity stored for every `WebGLObject` subclass instance.
#[derive(Debug, Clone)]
pub(super) struct WebGlHandleData {
    pub ctx_id: u64,
    pub handle_id: u32,
}

/// Pure-POD data stored for `WebGLActiveInfo`.
#[derive(Debug, Clone)]
pub(super) struct ActiveInfoData {
    pub size: i32,
    pub gl_type: u32,
    pub name: String,
}

/// Pure-POD data stored for `WebGLShaderPrecisionFormat`.
#[derive(Debug, Clone)]
pub(super) struct ShaderPrecisionData {
    pub range_min: i32,
    pub range_max: i32,
    pub precision: i32,
}

/// Opaque marker stored in `WebIdlStore` for `WebGLUniformLocation`.
struct UniformLocationMarker;

/// Construct a native `WebGLObject` subclass handle (`WebGLBuffer`,
/// `WebGLShader`, `WebGLProgram`, etc.) owned by `ctx_id`.
pub(super) fn new_webgl_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iface: InterfaceId,
    ctx_id: u64,
    handle_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        iface,
        Rc::new(RefCell::new(WebGlHandleData { ctx_id, handle_id })),
    )
}

/// Extract `(ctx_id, handle_id)` from a specific `WebGLObject` subclass value.
pub(super) fn extract_handle_id(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    iface: InterfaceId,
) -> Option<(u64, u32)> {
    let rc = WebIdlStore::clone_rc::<WebGlHandleData>(scope, val, iface)?;
    let d = rc.borrow();
    Some((d.ctx_id, d.handle_id))
}

/// Construct a native `WebGLShaderPrecisionFormat` instance.
pub(super) fn new_shader_precision<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range_min: i32,
    range_max: i32,
    precision: i32,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::WebGlShaderPrecisionFormat,
        Rc::new(RefCell::new(ShaderPrecisionData {
            range_min,
            range_max,
            precision,
        })),
    )
}

/// Construct a native `WebGLActiveInfo` instance.
pub(super) fn new_active_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    size: i32,
    gl_type: u32,
    name: String,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::WebGlActiveInfo,
        Rc::new(RefCell::new(ActiveInfoData {
            size,
            gl_type,
            name,
        })),
    )
}

/// Construct a native `WebGLUniformLocation` instance.
pub(super) fn new_uniform_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::WebGlUniformLocation,
        Rc::new(RefCell::new(UniformLocationMarker)),
    )
}

fn active_info_get_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<ActiveInfoData>(
        scope,
        args.this().into(),
        InterfaceId::WebGlActiveInfo,
    ) {
        rv.set_int32(rc.borrow().size);
    }
}

fn active_info_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<ActiveInfoData>(
        scope,
        args.this().into(),
        InterfaceId::WebGlActiveInfo,
    ) {
        rv.set_uint32(rc.borrow().gl_type);
    }
}

fn active_info_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<ActiveInfoData>(
        scope,
        args.this().into(),
        InterfaceId::WebGlActiveInfo,
    ) {
        let name = rc.borrow().name.clone();
        if let Some(s) = v8_str(scope, &name) {
            rv.set(s.into());
        }
    }
}

fn spf_get_range_min<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<ShaderPrecisionData>(
        scope,
        args.this().into(),
        InterfaceId::WebGlShaderPrecisionFormat,
    ) {
        rv.set_int32(rc.borrow().range_min);
    }
}

fn spf_get_range_max<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<ShaderPrecisionData>(
        scope,
        args.this().into(),
        InterfaceId::WebGlShaderPrecisionFormat,
    ) {
        rv.set_int32(rc.borrow().range_max);
    }
}

fn spf_get_precision<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<ShaderPrecisionData>(
        scope,
        args.this().into(),
        InterfaceId::WebGlShaderPrecisionFormat,
    ) {
        rv.set_int32(rc.borrow().precision);
    }
}

fn context_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "WebGLContextEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'WebGLContextEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut bubbles = false;
    let mut cancelable = false;
    let mut composed = false;
    let mut status_message = String::new();

    if args.length() >= 2 {
        let init_val = args.get(1);
        if !init_val.is_undefined() && !init_val.is_null() {
            let Ok(init_obj) = v8::Local::<v8::Object>::try_from(init_val) else {
                throw_type_error(
                    scope,
                    "Failed to construct 'WebGLContextEvent': The provided value is not of type 'WebGLContextEventInit'.",
                );
                return;
            };
            let Ok(b) = try_get_prop(scope, init_obj, "bubbles") else {
                return;
            };
            if !b.is_undefined() {
                bubbles = b.boolean_value(scope);
            }
            let Ok(c) = try_get_prop(scope, init_obj, "cancelable") else {
                return;
            };
            if !c.is_undefined() {
                cancelable = c.boolean_value(scope);
            }
            let Ok(co) = try_get_prop(scope, init_obj, "composed") else {
                return;
            };
            if !co.is_undefined() {
                composed = co.boolean_value(scope);
            }
            let Ok(sm) = try_get_prop(scope, init_obj, "statusMessage") else {
                return;
            };
            if !sm.is_undefined() {
                let Some(s) = to_rust_string(scope, sm) else {
                    return;
                };
                status_message = s;
            }
        }
    }

    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        ev_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::Base,
    )));
    let this = args.this();
    WebIdlStore::wrap(scope, this, InterfaceId::WebGlContextEvent, state);
    if let Some(msg_v) = v8_str(scope, &status_message) {
        set_private(scope, this, PRIV_WCE_STATUS_MSG, msg_v.into());
    }
}

fn context_event_get_status_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_WCE_STATUS_MSG)
        .filter(|v| !v.is_undefined() && v.is_string())
    {
        rv.set(v);
    } else if let Some(empty) = v8_str(scope, "") {
        rv.set(empty.into());
    }
}

/// Install `WebGLObject`, all 11 `WebGLObject` handle subclasses,
/// `WebGLActiveInfo`, `WebGLShaderPrecisionFormat`, `WebGLUniformLocation`,
/// and `WebGLContextEvent`.
pub(super) fn install_handles(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::WebGlObject).finish();

    for id in [
        InterfaceId::WebGlBuffer,
        InterfaceId::WebGlFramebuffer,
        InterfaceId::WebGlProgram,
        InterfaceId::WebGlQuery,
        InterfaceId::WebGlRenderbuffer,
        InterfaceId::WebGlSampler,
        InterfaceId::WebGlShader,
        InterfaceId::WebGlSync,
        InterfaceId::WebGlTexture,
        InterfaceId::WebGlTransformFeedback,
        InterfaceId::WebGlVertexArrayObject,
    ] {
        InterfaceBuilder::illegal_constructor(scope, id)
            .inherit(InterfaceId::WebGlObject)
            .finish();
    }

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::WebGlActiveInfo)
        .getter("size", active_info_get_size)
        .getter("type", active_info_get_type)
        .getter("name", active_info_get_name)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::WebGlShaderPrecisionFormat)
        .getter("rangeMin", spf_get_range_min)
        .getter("rangeMax", spf_get_range_max)
        .getter("precision", spf_get_precision)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::WebGlUniformLocation).finish();

    InterfaceBuilder::new(scope, InterfaceId::WebGlContextEvent, context_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("statusMessage", context_event_get_status_message)
        .finish();
}
