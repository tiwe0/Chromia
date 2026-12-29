//! Native V8 bindings installed on `HTMLCanvasElement.prototype` after DOM
//! bootstrap (`width`, `height`, `getContext`, `toDataURL`, `toBlob`,
//! `transferControlToOffscreen`).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global`.
//! - Every method and accessor brand-checks `this` (`<canvas>` element or
//!   `instanceof HTMLCanvasElement`) and throws Chrome-exact
//!   `TypeError: Failed to execute '...' on 'HTMLCanvasElement': Illegal invocation`.
//! - Cached contexts and transfer state live exclusively in `v8::Private` slots
//!   on the `<canvas>` element itself.

use deno_core::v8;

use super::context_state::new_context_2d;
use super::offscreen::{
    encode_canvas_png_bytes, new_bitmap_renderer_context, new_offscreen_canvas,
};
use super::{
    bump_canvas_generation, ensure_canvas_id, with_canvas2d, PRIV_CTX_2D, PRIV_CTX_BMP,
    PRIV_CTX_GL1, PRIV_CTX_GL2, PRIV_CTX_GPU, PRIV_OFFSCREEN_TRANSFERRED,
};
use crate::dom::node::NodeData;
use crate::dom::NodeId;
use crate::js_runtime::webidl::blob;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, throw_dom_exception, throw_type_error, to_rust_string,
    v8_str,
};
use crate::js_runtime::webidl::dom;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::{webgl, webgpu};

const PRIV_HTML_CTX_MODE: &str = "__bo_html_canvas_mode__";

/// Return `true` iff `obj` is a genuine `HTMLCanvasElement` (native
/// `InterfaceId::HtmlCanvasElement`, native `<canvas>` DOM element, or
/// prototype-chain descendant of `HTMLCanvasElement.prototype`).
pub(super) fn is_html_canvas_element(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> bool {
    if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::HtmlCanvasElement) {
        return true;
    }
    if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::Element) {
        if let Some(node_id) = dom::try_node_id(scope, obj.into()) {
            let is_canvas = dom::arena_ops::with_dom(scope, |arena| {
                let node = arena.get(NodeId::from_raw(node_id))?;
                match &node.data {
                    NodeData::Element(el) => Some(el.name.local.eq_ignore_ascii_case("canvas")),
                    _ => None,
                }
            })
            .flatten()
            .unwrap_or(false);
            if is_canvas {
                return true;
            }
        }
    }
    let global = scope.get_current_context().global(scope);
    let Some(ctor_val) = get_prop(scope, global, "HTMLCanvasElement") else {
        return false;
    };
    let Ok(ctor_obj) = v8::Local::<v8::Object>::try_from(ctor_val) else {
        return false;
    };
    let Some(target_proto) = get_prop(scope, ctor_obj, "prototype") else {
        return false;
    };
    if !target_proto.is_object() {
        return false;
    }
    let mut cur = obj.get_prototype(scope);
    for _ in 0..16 {
        let Some(pv) = cur else {
            break;
        };
        if pv.is_null() || pv.is_undefined() {
            break;
        }
        if pv.strict_equals(target_proto) {
            return true;
        }
        let Ok(po) = v8::Local::<v8::Object>::try_from(pv) else {
            break;
        };
        cur = po.get_prototype(scope);
    }
    false
}

fn require_html_canvas(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    method: &str,
) -> bool {
    if is_html_canvas_element(scope, this) {
        true
    } else {
        throw_type_error(
            scope,
            &format!("Failed to execute '{method}' on 'HTMLCanvasElement': Illegal invocation"),
        );
        false
    }
}

/// Read `(width, height)` for an `HTMLCanvasElement` directly from the DOM
/// arena's `width`/`height` attributes (defaulting to `300 x 150`).
pub(super) fn html_canvas_dimensions(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
) -> (u32, u32) {
    if let Some(node_id) = dom::try_node_id(scope, obj.into()) {
        if let Some((w, h)) = dom::arena_ops::with_dom(scope, |arena| {
            let w = dom::arena_ops::get_attr(arena, node_id, "width")
                .as_deref()
                .and_then(parse_non_negative_dim)
                .unwrap_or(300);
            let h = dom::arena_ops::get_attr(arena, node_id, "height")
                .as_deref()
                .and_then(parse_non_negative_dim)
                .unwrap_or(150);
            (w, h)
        }) {
            return (w, h);
        }
    }
    let w = get_prop(scope, obj, "width")
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(300);
    let h = get_prop(scope, obj, "height")
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(150);
    (w, h)
}

fn parse_non_negative_dim(raw: &str) -> Option<u32> {
    let s = raw.trim_start();
    let s = s.strip_prefix('+').unwrap_or(s);
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok()
}

fn define_proto_method(
    scope: &mut v8::PinScope,
    proto: v8::Local<v8::Object>,
    name: &str,
    length: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(func) = v8::Function::builder(cb)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let Some(key) = v8_str(scope, name) else {
        return;
    };
    func.set_name(key);
    let _ = proto.define_own_property(scope, key.into(), func.into(), v8::PropertyAttribute::NONE);
}

fn define_proto_accessor(
    scope: &mut v8::PinScope,
    proto: v8::Local<v8::Object>,
    name: &str,
    get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    set_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(getter) = v8::Function::builder(get_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gname) = v8_str(scope, &format!("get {name}")) {
        getter.set_name(gname);
    }
    let Some(setter) = v8::Function::builder(set_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(sname) = v8_str(scope, &format!("set {name}")) {
        setter.set_name(sname);
    }
    let Some(key) = v8_str(scope, name) else {
        return;
    };
    let mut desc = v8::PropertyDescriptor::new_from_get_set(getter.into(), setter.into());
    desc.set_enumerable(true);
    desc.set_configurable(true);
    let _ = proto.define_property(scope, key.into(), &desc);
}

/// Register native `InterfaceId::HtmlCanvasElement` (`HTMLElement` subclass)
/// directly on [`WebIdlStore`] so both main and child iframe realms receive a
/// genuine native `HTMLCanvasElement` constructor & prototype with V8 signature
/// checks and zero JS bootstrap patching.
pub(crate) fn install_html_canvas_element(scope: &mut v8::PinScope) {
    crate::js_runtime::webidl::builder::InterfaceBuilder::illegal_constructor(
        scope,
        InterfaceId::HtmlCanvasElement,
    )
    .inherit(InterfaceId::HtmlElement)
    .getter_setter("width", hc_get_width, hc_set_width)
    .getter_setter("height", hc_get_height, hc_set_height)
    .method("getContext", hc_get_context, 1)
    .method("toDataURL", hc_to_data_url, 0)
    .method("toBlob", hc_to_blob, 1)
    .method(
        "transferControlToOffscreen",
        hc_transfer_control_to_offscreen,
        0,
    )
    .finish();
}

/// Install native `HTMLCanvasElement.prototype` accessors and methods in the
/// current realm (no-op in Workers or once native `HtmlCanvasElement` is
/// registered by Wave 8).
pub(super) fn install_html_canvas_methods(scope: &mut v8::PinScope) {
    if WebIdlStore::get_template(scope, InterfaceId::HtmlCanvasElement).is_some() {
        return;
    }
    let global = scope.get_current_context().global(scope);
    let Some(ctor_val) = get_prop(scope, global, "HTMLCanvasElement") else {
        return;
    };
    let Ok(ctor_obj) = v8::Local::<v8::Object>::try_from(ctor_val) else {
        return;
    };
    let Some(proto_val) = get_prop(scope, ctor_obj, "prototype") else {
        return;
    };
    let Ok(proto) = v8::Local::<v8::Object>::try_from(proto_val) else {
        return;
    };

    define_proto_accessor(scope, proto, "width", hc_get_width, hc_set_width);
    define_proto_accessor(scope, proto, "height", hc_get_height, hc_set_height);
    define_proto_method(scope, proto, "getContext", 1, hc_get_context);
    define_proto_method(scope, proto, "toDataURL", 0, hc_to_data_url);
    define_proto_method(scope, proto, "toBlob", 1, hc_to_blob);
    define_proto_method(
        scope,
        proto,
        "transferControlToOffscreen",
        0,
        hc_transfer_control_to_offscreen,
    );
}

// ============================================================================
// HTMLCanvasElement.prototype accessors & methods
// ============================================================================

fn hc_get_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_html_canvas(scope, args.this(), "width") {
        return;
    }
    let (w, _) = html_canvas_dimensions(scope, args.this());
    rv.set_uint32(w);
}

fn hc_set_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_html_canvas(scope, this, "width") {
        return;
    }
    if get_private(scope, this, PRIV_OFFSCREEN_TRANSFERRED).is_some_and(|v| v.boolean_value(scope))
    {
        throw_dom_exception(
            scope,
            "Failed to set the 'width' property on 'HTMLCanvasElement': Cannot resize canvas after call to transferControlToOffscreen().",
            "InvalidStateError",
        );
        return;
    }
    let Some(w) = args.get(0).uint32_value(scope) else {
        return;
    };
    set_canvas_attr(scope, this, "width", &w.to_string());
    bump_canvas_generation(scope, this);
}

fn hc_get_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_html_canvas(scope, args.this(), "height") {
        return;
    }
    let (_, h) = html_canvas_dimensions(scope, args.this());
    rv.set_uint32(h);
}

fn hc_set_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_html_canvas(scope, this, "height") {
        return;
    }
    if get_private(scope, this, PRIV_OFFSCREEN_TRANSFERRED).is_some_and(|v| v.boolean_value(scope))
    {
        throw_dom_exception(
            scope,
            "Failed to set the 'height' property on 'HTMLCanvasElement': Cannot resize canvas after call to transferControlToOffscreen().",
            "InvalidStateError",
        );
        return;
    }
    let Some(h) = args.get(0).uint32_value(scope) else {
        return;
    };
    set_canvas_attr(scope, this, "height", &h.to_string());
    bump_canvas_generation(scope, this);
}

fn set_canvas_attr(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, attr: &str, val: &str) {
    if let Some(node_id) = dom::try_node_id(scope, obj.into()) {
        dom::element_attrs::set_attribute_internal(scope, obj, node_id, attr, val.to_string());
    }
}

fn current_mode(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> Option<String> {
    get_private(scope, obj, PRIV_HTML_CTX_MODE)
        .filter(|v| v.is_string())
        .and_then(|v| to_rust_string(scope, v))
}

fn set_mode(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, mode: &str) {
    if let Some(s) = v8_str(scope, mode) {
        set_private(scope, obj, PRIV_HTML_CTX_MODE, s.into());
    }
}

fn hc_get_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_html_canvas(scope, this, "getContext") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getContext' on 'HTMLCanvasElement': 1 argument required, but only 0 present.",
        );
        return;
    }
    if get_private(scope, this, PRIV_OFFSCREEN_TRANSFERRED).is_some_and(|v| v.boolean_value(scope))
    {
        throw_dom_exception(
            scope,
            "Failed to execute 'getContext' on 'HTMLCanvasElement': Cannot get context from a canvas that has transferred its control to offscreen.",
            "InvalidStateError",
        );
        return;
    }
    let Some(ctx_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let opts = if args.length() >= 2 && !args.get(1).is_undefined() {
        Some(args.get(1))
    } else {
        None
    };
    let mode = current_mode(scope, this);

    match ctx_type.as_str() {
        "2d" => {
            if mode.as_deref().is_some_and(|m| m != "2d") {
                rv.set_null();
                return;
            }
            if let Some(existing) = get_private(scope, this, PRIV_CTX_2D) {
                if existing.is_object() {
                    rv.set(existing);
                    return;
                }
            }
            match new_context_2d(scope, InterfaceId::CanvasRenderingContext2D, this, opts) {
                Ok(Some(ctx)) => {
                    set_mode(scope, this, "2d");
                    set_private(scope, this, PRIV_CTX_2D, ctx.into());
                    rv.set(ctx.into());
                }
                Ok(None) => rv.set_null(),
                Err(()) => {}
            }
        }
        "webgl" | "experimental-webgl" => {
            if mode.as_deref().is_some_and(|m| m != "webgl") {
                rv.set_null();
                return;
            }
            if let Some(existing) = get_private(scope, this, PRIV_CTX_GL1) {
                if existing.is_object() {
                    rv.set(existing);
                    return;
                }
            }
            let _ = ensure_canvas_id(scope, this);
            if let Some(gl) = webgl::new_webgl_context(scope, this, false, opts) {
                set_mode(scope, this, "webgl");
                set_private(scope, this, PRIV_CTX_GL1, gl.into());
                rv.set(gl.into());
            } else {
                rv.set_null();
            }
        }
        "webgl2" => {
            if mode.as_deref().is_some_and(|m| m != "webgl2") {
                rv.set_null();
                return;
            }
            if let Some(existing) = get_private(scope, this, PRIV_CTX_GL2) {
                if existing.is_object() {
                    rv.set(existing);
                    return;
                }
            }
            let _ = ensure_canvas_id(scope, this);
            if let Some(gl) = webgl::new_webgl_context(scope, this, true, opts) {
                set_mode(scope, this, "webgl2");
                set_private(scope, this, PRIV_CTX_GL2, gl.into());
                rv.set(gl.into());
            } else {
                rv.set_null();
            }
        }
        "bitmaprenderer" => {
            if mode.as_deref().is_some_and(|m| m != "bitmaprenderer") {
                rv.set_null();
                return;
            }
            if let Some(existing) = get_private(scope, this, PRIV_CTX_BMP) {
                if existing.is_object() {
                    rv.set(existing);
                    return;
                }
            }
            if let Some(ctx) = new_bitmap_renderer_context(scope, this) {
                set_mode(scope, this, "bitmaprenderer");
                set_private(scope, this, PRIV_CTX_BMP, ctx.into());
                rv.set(ctx.into());
            } else {
                rv.set_null();
            }
        }
        "webgpu" => {
            if mode.as_deref().is_some_and(|m| m != "webgpu") {
                rv.set_null();
                return;
            }
            if let Some(existing) = get_private(scope, this, PRIV_CTX_GPU) {
                if existing.is_object() {
                    rv.set(existing);
                    return;
                }
            }
            if let Some(ctx) = webgpu::new_gpu_canvas_context(scope, this) {
                set_mode(scope, this, "webgpu");
                set_private(scope, this, PRIV_CTX_GPU, ctx.into());
                rv.set(ctx.into());
            } else {
                rv.set_null();
            }
        }
        _ => rv.set_null(),
    }
}

fn hc_to_data_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_html_canvas(scope, this, "toDataURL") {
        return;
    }
    let url = ensure_canvas_id(scope, this)
        .and_then(|cid| with_canvas2d(scope, cid, |c| c.to_data_url_with_jitter()))
        .unwrap_or_else(|| "data:,".to_string());
    if let Some(s) = v8_str(scope, &url) {
        rv.set(s.into());
    }
}

fn to_blob_microtask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(cb_val) = payload.get_index(scope, 0) else {
        return;
    };
    let Ok(cb_fn) = v8::Local::<v8::Function>::try_from(cb_val) else {
        return;
    };
    let blob_val = payload
        .get_index(scope, 1)
        .unwrap_or_else(|| v8::null(scope).into());
    let recv = v8::undefined(scope).into();
    let _ = cb_fn.call(scope, recv, &[blob_val]);
}

fn hc_to_blob<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_html_canvas(scope, this, "toBlob") {
        return;
    }
    if args.length() < 1 || !args.get(0).is_function() {
        throw_type_error(
            scope,
            "Failed to execute 'toBlob' on 'HTMLCanvasElement': callback is not a function",
        );
        return;
    }
    let mime = if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Some(s) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        if s.is_empty() {
            "image/png".to_string()
        } else {
            s
        }
    } else {
        "image/png".to_string()
    };
    let blob_val: v8::Local<v8::Value> = match encode_canvas_png_bytes(scope, this) {
        Some(bytes) => blob::new_blob(scope, bytes, mime)
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into()),
        None => v8::null(scope).into(),
    };
    let payload = v8::Array::new(scope, 2);
    payload.set_index(scope, 0, args.get(0));
    payload.set_index(scope, 1, blob_val);
    if let Some(task) = v8::Function::builder(to_blob_microtask_cb)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        scope.enqueue_microtask(task);
    }
}

fn hc_transfer_control_to_offscreen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_html_canvas(scope, this, "transferControlToOffscreen") {
        return;
    }
    if get_private(scope, this, PRIV_OFFSCREEN_TRANSFERRED).is_some_and(|v| v.boolean_value(scope))
    {
        throw_dom_exception(
            scope,
            "Failed to execute 'transferControlToOffscreen' on 'HTMLCanvasElement': Cannot transfer control from a canvas for more than one time.",
            "InvalidStateError",
        );
        return;
    }
    if current_mode(scope, this).is_some() {
        throw_dom_exception(
            scope,
            "Failed to execute 'transferControlToOffscreen' on 'HTMLCanvasElement': Cannot transfer control from a canvas that has a rendering context.",
            "InvalidStateError",
        );
        return;
    }
    let (w, h) = html_canvas_dimensions(scope, this);
    let t = v8::Boolean::new(scope, true);
    set_private(scope, this, PRIV_OFFSCREEN_TRANSFERRED, t.into());
    if let Some(oc) = new_offscreen_canvas(scope, w, h) {
        rv.set(oc.into());
    }
}
