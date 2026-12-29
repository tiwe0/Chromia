//! Native V8 WHATWG Compression Streams `CompressionStream` and
//! `DecompressionStream` (`[Exposed=(Window,Worker)]`), backed by streaming
//! `flate2` (`zlib-rs`) for `"gzip"`, `"deflate"`, and `"deflate-raw"`.
//!
//! All `RefCell` borrows of the `flate2` codec are strictly scoped and dropped
//! BEFORE allocating V8 buffers or invoking `readable_enqueue`/`readable_close`
//! /`readable_error`. Zero `v8::Global` GC-cycle roots.

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use deno_core::v8;
use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
use flate2::{Compression, Decompress, FlushDecompress, Status};

use super::queuing::{copy_buffer_source_bytes, make_uint8_array, reject_type_error};
use super::readable::{
    new_internal_readable_stream, readable_close, readable_enqueue, readable_error,
};
use super::writable::{new_internal_writable_stream, writable_error_internal};
use crate::js_runtime::webidl::builder::{
    get_private, make_rejected_promise, make_resolved_promise, require_construct_call, set_private,
    throw_type_error, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_CS_READABLE: &str = "__bo_cs_readable__";
const PRIV_CS_WRITABLE: &str = "__bo_cs_writable__";

#[derive(Clone, Copy)]
enum CompressionFormat {
    Gzip,
    Deflate,
    DeflateRaw,
}

fn parse_format(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    iface_name: &str,
) -> Option<CompressionFormat> {
    if !require_construct_call(scope, args, iface_name) {
        return None;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': 1 argument required, but only 0 present."
            ),
        );
        return None;
    }
    let fmt = to_rust_string(scope, args.get(0))?;
    match fmt.as_str() {
        "gzip" => Some(CompressionFormat::Gzip),
        "deflate" => Some(CompressionFormat::Deflate),
        "deflate-raw" => Some(CompressionFormat::DeflateRaw),
        _ => {
            throw_type_error(
                scope,
                &format!(
                    "Failed to construct '{iface_name}': Unsupported compression format: '{fmt}'."
                ),
            );
            None
        }
    }
}

const MAX_DECOMPRESSED_BYTES: usize = 128 * 1024 * 1024;
const DECOMPRESS_SCRATCH_LEN: usize = 8192;

struct StreamDecompressor {
    inner: Decompress,
    finished: bool,
    total_decompressed: usize,
}

impl StreamDecompressor {
    fn new(fmt: CompressionFormat) -> Self {
        let inner = match fmt {
            CompressionFormat::Gzip => Decompress::new_gzip(15),
            CompressionFormat::Deflate => Decompress::new(true),
            CompressionFormat::DeflateRaw => Decompress::new(false),
        };
        Self {
            inner,
            finished: false,
            total_decompressed: 0,
        }
    }

    fn write_chunk(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        if self.finished {
            return Err("Junk found after end of compressed data.".to_string());
        }
        let mut out = Vec::new();
        let mut scratch = [0u8; DECOMPRESS_SCRATCH_LEN];
        let mut offset = 0usize;
        loop {
            let before_in = self.inner.total_in();
            let before_out = self.inner.total_out();
            let status = self
                .inner
                .decompress(&bytes[offset..], &mut scratch, FlushDecompress::Sync)
                .map_err(|err| err.to_string())?;
            let consumed = (self.inner.total_in() - before_in) as usize;
            let produced = (self.inner.total_out() - before_out) as usize;
            offset += consumed;
            if produced > 0 {
                self.total_decompressed = self.total_decompressed.saturating_add(produced);
                if self.total_decompressed > MAX_DECOMPRESSED_BYTES {
                    return Err("Decompressed output exceeds safety limit.".to_string());
                }
                out.extend_from_slice(&scratch[..produced]);
            }
            match status {
                Status::StreamEnd => {
                    self.finished = true;
                    if offset < bytes.len() {
                        return Err("Junk found after end of compressed data.".to_string());
                    }
                    break;
                }
                Status::Ok => {
                    if produced == 0 && (offset >= bytes.len() || consumed == 0) {
                        break;
                    }
                }
                Status::BufError => {
                    if offset >= bytes.len() {
                        break;
                    }
                    if consumed == 0 && produced == 0 {
                        return Err("Decompression stalled on malformed input.".to_string());
                    }
                }
            }
        }
        Ok(out)
    }

    fn finish(mut self) -> Result<Vec<u8>, String> {
        if self.finished {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut scratch = [0u8; DECOMPRESS_SCRATCH_LEN];
        loop {
            let before_out = self.inner.total_out();
            let status = self
                .inner
                .decompress(&[], &mut scratch, FlushDecompress::Finish)
                .map_err(|err| err.to_string())?;
            let produced = (self.inner.total_out() - before_out) as usize;
            if produced > 0 {
                self.total_decompressed = self.total_decompressed.saturating_add(produced);
                if self.total_decompressed > MAX_DECOMPRESSED_BYTES {
                    return Err("Decompressed output exceeds safety limit.".to_string());
                }
                out.extend_from_slice(&scratch[..produced]);
            }
            match status {
                Status::StreamEnd => return Ok(out),
                Status::Ok if produced > 0 => continue,
                Status::Ok | Status::BufError => {
                    return Err("The compressed data was truncated.".to_string());
                }
            }
        }
    }
}

enum Codec {
    CompressGzip(GzEncoder<Vec<u8>>),
    CompressDeflate(ZlibEncoder<Vec<u8>>),
    CompressDeflateRaw(DeflateEncoder<Vec<u8>>),
    Decompress(StreamDecompressor),
}

impl Codec {
    fn new_compressor(fmt: CompressionFormat) -> Self {
        match fmt {
            CompressionFormat::Gzip => {
                Self::CompressGzip(GzEncoder::new(Vec::new(), Compression::default()))
            }
            CompressionFormat::Deflate => {
                Self::CompressDeflate(ZlibEncoder::new(Vec::new(), Compression::default()))
            }
            CompressionFormat::DeflateRaw => {
                Self::CompressDeflateRaw(DeflateEncoder::new(Vec::new(), Compression::default()))
            }
        }
    }

    fn new_decompressor(fmt: CompressionFormat) -> Self {
        Self::Decompress(StreamDecompressor::new(fmt))
    }

    fn write_chunk(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        match self {
            Self::CompressGzip(e) => {
                e.write_all(bytes).map_err(|err| err.to_string())?;
                e.flush().map_err(|err| err.to_string())?;
                Ok(std::mem::take(e.get_mut()))
            }
            Self::CompressDeflate(e) => {
                e.write_all(bytes).map_err(|err| err.to_string())?;
                e.flush().map_err(|err| err.to_string())?;
                Ok(std::mem::take(e.get_mut()))
            }
            Self::CompressDeflateRaw(e) => {
                e.write_all(bytes).map_err(|err| err.to_string())?;
                e.flush().map_err(|err| err.to_string())?;
                Ok(std::mem::take(e.get_mut()))
            }
            Self::Decompress(d) => d.write_chunk(bytes),
        }
    }

    fn finish(self) -> Result<Vec<u8>, String> {
        match self {
            Self::CompressGzip(e) => e.finish().map_err(|err| err.to_string()),
            Self::CompressDeflate(e) => e.finish().map_err(|err| err.to_string()),
            Self::CompressDeflateRaw(e) => e.finish().map_err(|err| err.to_string()),
            Self::Decompress(d) => d.finish(),
        }
    }
}

struct CodecState {
    codec: Option<Codec>,
}

fn clone_codec_state(
    scope: &v8::PinScope,
    obj: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<CodecState>>> {
    WebIdlStore::clone_rc::<CodecState>(scope, obj.into(), InterfaceId::CompressionStream).or_else(
        || WebIdlStore::clone_rc::<CodecState>(scope, obj.into(), InterfaceId::DecompressionStream),
    )
}

fn cs_readable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private(scope, owner, PRIV_CS_READABLE)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn cs_writable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private(scope, owner, PRIV_CS_WRITABLE)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn codec_write_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(owner) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(bytes) = copy_buffer_source_bytes(scope, args.get(0)) else {
        if let Some(p) = reject_type_error(
            scope,
            "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.",
        ) {
            if let Some(r) = cs_readable(scope, owner) {
                if let Some(m) = v8_str(
                    scope,
                    "The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.",
                ) {
                    let err = v8::Exception::type_error(scope, m);
                    readable_error(scope, r, err);
                }
            }
            rv.set(p.into());
        }
        return;
    };

    let Some(rc) = clone_codec_state(scope, owner) else {
        return;
    };
    // Drop RefCell borrow BEFORE touching V8 / enqueueing onto ReadableStream.
    let result = {
        let mut st = rc.borrow_mut();
        match st.codec.as_mut() {
            Some(c) => c.write_chunk(&bytes),
            None => Err("Stream is already closed.".to_string()),
        }
    };

    match result {
        Ok(out) => {
            if !out.is_empty() {
                if let (Some(r), Some(u8a)) =
                    (cs_readable(scope, owner), make_uint8_array(scope, &out))
                {
                    let _ = readable_enqueue(scope, r, u8a.into());
                }
            }
            let undef = v8::undefined(scope);
            if let Some(p) = make_resolved_promise(scope, undef.into()) {
                rv.set(p.into());
            }
        }
        Err(msg) => {
            rc.borrow_mut().codec = None;
            let err = v8_str(scope, &format!("The compressed data was not valid: {msg}"))
                .map(|m| v8::Exception::type_error(scope, m))
                .unwrap_or_else(|| v8::undefined(scope).into());
            if let Some(r) = cs_readable(scope, owner) {
                readable_error(scope, r, err);
            }
            if let Some(p) = make_rejected_promise(scope, err) {
                rv.set(p.into());
            }
        }
    }
}

fn codec_close_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(owner) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) = clone_codec_state(scope, owner) else {
        return;
    };
    let result = {
        let mut st = rc.borrow_mut();
        match st.codec.take() {
            Some(c) => c.finish(),
            None => Ok(Vec::new()),
        }
    };

    match result {
        Ok(out) => {
            if let Some(r) = cs_readable(scope, owner) {
                if !out.is_empty() {
                    if let Some(u8a) = make_uint8_array(scope, &out) {
                        let _ = readable_enqueue(scope, r, u8a.into());
                    }
                }
                let _ = readable_close(scope, r);
            }
            let undef = v8::undefined(scope);
            if let Some(p) = make_resolved_promise(scope, undef.into()) {
                rv.set(p.into());
            }
        }
        Err(msg) => {
            let err = v8_str(scope, &format!("The compressed data was not valid: {msg}"))
                .map(|m| v8::Exception::type_error(scope, m))
                .unwrap_or_else(|| v8::undefined(scope).into());
            if let Some(r) = cs_readable(scope, owner) {
                readable_error(scope, r, err);
            }
            if let Some(p) = make_rejected_promise(scope, err) {
                rv.set(p.into());
            }
        }
    }
}

fn codec_abort_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(owner) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(rc) = clone_codec_state(scope, owner) {
        rc.borrow_mut().codec = None;
    }
    if let Some(r) = cs_readable(scope, owner) {
        readable_error(scope, r, args.get(0));
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn codec_readable_cancel_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(owner) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(rc) = clone_codec_state(scope, owner) {
        rc.borrow_mut().codec = None;
    }
    if let Some(w) = cs_writable(scope, owner) {
        writable_error_internal(scope, w, args.get(0));
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn init_codec_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
    id: InterfaceId,
    codec: Codec,
) {
    let state = Rc::new(RefCell::new(CodecState { codec: Some(codec) }));
    WebIdlStore::wrap(scope, this, id, state);

    let r_cancel = v8::Function::builder(codec_readable_cancel_cb)
        .length(1)
        .data(this.into())
        .build(scope);
    let Some(readable) = new_internal_readable_stream(scope, None, r_cancel, 0.0, None) else {
        return;
    };

    let w_write = v8::Function::builder(codec_write_cb)
        .length(2)
        .data(this.into())
        .build(scope);
    let w_close = v8::Function::builder(codec_close_cb)
        .length(0)
        .data(this.into())
        .build(scope);
    let w_abort = v8::Function::builder(codec_abort_cb)
        .length(1)
        .data(this.into())
        .build(scope);
    let Some(writable) =
        new_internal_writable_stream(scope, w_write, w_close, w_abort, 1.0, None, true)
    else {
        return;
    };

    set_private(scope, this, PRIV_CS_READABLE, readable.into());
    set_private(scope, this, PRIV_CS_WRITABLE, writable.into());
}

fn cs_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(fmt) = parse_format(scope, &args, "CompressionStream") else {
        return;
    };
    init_codec_stream(
        scope,
        args.this(),
        InterfaceId::CompressionStream,
        Codec::new_compressor(fmt),
    );
}

fn ds_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(fmt) = parse_format(scope, &args, "DecompressionStream") else {
        return;
    };
    init_codec_stream(
        scope,
        args.this(),
        InterfaceId::DecompressionStream,
        Codec::new_decompressor(fmt),
    );
}

fn cs_get_readable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = cs_readable(scope, args.this()) {
        rv.set(r.into());
    }
}

fn cs_get_writable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(w) = cs_writable(scope, args.this()) {
        rv.set(w.into());
    }
}

/// Install `CompressionStream` and `DecompressionStream` into the current context.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::CompressionStream, cs_ctor, 1)
        .getter("readable", cs_get_readable)
        .getter("writable", cs_get_writable)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::DecompressionStream, ds_ctor, 1)
        .getter("readable", cs_get_readable)
        .getter("writable", cs_get_writable)
        .finish();
}
