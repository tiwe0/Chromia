//! Native V8 implementation of W3C DOM §5 Ranges (`AbstractRange`,
//! `StaticRange`, `Range`), W3C Selection API (`Selection`, `getSelection`),
//! and W3C Geometry `DOMRectList` (all `[Exposed=Window]` only).

mod abstract_range;
mod dom_helpers;
mod range_dom;
mod range_ops;
mod rect_list;
mod selection;
mod selection_ops;

use deno_core::v8;

pub use abstract_range::{new_range, new_static_range};
pub use rect_list::new_dom_rect_list;
pub use selection::get_window_selection;

/// Install `AbstractRange`, `StaticRange`, `Range`, `DOMRectList`, `Selection`,
/// and `window.getSelection` into Window contexts (skipped in Workers).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    rect_list::install_rect_list(scope);
    abstract_range::install_abstract_and_static(scope);
    range_ops::install_range(scope);
    selection::install_selection(scope);
}

/// Clear per-document `Selection` state and restore `window.getSelection` when
/// a pooled `Page` is reset for warm reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    selection::reset_selection_for_reuse(scope);
}
