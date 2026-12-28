//! Native V8 WebIDL Canvas interfaces (`Path2D`, `[Exposed=(Window,Worker)]`).

pub mod path2d;

use deno_core::v8;

/// Register and install native `Path2D` into the current context
/// (both Window and Worker realms).
pub fn install_path2d(scope: &mut v8::PinScope) {
    path2d::install(scope);
}
