//! Native V8 implementation of WebGL 1.0 and WebGL 2.0 (`InterfaceId 182..=199`,
//! all 18 `[Exposed=(Window,Worker)]`, Chrome 148 verified):
//! - `WebGLObject` (`182`) + 11 subclasses (`189..=199`)
//! - `WebGLRenderingContext` (`183`, 298 constants, 6 accessors, 138 methods)
//! - `WebGL2RenderingContext` (`184`, parent `None`, 559 constants, 6 accessors, 226 methods)
//! - `WebGLActiveInfo` (`185`), `WebGLShaderPrecisionFormat` (`186`),
//!   `WebGLUniformLocation` (`187`), `WebGLContextEvent` (`188`)
//!
//! Architecture & safety invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - Stealth GPU parameters, `FIX-D2` WebGL1/WebGL2 surface split, and Firefox
//!   coherence read directly from `StealthState` in `OpState`.
//! - Pixel rendering (`clear`, `readPixels`) shares `CanvasState` in `OpState`
//!   so `canvas.toDataURL()` and `gl.readPixels()` see identical `canvas_seed`
//!   fingerprinted pixels.

mod constants;
mod gpu_surface;
mod handles;
mod install_ctx;
mod ops_buffers;
mod ops_core;
mod ops_shaders;
mod ops_state_queries;
mod ops_webgl2;
mod state;
mod webgl2_params;

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::{JsRuntime, v8};

use crate::js_runtime::extensions::canvas_ext::CanvasState;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{get_private, set_private};
use crate::js_runtime::webidl::canvas::{canvas_dimensions, ensure_canvas_id};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use constants::install_timeout_ignored;
use handles::install_handles;
use install_ctx::install_contexts;
use state::{
    MAX_WEBGL_DIM, PRIV_WEBGL_CANVAS, WebGlContextState, WebGlModuleState, parse_context_attrs,
};

/// Context hook run in every child iframe realm so `WebGL2RenderingContext.TIMEOUT_IGNORED`
/// (`-1`) is present on both constructor and prototype in child realms too.
fn webgl_context_hook(scope: &mut v8::PinScope) {
    install_timeout_ignored(scope);
}

/// Wire `WebGL2RenderingContext.TIMEOUT_IGNORED` (`-1`) in the current context
/// (invoked lazily by `webidl::lazy` on first WebGL materialization per realm).
pub(crate) fn install_timeout_ignored_in_context(scope: &mut v8::PinScope) {
    install_timeout_ignored(scope);
}

/// Install all 18 native WebGL 1.0 & 2.0 interfaces into the current realm
/// (identical in Window and DedicatedWorker realms per Chrome 148).
pub fn install(scope: &mut v8::PinScope, _is_worker: bool) {
    WebIdlStore::ensure(scope);
    install_handles(scope);
    install_contexts(scope);
    WebIdlStore::register_context_hook(scope, webgl_context_hook);
}

/// Reset per-isolate WebGL module state on warm runtime reuse between pages.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<WebGlModuleState>(scope) {
        rc.borrow_mut().next_ctx_id = 0;
    }
}

/// Synchronize `(width, height)` from the owning `<canvas>` / `OffscreenCanvas`
/// unless `drawingBufferStorage()` explicitly set custom dimensions.
fn sync_canvas_dims(
    scope: &mut v8::PinScope,
    ctx_obj: v8::Local<v8::Object>,
    rc: &Rc<RefCell<WebGlContextState>>,
) -> (u32, u32) {
    if !rc.borrow().custom_storage_dims
        && let Some(canvas_obj) = get_private(scope, ctx_obj, PRIV_WEBGL_CANVAS)
            .filter(|v| !v.is_undefined())
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        let (w, h) = canvas_dimensions(scope, canvas_obj);
        let mut st = rc.borrow_mut();
        st.width = w.min(MAX_WEBGL_DIM);
        st.height = h.min(MAX_WEBGL_DIM);
    }
    let st = rc.borrow();
    (st.width, st.height)
}

/// Allocate a standalone `CanvasState` pixel buffer (used for explicit
/// `drawingBufferStorage()` overrides).
fn alloc_custom_canvas(scope: &mut v8::PinScope, w: u32, h: u32) -> i32 {
    if w == 0 || h == 0 {
        return -1;
    }
    let op_state_rc = JsRuntime::op_state_from(scope);
    let (os_name, seed) = {
        let Ok(op_state) = op_state_rc.try_borrow() else {
            return -1;
        };
        op_state
            .try_borrow::<StealthState>()
            .and_then(|s| s.profile.as_ref())
            .map(|p| (p.os_name.clone(), p.canvas_seed))
            .unwrap_or_else(|| ("macOS".to_string(), 0))
    };
    let Ok(mut op_state) = op_state_rc.try_borrow_mut() else {
        return -1;
    };
    op_state
        .try_borrow_mut::<CanvasState>()
        .map(|cs| cs.create_canvas(w, h, os_name, seed))
        .unwrap_or(-1)
}

/// Re-synchronize `(canvas_id, width, height)` with the owning canvas before
/// pixel operations (`clear`, `readPixels`) so canvas resizes (which drop and
/// replace the `CanvasState` entry) never leave WebGL pointing at a deleted ID.
fn sync_canvas_backing(
    scope: &mut v8::PinScope,
    ctx_obj: v8::Local<v8::Object>,
    rc: &Rc<RefCell<WebGlContextState>>,
) -> (i32, u32, u32) {
    let custom = rc.borrow().custom_storage_dims;
    if !custom
        && let Some(canvas_obj) = get_private(scope, ctx_obj, PRIV_WEBGL_CANVAS)
            .filter(|v| !v.is_undefined())
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        let (w, h) = canvas_dimensions(scope, canvas_obj);
        let new_id = ensure_canvas_id(scope, canvas_obj).unwrap_or(-1);
        let mut st = rc.borrow_mut();
        st.width = w.min(MAX_WEBGL_DIM);
        st.height = h.min(MAX_WEBGL_DIM);
        st.canvas_id = new_id;
        return (st.canvas_id, st.width, st.height);
    }
    let (cur_id, w, h) = {
        let st = rc.borrow();
        (st.canvas_id, st.width, st.height)
    };
    let alive = if cur_id > 0 {
        let op_state_rc = JsRuntime::op_state_from(scope);

        op_state_rc
            .try_borrow()
            .ok()
            .and_then(|op| {
                op.try_borrow::<CanvasState>()
                    .and_then(|cs| cs.get_canvas(cur_id))
                    .map(|c| c.width() == w && c.height() == h)
            })
            .unwrap_or(false)
    } else {
        false
    };
    if !alive && w > 0 && h > 0 {
        let new_id = alloc_custom_canvas(scope, w, h);
        rc.borrow_mut().canvas_id = new_id;
        return (new_id, w, h);
    }
    (cur_id, w, h)
}

/// Create a native `WebGLRenderingContext` or `WebGL2RenderingContext` bound to
/// `canvas_obj` (`HTMLCanvasElement` or `OffscreenCanvas`).
///
/// Stores `canvas_obj` in `PRIV_WEBGL_CANVAS` (`v8::Private`, zero `v8::Global`
/// GC-cycle roots) so `gl.canvas` returns `canvas_obj` with native brand checks.
/// Propagates any throwing getter in `attrs` per WebIDL §3.2.2.
pub fn new_webgl_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    canvas_obj: v8::Local<'s, v8::Object>,
    is_webgl2: bool,
    attrs: Option<v8::Local<'s, v8::Value>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let parsed_attrs = parse_context_attrs(scope, attrs).ok()?;
    let (w, h) = canvas_dimensions(scope, canvas_obj);
    let canvas_id = ensure_canvas_id(scope, canvas_obj).unwrap_or(-1);
    let iface = if is_webgl2 {
        InterfaceId::WebGl2RenderingContext
    } else {
        InterfaceId::WebGlRenderingContext
    };
    let ctx_id = WebGlModuleState::alloc_ctx_id(scope);
    let state = Rc::new(RefCell::new(WebGlContextState::new(
        ctx_id,
        is_webgl2,
        canvas_id,
        w,
        h,
        parsed_attrs,
    )));
    let obj = WebIdlStore::new_instance(scope, iface, state)?;
    set_private(scope, obj, PRIV_WEBGL_CANVAS, canvas_obj.into());
    Some(obj)
}
