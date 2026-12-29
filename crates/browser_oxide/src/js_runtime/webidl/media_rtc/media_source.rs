//! Native V8 Media Source Extensions (`InterfaceId 203..=206`,
//! `[Exposed=(Window,Worker)]`): `MediaSource`, `MediaSourceHandle`,
//! `SourceBuffer`, and `SourceBufferList`.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::shared::{get_event_handler, is_media_type_supported, set_event_handler};
use crate::js_runtime::webidl::builder::{
    get_private, make_array_iterator, require_construct_call, set_private, throw_dom_exception,
    throw_type_error, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_MS_SBL: &str = "__bo_ms_source_buffers__";
const PRIV_MS_ASBL: &str = "__bo_ms_active_buffers__";
const PRIV_MS_ONOPEN: &str = "__bo_ms_onopen__";
const PRIV_MS_ONENDED: &str = "__bo_ms_onended__";
const PRIV_MS_ONCLOSE: &str = "__bo_ms_onclose__";

const PRIV_SB_ONUPDATESTART: &str = "__bo_sb_onupdatestart__";
const PRIV_SB_ONUPDATE: &str = "__bo_sb_onupdate__";
const PRIV_SB_ONUPDATEEND: &str = "__bo_sb_onupdateend__";
const PRIV_SB_ONERROR: &str = "__bo_sb_onerror__";
const PRIV_SB_ONABORT: &str = "__bo_sb_onabort__";

const PRIV_SBL_ITEMS: &str = "__bo_sbl_items__";
const PRIV_SBL_ONADD: &str = "__bo_sbl_onadd__";
const PRIV_SBL_ONREMOVE: &str = "__bo_sbl_onremove__";

struct MediaSourceState {
    ready_state: &'static str,
    duration: f64,
}

struct SourceBufferState {
    mode: &'static str,
    updating: bool,
    timestamp_offset: f64,
    append_window_start: f64,
    append_window_end: f64,
}

struct SourceBufferListState;

fn new_source_buffer_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj =
        WebIdlStore::new_instance(scope, InterfaceId::SourceBufferList, SourceBufferListState)?;
    let arr = v8::Array::new(scope, 0);
    set_private(scope, obj, PRIV_SBL_ITEMS, arr.into());
    Some(obj)
}

// ============================================================================
// MediaSource
// ============================================================================

fn ms_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "MediaSource") {
        return;
    }
    let this = args.this();
    let st = Rc::new(RefCell::new(MediaSourceState {
        ready_state: "closed",
        duration: f64::NAN,
    }));
    WebIdlStore::wrap(scope, this, InterfaceId::MediaSource, st);
    if let Some(sbl) = new_source_buffer_list(scope) {
        set_private(scope, this, PRIV_MS_SBL, sbl.into());
    }
    if let Some(asbl) = new_source_buffer_list(scope) {
        set_private(scope, this, PRIV_MS_ASBL, asbl.into());
    }
}

fn ms_is_type_supported<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'isTypeSupported' on 'MediaSource': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(mime) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    rv.set_bool(is_media_type_supported(&mime));
}

fn ms_can_construct_in_worker<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(true);
}

fn ms_get_source_buffers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_MS_SBL) {
        if v.is_object() {
            rv.set(v);
            return;
        }
    }
    if let Some(sbl) = new_source_buffer_list(scope) {
        set_private(scope, args.this(), PRIV_MS_SBL, sbl.into());
        rv.set(sbl.into());
    }
}

fn ms_get_active_source_buffers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_MS_ASBL) {
        if v.is_object() {
            rv.set(v);
            return;
        }
    }
    if let Some(sbl) = new_source_buffer_list(scope) {
        set_private(scope, args.this(), PRIV_MS_ASBL, sbl.into());
        rv.set(sbl.into());
    }
}

fn ms_get_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let rs = WebIdlStore::clone_rc::<MediaSourceState>(
        scope,
        args.this().into(),
        InterfaceId::MediaSource,
    )
    .map(|rc| rc.borrow().ready_state)
    .unwrap_or("closed");
    if let Some(s) = v8_str(scope, rs) {
        rv.set(s.into());
    }
}

fn ms_get_duration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let d = WebIdlStore::clone_rc::<MediaSourceState>(
        scope,
        args.this().into(),
        InterfaceId::MediaSource,
    )
    .map(|rc| rc.borrow().duration)
    .unwrap_or(f64::NAN);
    rv.set_double(d);
}

fn ms_set_duration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    if n < 0.0 || n.is_nan() {
        throw_type_error(
            scope,
            "Failed to set the 'duration' property on 'MediaSource': duration must be non-negative.",
        );
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<MediaSourceState>(
        scope,
        args.this().into(),
        InterfaceId::MediaSource,
    ) {
        let mut st = rc.borrow_mut();
        if st.ready_state != "open" {
            drop(st);
            throw_dom_exception(
                scope,
                "Failed to set the 'duration' property on 'MediaSource': The MediaSource's readyState is not 'open'.",
                "InvalidStateError",
            );
            return;
        }
        st.duration = n;
    }
}

fn ms_add_source_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'addSourceBuffer' on 'MediaSource': 1 argument required, but only 0 present.",
        );
        return;
    }
    throw_dom_exception(
        scope,
        "Failed to execute 'addSourceBuffer' on 'MediaSource': The MediaSource's readyState is not 'open'.",
        "InvalidStateError",
    );
}

fn ms_remove_source_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'removeSourceBuffer' on 'MediaSource': 1 argument required, but only 0 present.",
        );
        return;
    }
    throw_dom_exception(
        scope,
        "Failed to execute 'removeSourceBuffer' on 'MediaSource': The SourceBuffer provided is not contained in this MediaSource.",
        "NotFoundError",
    );
}

fn ms_end_of_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let closed = WebIdlStore::clone_rc::<MediaSourceState>(
        scope,
        args.this().into(),
        InterfaceId::MediaSource,
    )
    .is_none_or(|rc| rc.borrow().ready_state != "open");
    if closed {
        throw_dom_exception(
            scope,
            "Failed to execute 'endOfStream' on 'MediaSource': The MediaSource's readyState is not 'open'.",
            "InvalidStateError",
        );
    }
}

fn ms_set_live_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'setLiveSeekableRange' on 'MediaSource': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    throw_dom_exception(
        scope,
        "Failed to execute 'setLiveSeekableRange' on 'MediaSource': The MediaSource's readyState is not 'open'.",
        "InvalidStateError",
    );
}

fn ms_clear_live_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_dom_exception(
        scope,
        "Failed to execute 'clearLiveSeekableRange' on 'MediaSource': The MediaSource's readyState is not 'open'.",
        "InvalidStateError",
    );
}

fn ms_get_onopen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_MS_ONOPEN));
}
fn ms_set_onopen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_MS_ONOPEN, args.get(0));
}
fn ms_get_onended<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_MS_ONENDED));
}
fn ms_set_onended<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_MS_ONENDED, args.get(0));
}
fn ms_get_onclose<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_MS_ONCLOSE));
}
fn ms_set_onclose<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_MS_ONCLOSE, args.get(0));
}

// ============================================================================
// SourceBuffer & SourceBufferList
// ============================================================================

fn sb_get_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let m = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        args.this().into(),
        InterfaceId::SourceBuffer,
    )
    .map(|rc| rc.borrow().mode)
    .unwrap_or("segments");
    if let Some(s) = v8_str(scope, m) {
        rv.set(s.into());
    }
}
fn sb_set_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mode = match s.as_str() {
        "segments" => "segments",
        "sequence" => "sequence",
        _ => return,
    };
    if let Some(rc) = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        args.this().into(),
        InterfaceId::SourceBuffer,
    ) {
        rc.borrow_mut().mode = mode;
    }
}
fn sb_get_updating<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let u = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        args.this().into(),
        InterfaceId::SourceBuffer,
    )
    .is_some_and(|rc| rc.borrow().updating);
    rv.set_bool(u);
}
fn sb_get_buffered<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(tr) = super::media_recorder::new_empty_time_ranges(scope) {
        rv.set(tr.into());
    } else {
        rv.set_null();
    }
}
fn sb_get_ts_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        args.this().into(),
        InterfaceId::SourceBuffer,
    )
    .map(|rc| rc.borrow().timestamp_offset)
    .unwrap_or(0.0);
    rv.set_double(v);
}
fn sb_set_ts_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(n) = args.get(0).number_value(scope) {
        if let Some(rc) = WebIdlStore::clone_rc::<SourceBufferState>(
            scope,
            args.this().into(),
            InterfaceId::SourceBuffer,
        ) {
            rc.borrow_mut().timestamp_offset = n;
        }
    }
}
fn sb_get_aw_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        args.this().into(),
        InterfaceId::SourceBuffer,
    )
    .map(|rc| rc.borrow().append_window_start)
    .unwrap_or(0.0);
    rv.set_double(v);
}
fn sb_set_aw_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(n) = args.get(0).number_value(scope) {
        if let Some(rc) = WebIdlStore::clone_rc::<SourceBufferState>(
            scope,
            args.this().into(),
            InterfaceId::SourceBuffer,
        ) {
            rc.borrow_mut().append_window_start = n;
        }
    }
}
fn sb_get_aw_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        args.this().into(),
        InterfaceId::SourceBuffer,
    )
    .map(|rc| rc.borrow().append_window_end)
    .unwrap_or(f64::INFINITY);
    rv.set_double(v);
}
fn sb_set_aw_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(n) = args.get(0).number_value(scope) {
        if let Some(rc) = WebIdlStore::clone_rc::<SourceBufferState>(
            scope,
            args.this().into(),
            InterfaceId::SourceBuffer,
        ) {
            rc.borrow_mut().append_window_end = n;
        }
    }
}
fn sb_noop<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

macro_rules! priv_eh_pair {
    ($g:ident, $s:ident, $k:expr) => {
        fn $g<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            rv.set(get_event_handler(scope, args.this(), $k));
        }
        fn $s<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            set_event_handler(scope, args.this(), $k, args.get(0));
        }
    };
}

priv_eh_pair!(
    sb_get_onupdatestart,
    sb_set_onupdatestart,
    PRIV_SB_ONUPDATESTART
);
priv_eh_pair!(sb_get_onupdate, sb_set_onupdate, PRIV_SB_ONUPDATE);
priv_eh_pair!(sb_get_onupdateend, sb_set_onupdateend, PRIV_SB_ONUPDATEEND);
priv_eh_pair!(sb_get_onerror, sb_set_onerror, PRIV_SB_ONERROR);
priv_eh_pair!(sb_get_onabort, sb_set_onabort, PRIV_SB_ONABORT);
priv_eh_pair!(sbl_get_onadd, sbl_set_onadd, PRIV_SBL_ONADD);
priv_eh_pair!(sbl_get_onremove, sbl_set_onremove, PRIV_SBL_ONREMOVE);

fn sbl_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let len = get_private(scope, args.this(), PRIV_SBL_ITEMS)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
        .map_or(0, |a| a.length());
    rv.set_uint32(len);
}

fn sbl_iter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let mut elems = Vec::new();
    if let Some(arr) = get_private(scope, args.this(), PRIV_SBL_ITEMS)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        for i in 0..arr.length() {
            if let Some(e) = arr.get_index(scope, i) {
                elems.push(e);
            }
        }
    }
    if let Some(iter) = make_array_iterator(scope, &elems) {
        rv.set(iter);
    }
}

/// Register `MediaSource`, `MediaSourceHandle`, `SourceBuffer`, and
/// `SourceBufferList` (`[Exposed=(Window,Worker)]`).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaSourceHandle).finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SourceBuffer)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("mode", sb_get_mode, sb_set_mode)
        .getter("updating", sb_get_updating)
        .getter("buffered", sb_get_buffered)
        .getter_setter("timestampOffset", sb_get_ts_offset, sb_set_ts_offset)
        .getter_setter("appendWindowStart", sb_get_aw_start, sb_set_aw_start)
        .getter_setter("appendWindowEnd", sb_get_aw_end, sb_set_aw_end)
        .getter_setter("onupdatestart", sb_get_onupdatestart, sb_set_onupdatestart)
        .getter_setter("onupdate", sb_get_onupdate, sb_set_onupdate)
        .getter_setter("onupdateend", sb_get_onupdateend, sb_set_onupdateend)
        .getter_setter("onerror", sb_get_onerror, sb_set_onerror)
        .getter_setter("onabort", sb_get_onabort, sb_set_onabort)
        .method("abort", sb_noop, 0)
        .method("appendBuffer", sb_noop, 1)
        .method("changeType", sb_noop, 1)
        .method("remove", sb_noop, 2)
        .finish();

    let sym_iter = v8::Symbol::get_iterator(scope);
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SourceBufferList)
        .inherit(InterfaceId::EventTarget)
        .getter("length", sbl_get_length)
        .getter_setter("onaddsourcebuffer", sbl_get_onadd, sbl_set_onadd)
        .getter_setter("onremovesourcebuffer", sbl_get_onremove, sbl_set_onremove)
        .symbol_method(sym_iter, "[Symbol.iterator]", sbl_iter, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::MediaSource, ms_ctor, 0)
        .inherit(InterfaceId::EventTarget)
        .static_getter("canConstructInDedicatedWorker", ms_can_construct_in_worker)
        .static_method("isTypeSupported", ms_is_type_supported, 1)
        .getter("sourceBuffers", ms_get_source_buffers)
        .getter("activeSourceBuffers", ms_get_active_source_buffers)
        .getter_setter("duration", ms_get_duration, ms_set_duration)
        .getter_setter("onsourceopen", ms_get_onopen, ms_set_onopen)
        .getter_setter("onsourceended", ms_get_onended, ms_set_onended)
        .getter_setter("onsourceclose", ms_get_onclose, ms_set_onclose)
        .getter("readyState", ms_get_ready_state)
        .method("addSourceBuffer", ms_add_source_buffer, 1)
        .method("clearLiveSeekableRange", ms_clear_live_range, 0)
        .method("endOfStream", ms_end_of_stream, 0)
        .method("removeSourceBuffer", ms_remove_source_buffer, 1)
        .method("setLiveSeekableRange", ms_set_live_range, 2)
        .finish();
}
