//! Native V8 WebIDL Canvas 2D & OffscreenCanvas interfaces
//! (`Path2D` #120, `CanvasRenderingContext2D` #174 [Window-only],
//! `CanvasGradient` #175, `CanvasPattern` #176, `TextMetrics` #177,
//! `ImageData` #178, `OffscreenCanvas` #179,
//! `OffscreenCanvasRenderingContext2D` #180,
//! `ImageBitmapRenderingContext` #181).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global`.
//! - Every backing pixel buffer is allocated directly through
//!   [`CanvasState`] in `OpState` (no JS op bridge), bounded by
//!   `MAX_CANVAS_DIM` (16,384) and `MAX_CANVAS_BYTES` (64 MiB).

mod context_draw;
mod context_hit_text;
mod context_path_text;
mod context_props;
mod context_state;
mod context_state_ops;
mod css_color;
mod html_canvas;
mod image_data;
mod metrics_style;
mod offscreen;
pub mod path2d;

use deno_core::v8;

use crate::canvas::Canvas2D;
use crate::js_runtime::extensions::canvas_ext::CanvasState;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{delete_private, get_private, set_private};
use crate::js_runtime::webidl::store::InterfaceId;

pub use image_data::{ImageDataParts, extract_image_data_for_clone, new_image_data};

pub(super) const MAX_CANVAS_DIM: u32 = 16_384;
pub(super) const MAX_CANVAS_BYTES: usize = 64 * 1024 * 1024;

pub(super) const PRIV_CANVAS_ID: &str = "__bo_canvas_id__";
pub(super) const PRIV_CANVAS_GEN: &str = "__bo_canvas_gen__";
pub(super) const PRIV_CTX_CANVAS: &str = "__bo_ctx_canvas__";
pub(super) const PRIV_CTX_2D: &str = "__bo_ctx_2d__";
pub(super) const PRIV_CTX_GL1: &str = "__bo_ctx_gl1__";
pub(super) const PRIV_CTX_GL2: &str = "__bo_ctx_gl2__";
pub(super) const PRIV_CTX_BMP: &str = "__bo_ctx_bmp__";
pub(super) const PRIV_CTX_GPU: &str = "__bo_ctx_gpu__";
pub(super) const PRIV_OFFSCREEN_TRANSFERRED: &str = "__bo_offscreen_transferred__";

/// Register and install native `Path2D` into the current context
/// (both Window and Worker realms).
pub fn install_path2d(scope: &mut v8::PinScope) {
    path2d::install(scope);
}

/// Install Wave 7 native Canvas 2D, OffscreenCanvas, ImageData, TextMetrics,
/// CanvasGradient, CanvasPattern, and ImageBitmapRenderingContext interfaces.
///
/// `CanvasRenderingContext2D` (`174`) is `[Exposed=Window]` ONLY and is skipped
/// in DedicatedWorker realms (`is_worker == true`), matching Chrome 148.
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    metrics_style::install(scope);
    image_data::install(scope);
    offscreen::install(scope);
    if !is_worker {
        context_state::install_2d_context_interface(scope, InterfaceId::CanvasRenderingContext2D);
    }
    context_state::install_2d_context_interface(
        scope,
        InterfaceId::OffscreenCanvasRenderingContext2D,
    );
}

/// Register native `InterfaceId::HtmlCanvasElement` (`HTMLElement` subclass)
/// during Wave 8 DOM element installation (Window-only).
pub(crate) fn install_html_canvas_element(scope: &mut v8::PinScope) {
    html_canvas::install_html_canvas_element(scope);
}

/// Install native `HTMLCanvasElement.prototype.{width, height, getContext,
/// toDataURL, toBlob, transferControlToOffscreen}` once DOM bootstrap has
/// finalized (no-op in Workers or once Wave 8 registers `HtmlCanvasElement`).
pub fn install_post_bootstrap(scope: &mut v8::PinScope) {
    html_canvas::install_html_canvas_methods(scope);
}

/// Reset transient per-document canvas backing stores on warm page reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    let _ = with_canvas_state_mut(scope, CanvasState::clear_all);
}

/// Read `(os_name, canvas_seed)` from the active `StealthState` in `OpState`.
pub(super) fn stealth_canvas_params(scope: &mut v8::PinScope) -> (String, u64) {
    let op_state_rc = deno_core::JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    op_state
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .map(|p| {
            let os = if p.os_name.is_empty() {
                "Linux".to_string()
            } else {
                p.os_name.clone()
            };
            (os, p.canvas_seed)
        })
        .unwrap_or_else(|| ("Linux".to_string(), 0))
}

pub(super) fn with_canvas_state<R>(
    scope: &mut v8::PinScope,
    f: impl FnOnce(&CanvasState) -> R,
) -> Option<R> {
    let op_state_rc = deno_core::JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    let cs = op_state.try_borrow::<CanvasState>()?;
    Some(f(cs))
}

pub(super) fn with_canvas_state_mut<R>(
    scope: &mut v8::PinScope,
    f: impl FnOnce(&mut CanvasState) -> R,
) -> Option<R> {
    let op_state_rc = deno_core::JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    let cs = op_state.try_borrow_mut::<CanvasState>()?;
    Some(f(cs))
}

pub(super) fn with_canvas2d<R>(
    scope: &mut v8::PinScope,
    id: i32,
    f: impl FnOnce(&Canvas2D) -> R,
) -> Option<R> {
    with_canvas_state(scope, |cs| cs.get_canvas(id).map(f)).flatten()
}

pub(super) fn with_canvas2d_mut<R>(
    scope: &mut v8::PinScope,
    id: i32,
    f: impl FnOnce(&mut Canvas2D) -> R,
) -> Option<R> {
    with_canvas_state_mut(scope, |cs| cs.get_canvas_mut(id).map(f)).flatten()
}

/// Return the resize generation counter for `canvas_obj`.
pub(super) fn canvas_generation(
    scope: &mut v8::PinScope,
    canvas_obj: v8::Local<v8::Object>,
) -> u32 {
    get_private(scope, canvas_obj, PRIV_CANVAS_GEN)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0)
}

/// Return the already-allocated `CanvasState` ID on `canvas_obj`, if any.
pub(super) fn existing_canvas_id(
    scope: &mut v8::PinScope,
    canvas_obj: v8::Local<v8::Object>,
) -> Option<i32> {
    get_private(scope, canvas_obj, PRIV_CANVAS_ID)
        .and_then(|v| v.int32_value(scope))
        .filter(|&id| id > 0)
}

/// Invalidate any existing backing `Canvas2D` for `canvas_obj` (on resize or
/// `transferToImageBitmap`) and advance its generation counter so active 2D
/// contexts reset their drawing state.
pub(super) fn bump_canvas_generation(scope: &mut v8::PinScope, canvas_obj: v8::Local<v8::Object>) {
    if let Some(old_id) = existing_canvas_id(scope, canvas_obj) {
        let _ = with_canvas_state_mut(scope, |cs| cs.remove_canvas(old_id));
    }
    delete_private(scope, canvas_obj, PRIV_CANVAS_ID);
    let next = canvas_generation(scope, canvas_obj).wrapping_add(1);
    let v = v8::Integer::new_from_unsigned(scope, next);
    set_private(scope, canvas_obj, PRIV_CANVAS_GEN, v.into());
}

/// Return `(width, height)` for an `HTMLCanvasElement` or `OffscreenCanvas`
/// (shared with `webidl::webgl`).
pub fn canvas_dimensions(
    scope: &mut v8::PinScope,
    canvas_obj: v8::Local<v8::Object>,
) -> (u32, u32) {
    if let Some(dims) = offscreen::offscreen_dimensions(scope, canvas_obj) {
        return dims;
    }
    html_canvas::html_canvas_dimensions(scope, canvas_obj)
}

/// Ensure a backing `CanvasState` handle ID is allocated for `canvas_obj`
/// (`HTMLCanvasElement` or `OffscreenCanvas`) so Canvas2D, WebGL `readPixels`,
/// and `toDataURL` share one pixel buffer. Returns `None` when either dimension
/// is `0` or exceeds memory safety bounds.
pub fn ensure_canvas_id(
    scope: &mut v8::PinScope,
    canvas_obj: v8::Local<v8::Object>,
) -> Option<i32> {
    let (w, h) = canvas_dimensions(scope, canvas_obj);
    if w == 0 || h == 0 || w > MAX_CANVAS_DIM || h > MAX_CANVAS_DIM {
        return None;
    }
    let byte_len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if byte_len > MAX_CANVAS_BYTES {
        return None;
    }

    if let Some(id) = existing_canvas_id(scope, canvas_obj) {
        let still_matches =
            with_canvas2d(scope, id, |c| c.width() == w && c.height() == h).unwrap_or(false);
        if still_matches {
            return Some(id);
        }
        bump_canvas_generation(scope, canvas_obj);
    }

    let (os_name, seed) = stealth_canvas_params(scope);
    let new_id = with_canvas_state_mut(scope, |cs| cs.create_canvas(w, h, os_name, seed))?;
    if new_id <= 0 {
        return None;
    }
    let id_val = v8::Integer::new(scope, new_id);
    set_private(scope, canvas_obj, PRIV_CANVAS_ID, id_val.into());
    Some(new_id)
}
