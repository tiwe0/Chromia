//! Wave 8 Slice C: Native V8 Chrome-148-exact SVG Element hierarchy
//! (`InterfaceId 354..=424`, all `[Exposed=Window]` only):
//! - `SVGAnimatedString` (`354`)
//! - Core graphical/geometry/text SVG bases (`graphics.rs`) and root
//!   `SVGSVGElement` (`svg_root.rs`)
//! - Table-driven registration of all remaining 65 `SVG*Element` subclasses
//!   with exact Chrome 148 parent chains, constants (`constants.rs`), and
//!   reflected/animated properties (`table.rs`).

mod constants;
pub(crate) mod graphics;
mod svg_root;
mod table;

use deno_core::v8;

/// Install `SVGAnimatedString` (`354`) and all 70 Chrome 148 `SVG*Element`
/// subclasses (`355..=424`) in strict parent-before-child inheritance order.
pub(crate) fn install(scope: &mut v8::PinScope) {
    super::svg_element::install_animated_string(scope);
    graphics::install(scope);
    svg_root::install(scope);
    table::install(scope);
}
