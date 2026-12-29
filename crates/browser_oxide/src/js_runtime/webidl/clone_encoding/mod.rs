//! Native V8 WebIDL `structuredClone`, `atob`/`btoa`, `ImageBitmap`, and
//! `createImageBitmap` (`[Exposed=(Window,Worker)]`).
//!
//! Architecture & safety invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - Global operations (`structuredClone`, `atob`, `btoa`, `createImageBitmap`)
//!   are installed as genuine non-constructable `v8::Function`s with Chrome 148
//!   `{ writable: true, enumerable: true, configurable: true }` descriptors in
//!   the main realm, worker realms, and child iframe realms via a registered
//!   context hook.
//! - Cross-thread Worker wire serialization (`__bo_wire_serialize` /
//!   `__bo_wire_deserialize`) is handed off via `install_transient_hook` so
//!   zero internal globals or symbols remain visible after bootstrap.

mod base64;
mod host_objects;
mod image_bitmap;
mod structured_clone;

use deno_core::v8;

use crate::js_runtime::webidl::builder::install_transient_hook;
use crate::js_runtime::webidl::store::WebIdlStore;

pub(crate) use image_bitmap::{
    clone_image_bitmap_pixels, new_image_bitmap, take_image_bitmap_for_transfer, ImageBitmapState,
};
pub use structured_clone::{deserialize_from_bytes, serialize_to_bytes, structured_clone_value};

fn define_global_fn(
    scope: &mut v8::PinScope,
    name: &str,
    length: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let global = scope.get_current_context().global(scope);
    let Some(func) = v8::Function::builder(cb)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let Some(key) = v8::String::new(scope, name) else {
        return;
    };
    func.set_name(key);
    let _ = global.define_own_property(scope, key.into(), func.into(), v8::PropertyAttribute::NONE);
}

fn install_global_ops(scope: &mut v8::PinScope) {
    define_global_fn(
        scope,
        "structuredClone",
        1,
        structured_clone::structured_clone_cb,
    );
    define_global_fn(scope, "atob", 1, base64::atob_cb);
    define_global_fn(scope, "btoa", 1, base64::btoa_cb);
    define_global_fn(
        scope,
        "createImageBitmap",
        1,
        image_bitmap::create_image_bitmap_cb,
    );
}

fn install_wire_hooks(scope: &mut v8::PinScope) {
    if let Some(ser_fn) = v8::Function::builder(structured_clone::wire_serialize_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        install_transient_hook(
            scope,
            "__bo_wire_serialize",
            "__bo_bind_wire_serialize",
            ser_fn,
        );
    }
    if let Some(de_fn) = v8::Function::builder(structured_clone::wire_deserialize_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        install_transient_hook(
            scope,
            "__bo_wire_deserialize",
            "__bo_bind_wire_deserialize",
            de_fn,
        );
    }
}

/// Install `ImageBitmap`, `createImageBitmap`, `structuredClone`, `atob`, and
/// `btoa` into the current context (and register the child-realm context hook).
pub fn install(scope: &mut v8::PinScope<'_, '_>) {
    image_bitmap::install_interface(scope);
    install_global_ops(scope);
    WebIdlStore::register_context_hook(scope, install_global_ops);
    install_wire_hooks(scope);
}
