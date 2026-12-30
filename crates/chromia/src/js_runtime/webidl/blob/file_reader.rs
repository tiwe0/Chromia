//! Native V8 W3C `FileReader` implementation (inherits `EventTarget`).
//!
//! Stores JS-referenced fields (`result`, `error`, and `on*` event handlers)
//! as V8 `Private` properties on the JS instance rather than `v8::Global`s
//! inside Rust state so closures capturing the `FileReader` never form
//! uncollectable GC reference cycles.

use super::super::builder::{
    InterfaceBuilder, get_prop, make_resolved_promise, require_construct_call, throw_dom_exception,
    throw_type_error, to_rust_string, v8_str,
};
use super::super::encoding::decode_windows_1252;
use super::super::store::{InterfaceId, WebIdlStore};
use super::{blob_bytes_and_type, decode_utf8_strip_bom, vec_to_array_buffer};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const FR_EMPTY: u32 = 0;
const FR_LOADING: u32 = 1;
const FR_DONE: u32 = 2;

const PRIV_RESULT: &str = "__bo_fr_result__";
const PRIV_ERROR: &str = "__bo_fr_error__";
const PRIV_PENDING_RESULT: &str = "__bo_fr_pending_result__";

/// Pure-POD Rust state for native `FileReader` instances (JS values live in
/// V8 `Private` slots on the wrapper object to keep GC cycle-free).
struct FileReaderState {
    ready_state: u32,
    read_generation: u64,
}

/// Decode `bytes` according to an optional WHATWG encoding label for
/// `FileReader.prototype.readAsText(blob, encoding?)`.
fn decode_text_with_label(bytes: &[u8], label: Option<&str>) -> String {
    let norm = label.unwrap_or("utf-8").trim().to_ascii_lowercase();
    match norm.as_str() {
        "latin1" | "iso-8859-1" | "iso8859-1" | "iso88591" | "windows-1252" | "cp1252"
        | "x-cp1252" | "ascii" | "us-ascii" => decode_windows_1252(bytes),
        "utf-16le" | "utf-16" | "ucs-2" => {
            let src = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
            let units: Vec<u16> = src
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_le_bytes(c))
                .collect();
            String::from_utf16_lossy(&units)
        }
        "utf-16be" => {
            let src = bytes.strip_prefix(&[0xFE, 0xFF]).unwrap_or(bytes);
            let units: Vec<u16> = src
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_be_bytes(c))
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => decode_utf8_strip_bom(bytes),
    }
}

/// RFC 4648 standard base64 encoder (pure Rust, zero extra dependencies).
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn priv_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
) -> Option<v8::Local<'s, v8::Private>> {
    let s = v8_str(scope, name)?;
    Some(v8::Private::for_api(scope, Some(s)))
}

fn fr_get_private<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    name: &str,
) -> v8::Local<'s, v8::Value> {
    priv_key(scope, name)
        .and_then(|k| obj.get_private(scope, k))
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into())
}

fn fr_set_private(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    val: v8::Local<v8::Value>,
) {
    if let Some(k) = priv_key(scope, name) {
        obj.set_private(scope, k, val);
    }
}

fn fr_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "FileReader") {
        return;
    }
    let state = Rc::new(RefCell::new(FileReaderState {
        ready_state: FR_EMPTY,
        read_generation: 0,
    }));
    let this = args.this();
    let null_val: v8::Local<v8::Value> = v8::null(scope).into();
    fr_set_private(scope, this, PRIV_RESULT, null_val);
    fr_set_private(scope, this, PRIV_ERROR, null_val);
    if WebIdlStore::wrap(scope, this, InterfaceId::FileReader, state).is_some() {
        rv.set(this.into());
    }
}

fn fr_get_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<FileReaderState>(
        scope,
        args.this().into(),
        InterfaceId::FileReader,
    ) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(v8::Integer::new_from_unsigned(scope, rc.borrow().ready_state).into());
}

fn fr_get_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::FileReader) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    rv.set(fr_get_private(scope, args.this(), PRIV_RESULT));
}

fn fr_get_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::FileReader) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    rv.set(fr_get_private(scope, args.this(), PRIV_ERROR));
}

fn fr_get_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    slot: &str,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::FileReader) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    rv.set(fr_get_private(scope, args.this(), slot));
}

fn fr_set_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    slot: &str,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::FileReader) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let val = args.get(0);
    let stored: v8::Local<v8::Value> = if val.is_function() {
        val
    } else {
        v8::null(scope).into()
    };
    fr_set_private(scope, args.this(), slot, stored);
}

macro_rules! fr_event_handler_cbs {
    ($get:ident, $set:ident, $slot:literal) => {
        fn $get<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            rv: v8::ReturnValue,
        ) {
            fr_get_handler(scope, args, rv, $slot);
        }
        fn $set<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            fr_set_handler(scope, args, $slot);
        }
    };
}

fr_event_handler_cbs!(
    fr_get_onloadstart,
    fr_set_onloadstart,
    "__bo_fr_onloadstart__"
);
fr_event_handler_cbs!(fr_get_onprogress, fr_set_onprogress, "__bo_fr_onprogress__");
fr_event_handler_cbs!(fr_get_onload, fr_set_onload, "__bo_fr_onload__");
fr_event_handler_cbs!(fr_get_onabort, fr_set_onabort, "__bo_fr_onabort__");
fr_event_handler_cbs!(fr_get_onerror, fr_set_onerror, "__bo_fr_onerror__");
fr_event_handler_cbs!(fr_get_onloadend, fr_set_onloadend, "__bo_fr_onloadend__");

/// Construct a native `Event` (or `ProgressEvent` when present) and dispatch
/// it on `reader` via `EventTarget.prototype.dispatchEvent`.
fn dispatch_fr_event(scope: &mut v8::PinScope, reader: v8::Local<v8::Object>, ev_type: &str) {
    let Some(type_str) = v8_str(scope, ev_type) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let event_obj = get_prop(scope, global, "ProgressEvent")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .and_then(|ctor| ctor.new_instance(scope, &[type_str.into()]))
        .or_else(|| {
            WebIdlStore::get_constructor(scope, InterfaceId::Event)
                .and_then(|ctor| ctor.new_instance(scope, &[type_str.into()]))
        });
    let Some(ev) = event_obj else {
        return;
    };
    if let Some(dispatch_val) = get_prop(scope, reader, "dispatchEvent")
        && let Ok(dispatch_fn) = v8::Local::<v8::Function>::try_from(dispatch_val)
    {
        let _ = dispatch_fn.call(scope, reader.into(), &[ev.into()]);
    }
}

/// Microtask callback driving the W3C File API §6.4 `LOADING -> DONE` read
/// lifecycle: fires `loadstart` while `LOADING` (`result === null`), commits
/// the stashed result and transitions to `DONE`, then fires `load -> loadend`.
fn fr_deliver_read_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(reader_val) = payload.get_index(scope, 0) else {
        return;
    };
    let Ok(reader) = v8::Local::<v8::Object>::try_from(reader_val) else {
        return;
    };
    let expected_gen = payload
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0) as u64;
    if expected_gen == 0 {
        return;
    }
    let Some(rc) =
        WebIdlStore::clone_rc::<FileReaderState>(scope, reader_val, InterfaceId::FileReader)
    else {
        return;
    };
    if rc.borrow().read_generation != expected_gen {
        return;
    }

    // 1. Fire `loadstart` while `readyState === LOADING (1)` and `result === null`.
    dispatch_fr_event(scope, reader, "loadstart");
    if rc.borrow().read_generation != expected_gen {
        return;
    }

    // 2. Commit pending result and transition to `DONE (2)`.
    let pending = fr_get_private(scope, reader, PRIV_PENDING_RESULT);
    let null_val: v8::Local<v8::Value> = v8::null(scope).into();
    fr_set_private(scope, reader, PRIV_PENDING_RESULT, null_val);
    fr_set_private(scope, reader, PRIV_RESULT, pending);
    rc.borrow_mut().ready_state = FR_DONE;

    // 3. Fire `load`, then `loadend` unless `onload` initiated a new read.
    dispatch_fr_event(scope, reader, "load");
    if rc.borrow().read_generation != expected_gen {
        return;
    }
    dispatch_fr_event(scope, reader, "loadend");
}

fn schedule_fr_read(scope: &mut v8::PinScope, reader: v8::Local<v8::Object>, generation: u64) {
    let payload = v8::Array::new(scope, 2);
    payload.set_index(scope, 0, reader.into());
    let gen_num = v8::Number::new(scope, generation as f64);
    payload.set_index(scope, 1, gen_num.into());
    let Some(cb_fn) = v8::Function::builder(fr_deliver_read_cb)
        .length(0)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let undef: v8::Local<v8::Value> = v8::undefined(scope).into();
    if let Some(promise) = make_resolved_promise(scope, undef) {
        let _ = promise.then(scope, cb_fn);
    }
}

fn next_generation(st: &mut FileReaderState) -> u64 {
    let mut next = st.read_generation.wrapping_add(1);
    if next == 0 {
        next = 1;
    }
    st.read_generation = next;
    next
}

fn fr_require_blob(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    method: &str,
) -> Option<(Rc<RefCell<FileReaderState>>, Vec<u8>, String)> {
    let Some(rc) = WebIdlStore::clone_rc::<FileReaderState>(
        scope,
        args.this().into(),
        InterfaceId::FileReader,
    ) else {
        throw_type_error(scope, "Illegal invocation");
        return None;
    };
    if rc.borrow().ready_state == FR_LOADING {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute '{method}' on 'FileReader': The object is already busy reading Blobs."
            ),
            "InvalidStateError",
        );
        return None;
    }
    let Some((bytes, mime)) = blob_bytes_and_type(scope, args.get(0)) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method}' on 'FileReader': parameter 1 is not of type 'Blob'."
            ),
        );
        return None;
    };
    Some((rc, bytes, mime))
}

/// Begin an async read per W3C File API §6.4: synchronously enter `LOADING`
/// with `result = null` / `error = null`, stash the decoded payload in a
/// GC-cycle-free `v8::Private` slot, and schedule microtask completion.
fn fr_begin_read(
    scope: &mut v8::PinScope,
    reader: v8::Local<v8::Object>,
    rc: &Rc<RefCell<FileReaderState>>,
    pending_result: v8::Local<v8::Value>,
) {
    let generation = {
        let mut st = rc.borrow_mut();
        st.ready_state = FR_LOADING;
        next_generation(&mut st)
    };
    let null_val: v8::Local<v8::Value> = v8::null(scope).into();
    fr_set_private(scope, reader, PRIV_ERROR, null_val);
    fr_set_private(scope, reader, PRIV_RESULT, null_val);
    fr_set_private(scope, reader, PRIV_PENDING_RESULT, pending_result);
    schedule_fr_read(scope, reader, generation);
}

fn fr_read_as_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((rc, bytes, _)) = fr_require_blob(scope, &args, "readAsText") else {
        return;
    };
    let encoding = if args.length() >= 2 && !args.get(1).is_undefined() {
        match to_rust_string(scope, args.get(1)) {
            Some(s) => Some(s),
            None => return,
        }
    } else {
        None
    };
    let decoded = decode_text_with_label(&bytes, encoding.as_deref());
    if let Some(s) = v8_str(scope, &decoded) {
        fr_begin_read(scope, args.this(), &rc, s.into());
    }
}

fn fr_read_as_data_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((rc, bytes, mime)) = fr_require_blob(scope, &args, "readAsDataURL") else {
        return;
    };
    let ct = if mime.is_empty() {
        "application/octet-stream"
    } else {
        &mime
    };
    let url = format!("data:{ct};base64,{}", encode_base64(&bytes));
    if let Some(s) = v8_str(scope, &url) {
        fr_begin_read(scope, args.this(), &rc, s.into());
    }
}

fn fr_read_as_array_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((rc, bytes, _)) = fr_require_blob(scope, &args, "readAsArrayBuffer") else {
        return;
    };
    let ab = vec_to_array_buffer(scope, bytes);
    fr_begin_read(scope, args.this(), &rc, ab.into());
}

fn fr_read_as_binary_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((rc, bytes, _)) = fr_require_blob(scope, &args, "readAsBinaryString") else {
        return;
    };
    let bin: String = bytes.iter().map(|&b| b as char).collect();
    if let Some(s) = v8_str(scope, &bin) {
        fr_begin_read(scope, args.this(), &rc, s.into());
    }
}

fn fr_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<FileReaderState>(
        scope,
        args.this().into(),
        InterfaceId::FileReader,
    ) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let reader = args.this();
    let null_val: v8::Local<v8::Value> = v8::null(scope).into();
    // W3C File API §6.4.6 step 1: when EMPTY or DONE, clear result and return
    // without changing readyState or firing events.
    if rc.borrow().ready_state != FR_LOADING {
        fr_set_private(scope, reader, PRIV_RESULT, null_val);
        fr_set_private(scope, reader, PRIV_PENDING_RESULT, null_val);
        return;
    }
    // W3C File API §6.4.6 steps 2-6: cancel pending read task, enter DONE with
    // result = null, and synchronously fire `abort` then `loadend` (unless
    // `onabort` started a new read).
    let generation = {
        let mut st = rc.borrow_mut();
        st.ready_state = FR_DONE;
        next_generation(&mut st)
    };
    fr_set_private(scope, reader, PRIV_RESULT, null_val);
    fr_set_private(scope, reader, PRIV_PENDING_RESULT, null_val);
    dispatch_fr_event(scope, reader, "abort");
    if rc.borrow().ready_state != FR_LOADING && rc.borrow().read_generation == generation {
        dispatch_fr_event(scope, reader, "loadend");
    }
}

/// Register the native `FileReader` interface (inherits `EventTarget`).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::FileReader, fr_ctor, 0)
        .inherit(InterfaceId::EventTarget)
        .constant_u32("EMPTY", FR_EMPTY)
        .constant_u32("LOADING", FR_LOADING)
        .constant_u32("DONE", FR_DONE)
        .getter("readyState", fr_get_ready_state)
        .getter("result", fr_get_result)
        .getter("error", fr_get_error)
        .getter_setter("onloadstart", fr_get_onloadstart, fr_set_onloadstart)
        .getter_setter("onprogress", fr_get_onprogress, fr_set_onprogress)
        .getter_setter("onload", fr_get_onload, fr_set_onload)
        .getter_setter("onabort", fr_get_onabort, fr_set_onabort)
        .getter_setter("onerror", fr_get_onerror, fr_set_onerror)
        .getter_setter("onloadend", fr_get_onloadend, fr_set_onloadend)
        .method("readAsText", fr_read_as_text, 1)
        .method("readAsDataURL", fr_read_as_data_url, 1)
        .method("readAsArrayBuffer", fr_read_as_array_buffer, 1)
        .method("readAsBinaryString", fr_read_as_binary_string, 1)
        .method("abort", fr_abort, 0)
        .finish();
}
