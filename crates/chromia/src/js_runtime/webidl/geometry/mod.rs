//! Native V8 implementation of W3C Geometry Interfaces Level 1:
//! `DOMRectReadOnly`, `DOMRect`, `DOMPointReadOnly`, `DOMPoint`,
//! `DOMMatrixReadOnly`, `DOMMatrix` (plus Window alias `WebKitCSSMatrix`),
//! and `DOMQuad`.
//!
//! All seven interfaces are `[Exposed=(Window,Worker)]`; the legacy
//! `WebKitCSSMatrix` alias (`WebKitCSSMatrix === DOMMatrix`) is exposed ONLY
//! in Window contexts (`!is_worker`), matching Chrome.

mod css_transform;
mod matrix;
mod matrix_init;
mod matrix_math;
mod matrix_ops;
mod point_quad;
mod rect;

use deno_core::v8;

use super::builder::define_on_global;
use super::store::{InterfaceId, WebIdlStore};

pub use matrix_init::{new_dom_matrix, new_dom_matrix_readonly};
pub use matrix_math::Matrix4;
pub use point_quad::{DomPointState, new_dom_point, new_dom_point_readonly, new_dom_quad};
pub use rect::{DomRectState, new_dom_rect, new_dom_rect_readonly};

fn install_webkit_css_matrix_alias(scope: &mut v8::PinScope) {
    if let Some(ctor) = WebIdlStore::get_constructor(scope, InterfaceId::DomMatrix) {
        define_on_global(scope, "WebKitCSSMatrix", ctor.into());
    }
}

/// Install the native Geometry interfaces into the current context.
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    rect::install_rects(scope);
    point_quad::install_points_and_quad(scope);
    matrix::install_matrices(scope);

    // Per W3C Geometry §6, `WebKitCSSMatrix` is a Window-only legacy alias
    // referring to the exact same constructor object as `DOMMatrix`.
    if !is_worker && !WebIdlStore::is_suppressing_global_define(scope) {
        install_webkit_css_matrix_alias(scope);
        WebIdlStore::register_context_hook(scope, install_webkit_css_matrix_alias);
    }
}
