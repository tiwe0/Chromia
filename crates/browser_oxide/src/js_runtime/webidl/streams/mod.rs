//! Native V8 WHATWG Streams + Compression Streams interfaces (15 total,
//! all `[Exposed=(Window,Worker)]`):
//! - `ByteLengthQueuingStrategy`, `CountQueuingStrategy`
//! - `ReadableStream`, `ReadableStreamDefaultReader`, `ReadableStreamBYOBReader`,
//!   `ReadableStreamDefaultController`, `ReadableByteStreamController`,
//!   `ReadableStreamBYOBRequest`
//! - `WritableStream`, `WritableStreamDefaultWriter`, `WritableStreamDefaultController`
//! - `TransformStream`, `TransformStreamDefaultController`
//! - `CompressionStream`, `DecompressionStream` (`flate2` / `zlib-rs`)

mod compression;
pub(crate) mod queuing;
pub(crate) mod readable;
mod readable_byob;
mod readable_ctor;
mod readable_pipe;
mod readable_reader;
mod readable_tee;
mod transform;
pub(crate) mod writable;
mod writable_writer;

pub(crate) use readable::readable_is_locked;

use deno_core::v8;

/// Install all 15 Wave 4 Streams & Compression Streams interfaces into the
/// current context (Window and DedicatedWorker realms).
pub fn install(scope: &mut v8::PinScope) {
    queuing::install(scope);
    readable::install(scope);
    writable::install(scope);
    transform::install(scope);
    compression::install(scope);
}
