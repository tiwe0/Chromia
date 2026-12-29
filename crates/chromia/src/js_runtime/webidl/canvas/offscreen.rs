//! Native V8 implementations of WHATWG HTML §4.12.5.1.18 `OffscreenCanvas`
//! (`InterfaceId::OffscreenCanvas = 179`, parent `EventTarget`) and
//! `ImageBitmapRenderingContext` (`InterfaceId::ImageBitmapRenderingContext = 181`),
//! both `[Exposed=(Window,Worker)]`.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::context_state::new_context_2d;
use super::{
    bump_canvas_generation, canvas_dimensions, ensure_canvas_id, with_canvas2d, with_canvas2d_mut,
    MAX_CANVAS_BYTES, MAX_CANVAS_DIM, PRIV_CTX_2D, PRIV_CTX_BMP, PRIV_CTX_CANVAS, PRIV_CTX_GL1,
    PRIV_CTX_GL2, PRIV_CTX_GPU,
};
use crate::js_runtime::webidl::blob;
use crate::js_runtime::webidl::builder::{
    get_private, make_rejected_promise, make_resolved_promise, require_construct_call, set_private,
    throw_dom_exception, throw_type_error, to_rust_string, try_get_opt_string, InterfaceBuilder,
};
use crate::js_runtime::webidl::clone_encoding::{
    new_image_bitmap, take_image_bitmap_for_transfer, ImageBitmapState,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::{webgl, webgpu};

const PRIV_ON_CONTEXT_LOST: &str = "__bo_offscreen_oncontextlost__";
const PRIV_ON_CONTEXT_RESTORED: &str = "__bo_offscreen_oncontextrestored__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContextMode {
    None,
    Ctx2D,
    WebGl1,
    WebGl2,
    BitmapRenderer,
    WebGpu,
}

struct OffscreenCanvasState {
    width: u32,
    height: u32,
    mode: ContextMode,
}

struct BitmapRendererState;

/// Register and install `OffscreenCanvas` (`179`) and
/// `ImageBitmapRenderingContext` (`181`) in the current realm.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::OffscreenCanvas, offscreen_ctor, 2)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("width", oc_get_width, oc_set_width)
        .getter_setter("height", oc_get_height, oc_set_height)
        .getter_setter("oncontextlost", oc_get_oncontextlost, oc_set_oncontextlost)
        .getter_setter(
            "oncontextrestored",
            oc_get_oncontextrestored,
            oc_set_oncontextrestored,
        )
        .method("getContext", oc_get_context, 1)
        .method("convertToBlob", oc_convert_to_blob, 0)
        .method("transferToImageBitmap", oc_transfer_to_image_bitmap, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ImageBitmapRenderingContext)
        .getter("canvas", bmp_get_canvas)
        .method("transferFromImageBitmap", bmp_transfer_from_image_bitmap, 1)
        .finish();
}

/// Construct a native `OffscreenCanvas(width, height)` directly from Rust
/// (used by `HTMLCanvasElement.prototype.transferControlToOffscreen`).
pub(super) fn new_offscreen_canvas<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    width: u32,
    height: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::OffscreenCanvas,
        Rc::new(RefCell::new(OffscreenCanvasState {
            width,
            height,
            mode: ContextMode::None,
        })),
    )
}

/// Return `(width, height)` if `obj` is a native `OffscreenCanvas`.
pub(super) fn offscreen_dimensions(
    scope: &v8::PinScope,
    obj: v8::Local<v8::Object>,
) -> Option<(u32, u32)> {
    let rc = WebIdlStore::clone_rc::<OffscreenCanvasState>(
        scope,
        obj.into(),
        InterfaceId::OffscreenCanvas,
    )?;
    let st = rc.borrow();
    Some((st.width, st.height))
}

/// Construct a native `ImageBitmapRenderingContext` bound to `canvas_obj`.
pub(super) fn new_bitmap_renderer_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas_obj: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let ctx = WebIdlStore::new_instance(
        scope,
        InterfaceId::ImageBitmapRenderingContext,
        BitmapRendererState,
    )?;
    set_private(scope, ctx, PRIV_CTX_CANVAS, canvas_obj.into());
    Some(ctx)
}

/// Encode `canvas_obj` (`HTMLCanvasElement` or `OffscreenCanvas`) to PNG bytes
/// consistent with `toDataURL()` (preserving per-profile canvas jitter).
pub(super) fn encode_canvas_png_bytes(
    scope: &mut v8::PinScope,
    canvas_obj: v8::Local<v8::Object>,
) -> Option<Vec<u8>> {
    let cid = ensure_canvas_id(scope, canvas_obj)?;
    let data_url = with_canvas2d(scope, cid, |c| c.to_data_url_with_jitter())?;
    let comma = data_url.find(',')?;
    let b64 = &data_url[comma + 1..];
    base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64).ok()
}

// ============================================================================
// OffscreenCanvas constructor & accessors
// ============================================================================

fn offscreen_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "OffscreenCanvas") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'OffscreenCanvas': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(width) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(height) = args.get(1).uint32_value(scope) else {
        return;
    };
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::OffscreenCanvas,
        Rc::new(RefCell::new(OffscreenCanvasState {
            width,
            height,
            mode: ContextMode::None,
        })),
    );
}

fn oc_get_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<OffscreenCanvasState>(
        scope,
        args.this().into(),
        InterfaceId::OffscreenCanvas,
    ) {
        rv.set_uint32(rc.borrow().width);
    }
}

fn oc_set_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<OffscreenCanvasState>(
        scope,
        args.this().into(),
        InterfaceId::OffscreenCanvas,
    ) else {
        return;
    };
    let Some(w) = args.get(0).uint32_value(scope) else {
        return;
    };
    rc.borrow_mut().width = w;
    bump_canvas_generation(scope, args.this());
}

fn oc_get_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<OffscreenCanvasState>(
        scope,
        args.this().into(),
        InterfaceId::OffscreenCanvas,
    ) {
        rv.set_uint32(rc.borrow().height);
    }
}

fn oc_set_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<OffscreenCanvasState>(
        scope,
        args.this().into(),
        InterfaceId::OffscreenCanvas,
    ) else {
        return;
    };
    let Some(h) = args.get(0).uint32_value(scope) else {
        return;
    };
    rc.borrow_mut().height = h;
    bump_canvas_generation(scope, args.this());
}

fn get_event_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    key: &str,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, obj, key) {
        rv.set(val);
    } else {
        rv.set_null();
    }
}

fn set_event_handler(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
    val: v8::Local<v8::Value>,
) {
    if val.is_function() {
        set_private(scope, obj, key, val);
    } else {
        let null_val = v8::null(scope).into();
        set_private(scope, obj, key, null_val);
    }
}

fn oc_get_oncontextlost<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_ON_CONTEXT_LOST, rv);
}
fn oc_set_oncontextlost<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_ON_CONTEXT_LOST, args.get(0));
}
fn oc_get_oncontextrestored<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_ON_CONTEXT_RESTORED, rv);
}
fn oc_set_oncontextrestored<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_ON_CONTEXT_RESTORED, args.get(0));
}

// ============================================================================
// OffscreenCanvas methods
// ============================================================================

fn oc_get_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getContext' on 'OffscreenCanvas': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(rc) = WebIdlStore::clone_rc::<OffscreenCanvasState>(
        scope,
        args.this().into(),
        InterfaceId::OffscreenCanvas,
    ) else {
        return;
    };
    let Some(ctx_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let opts = if args.length() >= 2 && !args.get(1).is_undefined() {
        Some(args.get(1))
    } else {
        None
    };
    let this = args.this();
    let cur_mode = rc.borrow().mode;

    match ctx_type.as_str() {
        "2d" => {
            if !matches!(cur_mode, ContextMode::None | ContextMode::Ctx2D) {
                rv.set_null();
                return;
            }
            if let Some(existing) = get_private(scope, this, PRIV_CTX_2D) {
                if existing.is_object() {
                    rv.set(existing);
                    return;
                }
            }
            match new_context_2d(
                scope,
                InterfaceId::OffscreenCanvasRenderingContext2D,
                this,
                opts,
            ) {
                Ok(Some(ctx)) => {
                    rc.borrow_mut().mode = ContextMode::Ctx2D;
                    set_private(scope, this, PRIV_CTX_2D, ctx.into());
                    rv.set(ctx.into());
                }
                Ok(None) => rv.set_null(),
                Err(()) => {}
            }
        }
        "webgl" | "experimental-webgl" => {
            if !matches!(cur_mode, ContextMode::None | ContextMode::WebGl1) {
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
                rc.borrow_mut().mode = ContextMode::WebGl1;
                set_private(scope, this, PRIV_CTX_GL1, gl.into());
                rv.set(gl.into());
            } else {
                rv.set_null();
            }
        }
        "webgl2" => {
            if !matches!(cur_mode, ContextMode::None | ContextMode::WebGl2) {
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
                rc.borrow_mut().mode = ContextMode::WebGl2;
                set_private(scope, this, PRIV_CTX_GL2, gl.into());
                rv.set(gl.into());
            } else {
                rv.set_null();
            }
        }
        "bitmaprenderer" => {
            if !matches!(cur_mode, ContextMode::None | ContextMode::BitmapRenderer) {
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
                rc.borrow_mut().mode = ContextMode::BitmapRenderer;
                set_private(scope, this, PRIV_CTX_BMP, ctx.into());
                rv.set(ctx.into());
            } else {
                rv.set_null();
            }
        }
        "webgpu" => {
            if !matches!(cur_mode, ContextMode::None | ContextMode::WebGpu) {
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
                rc.borrow_mut().mode = ContextMode::WebGpu;
                set_private(scope, this, PRIV_CTX_GPU, ctx.into());
                rv.set(ctx.into());
            } else {
                rv.set_null();
            }
        }
        _ => rv.set_null(),
    }
}

fn oc_convert_to_blob<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let (w, h) = canvas_dimensions(scope, this);
    let mut mime = "image/png".to_string();
    if args.length() >= 1 && !args.get(0).is_undefined() && !args.get(0).is_null() {
        let Ok(opts_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            if let Some(s) = v8::String::new(
                scope,
                "Failed to execute 'convertToBlob' on 'OffscreenCanvas': The provided value is not of type 'ImageEncodeOptions'.",
            ) {
                let err = v8::Exception::type_error(scope, s);
                if let Some(p) = make_rejected_promise(scope, err) {
                    rv.set(p.into());
                }
            }
            return;
        };
        v8::tc_scope!(let tc, scope);
        match try_get_opt_string(tc, opts_obj, "type") {
            Ok(Some(t)) if !t.is_empty() => mime = t,
            Ok(_) => {}
            Err(()) => {
                let reason = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                if let Some(p) = make_rejected_promise(tc, reason) {
                    rv.set(p.into());
                }
                return;
            }
        }
    }

    if w == 0 || h == 0 {
        if let Some(ex) = new_dom_exception(
            scope,
            "Failed to execute 'convertToBlob' on 'OffscreenCanvas': The width or height of the canvas is 0.",
            "IndexSizeError",
        ) {
            if let Some(p) = make_rejected_promise(scope, ex.into()) {
                rv.set(p.into());
            }
        }
        return;
    }

    let bytes = encode_canvas_png_bytes(scope, this).unwrap_or_default();
    if let Some(blob_obj) = blob::new_blob(scope, bytes, mime) {
        if let Some(p) = make_resolved_promise(scope, blob_obj.into()) {
            rv.set(p.into());
        }
    }
}

fn oc_transfer_to_image_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let (w, h) = canvas_dimensions(scope, this);
    if w == 0 || h == 0 {
        throw_dom_exception(
            scope,
            "Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': Cannot transfer an empty OffscreenCanvas.",
            "InvalidStateError",
        );
        return;
    }
    let capped_w = w.min(MAX_CANVAS_DIM);
    let capped_h = h.min(MAX_CANVAS_DIM);
    let byte_len = (capped_w as usize)
        .saturating_mul(capped_h as usize)
        .saturating_mul(4);
    let pixels = if byte_len <= MAX_CANVAS_BYTES {
        super::existing_canvas_id(scope, this)
            .and_then(|cid| {
                with_canvas2d(scope, cid, |c| c.get_image_data(0, 0, capped_w, capped_h))
            })
            .unwrap_or_else(|| vec![0u8; byte_len])
    } else {
        Vec::new()
    };
    bump_canvas_generation(scope, this);
    if let Some(bmp) = new_image_bitmap(
        scope,
        ImageBitmapState {
            width: capped_w,
            height: capped_h,
            pixels,
            closed: false,
        },
    ) {
        rv.set(bmp.into());
    }
}

// ============================================================================
// ImageBitmapRenderingContext methods
// ============================================================================

fn bmp_get_canvas<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, args.this(), PRIV_CTX_CANVAS) {
        rv.set(val);
    } else {
        rv.set_null();
    }
}

fn bmp_transfer_from_image_bitmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'transferFromImageBitmap' on 'ImageBitmapRenderingContext': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(canvas_obj) = get_private(scope, args.this(), PRIV_CTX_CANVAS)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let arg0 = args.get(0);
    if arg0.is_null() {
        bump_canvas_generation(scope, canvas_obj);
        return;
    }
    if !WebIdlStore::is_instance(scope, arg0, InterfaceId::ImageBitmap) {
        throw_type_error(
            scope,
            "Failed to execute 'transferFromImageBitmap' on 'ImageBitmapRenderingContext': parameter 1 is not of type 'ImageBitmap'.",
        );
        return;
    }
    let Some(moved) = take_image_bitmap_for_transfer(scope, arg0) else {
        throw_dom_exception(
            scope,
            "Failed to execute 'transferFromImageBitmap' on 'ImageBitmapRenderingContext': The input ImageBitmap has been detached.",
            "InvalidStateError",
        );
        return;
    };
    if let Some(cid) = ensure_canvas_id(scope, canvas_obj) {
        let (cw, ch) = canvas_dimensions(scope, canvas_obj);
        with_canvas2d_mut(scope, cid, |c| {
            c.clear_rect(0.0, 0.0, cw as f32, ch as f32);
            if !moved.pixels.is_empty() && moved.width > 0 && moved.height > 0 {
                c.put_image_data(&moved.pixels, 0, 0, moved.width, moved.height);
            }
        });
    }
}
