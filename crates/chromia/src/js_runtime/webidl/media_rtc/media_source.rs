//! Native V8 Media Source Extensions `MediaSource` (`203`),
//! `MediaSourceHandle` (`204`), and W3C MSE attachment/detachment lifecycle
//! (`[Exposed=(Window,Worker)]`).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::media_source_registry::{
    MediaSourceUrlRegistry, dispatch_trusted_event, schedule_mse_macrotask,
};
use super::shared::{get_event_handler, is_media_type_supported, set_event_handler};
use super::source_buffer::{new_source_buffer, sb_mark_removed_and_abort};
use super::source_buffer_list::{
    new_source_buffer_list, sbl_any_updating, sbl_clear_all_buffers, sbl_contains_buffer,
    sbl_push_buffer, sbl_remove_buffer,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, delete_private, get_private, require_construct_call, set_private,
    throw_dom_exception, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_MEDIA_ATTACHED_MS: &str = "__bo_media_attached_ms__";

const PRIV_MS_SBL: &str = "__bo_ms_source_buffers__";
const PRIV_MS_ASBL: &str = "__bo_ms_active_buffers__";
const PRIV_MS_ONOPEN: &str = "__bo_ms_onopen__";
const PRIV_MS_ONENDED: &str = "__bo_ms_onended__";
const PRIV_MS_ONCLOSE: &str = "__bo_ms_onclose__";

struct MediaSourceState {
    ready_state: &'static str,
    duration: f64,
    attached_media_node_id: Option<u32>,
    live_seekable_range: Option<(f64, f64)>,
    generation: u64,
}

fn ensure_ms_sbl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ms_obj: v8::Local<v8::Object>,
    priv_key: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(v) = get_private(scope, ms_obj, priv_key)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(v)
    {
        return Some(obj);
    }
    let sbl = new_source_buffer_list(scope)?;
    set_private(scope, ms_obj, priv_key, sbl.into());
    Some(sbl)
}

// ============================================================================
// MSE Attachment Lifecycle (W3C MSE §2.4.1–§2.4.2)
// ============================================================================

fn ms_open_macrotask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(ms_obj) = payload
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let expected_gen = payload
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0) as u64;
    let Some(rc) =
        WebIdlStore::clone_rc::<MediaSourceState>(scope, ms_obj.into(), InterfaceId::MediaSource)
    else {
        return;
    };
    {
        let mut st = rc.borrow_mut();
        if st.generation != expected_gen || st.attached_media_node_id.is_none() {
            return;
        }
        if st.ready_state == "closed" {
            st.ready_state = "open";
        }
    }
    dispatch_trusted_event(scope, ms_obj, "sourceopen");
}

fn ms_event_macrotask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(ms_obj) = payload
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(ev_type) = payload
        .get_index(scope, 1)
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(scope))
    else {
        return;
    };
    let expected_gen = payload
        .get_index(scope, 2)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0) as u64;
    // Only session-scoped events (`sourceopen`, `sourceended`) require matching
    // `generation`; `sourceclose` records teardown of a completed session even
    // if the element immediately re-attaches in the same JS turn.
    if ev_type != "sourceclose" {
        let still_valid = WebIdlStore::clone_rc::<MediaSourceState>(
            scope,
            ms_obj.into(),
            InterfaceId::MediaSource,
        )
        .is_some_and(|rc| rc.borrow().generation == expected_gen);
        if !still_valid {
            return;
        }
    }
    dispatch_trusted_event(scope, ms_obj, &ev_type);
}

fn queue_ms_event(
    scope: &mut v8::PinScope,
    ms_obj: v8::Local<v8::Object>,
    event_type: &str,
    generation: u64,
) {
    let payload = v8::Array::new(scope, 3);
    payload.set_index(scope, 0, ms_obj.into());
    if let Some(ev_str) = v8_str(scope, event_type) {
        payload.set_index(scope, 1, ev_str.into());
        let gen_val = v8::Number::new(scope, generation as f64);
        payload.set_index(scope, 2, gen_val.into());
        schedule_mse_macrotask(scope, ms_event_macrotask_cb, payload.into());
    }
}

/// Attach `ms_obj` to `media_el` (`media_node_id`), respecting W3C MSE
/// single-attachment (returns `false` without mutating `ms_obj` if already
/// attached to another media element or not `"closed"`).
pub fn attach_media_source_to_element(
    scope: &mut v8::PinScope,
    media_el: v8::Local<v8::Object>,
    media_node_id: u32,
    ms_obj: v8::Local<v8::Object>,
) -> bool {
    let Some(rc) =
        WebIdlStore::clone_rc::<MediaSourceState>(scope, ms_obj.into(), InterfaceId::MediaSource)
    else {
        return false;
    };
    let generation = {
        let mut st = rc.borrow_mut();
        if st.attached_media_node_id.is_some() || st.ready_state != "closed" {
            return false;
        }
        st.attached_media_node_id = Some(media_node_id);
        st.generation = st.generation.wrapping_add(1);
        st.generation
    };
    set_private(scope, media_el, PRIV_MEDIA_ATTACHED_MS, ms_obj.into());

    let payload = v8::Array::new(scope, 2);
    payload.set_index(scope, 0, ms_obj.into());
    let gen_val = v8::Number::new(scope, generation as f64);
    payload.set_index(scope, 1, gen_val.into());
    schedule_mse_macrotask(scope, ms_open_macrotask_cb, payload.into());
    true
}

/// Detach any `MediaSource` currently attached to `media_el` (`media_node_id`):
/// clears `sourceBuffers`/`activeSourceBuffers`, transitions `readyState` to
/// `"closed"`, resets `duration` to `NaN`, and queues `"sourceclose"` if it had
/// opened.
pub fn detach_media_source_from_element(
    scope: &mut v8::PinScope,
    media_el: v8::Local<v8::Object>,
    media_node_id: u32,
) {
    let Some(ms_obj) = get_private(scope, media_el, PRIV_MEDIA_ATTACHED_MS)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    delete_private(scope, media_el, PRIV_MEDIA_ATTACHED_MS);
    let Some(rc) =
        WebIdlStore::clone_rc::<MediaSourceState>(scope, ms_obj.into(), InterfaceId::MediaSource)
    else {
        return;
    };
    let (was_opened, generation) = {
        let mut st = rc.borrow_mut();
        if st.attached_media_node_id != Some(media_node_id) {
            return;
        }
        let opened = st.ready_state != "closed";
        st.ready_state = "closed";
        st.duration = f64::NAN;
        st.attached_media_node_id = None;
        st.live_seekable_range = None;
        st.generation = st.generation.wrapping_add(1);
        (opened, st.generation)
    };
    if let Some(asbl) = get_private(scope, ms_obj, PRIV_MS_ASBL)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        sbl_clear_all_buffers(scope, asbl, false);
    }
    if let Some(sbl) = get_private(scope, ms_obj, PRIV_MS_SBL)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        sbl_clear_all_buffers(scope, sbl, true);
    }
    if was_opened {
        queue_ms_event(scope, ms_obj, "sourceclose", generation);
    }
}

/// Read the `duration` of the `MediaSource` attached to `media_el`, if any.
pub fn attached_media_source_duration(
    scope: &mut v8::PinScope,
    media_el: v8::Local<v8::Object>,
) -> Option<f64> {
    let ms_obj = get_private(scope, media_el, PRIV_MEDIA_ATTACHED_MS)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    WebIdlStore::clone_rc::<MediaSourceState>(scope, ms_obj.into(), InterfaceId::MediaSource)
        .map(|rc| rc.borrow().duration)
}

/// Return `true` iff `ms_obj`'s `readyState` is `"open"`.
pub(super) fn is_media_source_open(scope: &v8::PinScope, ms_obj: v8::Local<v8::Object>) -> bool {
    WebIdlStore::clone_rc::<MediaSourceState>(scope, ms_obj.into(), InterfaceId::MediaSource)
        .is_some_and(|rc| rc.borrow().ready_state == "open")
}

/// Ensure `ms_obj` is `"open"` (re-opening from `"ended"` and queueing
/// `"sourceopen"` per W3C MSE §3.5.1 step 4). Returns `false` if `"closed"`.
pub(super) fn reopen_if_ended(scope: &mut v8::PinScope, ms_obj: v8::Local<v8::Object>) -> bool {
    let Some(rc) =
        WebIdlStore::clone_rc::<MediaSourceState>(scope, ms_obj.into(), InterfaceId::MediaSource)
    else {
        return false;
    };
    let reopen_gen = {
        let mut st = rc.borrow_mut();
        match st.ready_state {
            "open" => None,
            "ended" => {
                st.ready_state = "open";
                Some(st.generation)
            }
            _ => return false,
        }
    };
    if let Some(generation) = reopen_gen {
        queue_ms_event(scope, ms_obj, "sourceopen", generation);
    }
    true
}

// ============================================================================
// MediaSource WebIDL callbacks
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
        attached_media_node_id: None,
        live_seekable_range: None,
        generation: 0,
    }));
    WebIdlStore::wrap(scope, this, InterfaceId::MediaSource, st);
    let _ = ensure_ms_sbl(scope, this, PRIV_MS_SBL);
    let _ = ensure_ms_sbl(scope, this, PRIV_MS_ASBL);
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
    if let Some(sbl) = ensure_ms_sbl(scope, args.this(), PRIV_MS_SBL) {
        rv.set(sbl.into());
    }
}

fn ms_get_active_source_buffers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(asbl) = ensure_ms_sbl(scope, args.this(), PRIV_MS_ASBL) {
        rv.set(asbl.into());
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
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<MediaSourceState>(scope, this.into(), InterfaceId::MediaSource)
    else {
        return;
    };
    if rc.borrow().ready_state != "open" {
        throw_dom_exception(
            scope,
            "Failed to set the 'duration' property on 'MediaSource': The MediaSource's readyState is not 'open'.",
            "InvalidStateError",
        );
        return;
    }
    if let Some(sbl) = ensure_ms_sbl(scope, this, PRIV_MS_SBL)
        && sbl_any_updating(scope, sbl)
    {
        throw_dom_exception(
            scope,
            "Failed to set the 'duration' property on 'MediaSource': Updating attribute is true on one or more SourceBuffers.",
            "InvalidStateError",
        );
        return;
    }
    rc.borrow_mut().duration = n;
}

fn ms_add_source_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'addSourceBuffer' on 'MediaSource': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(mime) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if mime.trim().is_empty() {
        throw_type_error(
            scope,
            "Failed to execute 'addSourceBuffer' on 'MediaSource': The type provided ('') is empty.",
        );
        return;
    }
    if !is_media_type_supported(&mime) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'addSourceBuffer' on 'MediaSource': The type provided ('{mime}') is unsupported."
            ),
            "NotSupportedError",
        );
        return;
    }
    let this = args.this();
    let is_open =
        WebIdlStore::clone_rc::<MediaSourceState>(scope, this.into(), InterfaceId::MediaSource)
            .is_some_and(|rc| rc.borrow().ready_state == "open");
    if !is_open {
        throw_dom_exception(
            scope,
            "Failed to execute 'addSourceBuffer' on 'MediaSource': The MediaSource's readyState is not 'open'.",
            "InvalidStateError",
        );
        return;
    }
    let Some(sb) = new_source_buffer(scope, this, mime) else {
        return;
    };
    if let Some(sbl) = ensure_ms_sbl(scope, this, PRIV_MS_SBL) {
        sbl_push_buffer(scope, sbl, sb);
    }
    if let Some(asbl) = ensure_ms_sbl(scope, this, PRIV_MS_ASBL) {
        sbl_push_buffer(scope, asbl, sb);
    }
    rv.set(sb.into());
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
    let arg = args.get(0);
    if !WebIdlStore::is_instance(scope, arg, InterfaceId::SourceBuffer) {
        throw_type_error(
            scope,
            "Failed to execute 'removeSourceBuffer' on 'MediaSource': parameter 1 is not of type 'SourceBuffer'.",
        );
        return;
    }
    let Ok(sb_obj) = v8::Local::<v8::Object>::try_from(arg) else {
        return;
    };
    let this = args.this();
    let Some(sbl) = ensure_ms_sbl(scope, this, PRIV_MS_SBL) else {
        return;
    };
    if !sbl_contains_buffer(scope, sbl, sb_obj) {
        throw_dom_exception(
            scope,
            "Failed to execute 'removeSourceBuffer' on 'MediaSource': The SourceBuffer provided is not contained in this MediaSource.",
            "NotFoundError",
        );
        return;
    }
    sb_mark_removed_and_abort(scope, sb_obj);
    if let Some(asbl) = ensure_ms_sbl(scope, this, PRIV_MS_ASBL) {
        sbl_remove_buffer(scope, asbl, sb_obj);
    }
    sbl_remove_buffer(scope, sbl, sb_obj);
}

fn ms_end_of_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(err_str) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        if err_str != "network" && err_str != "decode" {
            throw_type_error(
                scope,
                &format!(
                    "Failed to execute 'endOfStream' on 'MediaSource': The provided value '{err_str}' is not a valid enum value of type EndOfStreamError."
                ),
            );
            return;
        }
    }
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<MediaSourceState>(scope, this.into(), InterfaceId::MediaSource)
    else {
        return;
    };
    if rc.borrow().ready_state != "open" {
        throw_dom_exception(
            scope,
            "Failed to execute 'endOfStream' on 'MediaSource': The MediaSource's readyState is not 'open'.",
            "InvalidStateError",
        );
        return;
    }
    if let Some(sbl) = ensure_ms_sbl(scope, this, PRIV_MS_SBL)
        && sbl_any_updating(scope, sbl)
    {
        throw_dom_exception(
            scope,
            "Failed to execute 'endOfStream' on 'MediaSource': The MediaSource's updating attribute is true on one or more of its SourceBuffers.",
            "InvalidStateError",
        );
        return;
    }
    let generation = {
        let mut st = rc.borrow_mut();
        st.ready_state = "ended";
        st.generation
    };
    queue_ms_event(scope, this, "sourceended", generation);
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
    let Some(start) = args.get(0).number_value(scope) else {
        return;
    };
    let Some(end) = args.get(1).number_value(scope) else {
        return;
    };
    if !start.is_finite() || !end.is_finite() {
        throw_type_error(
            scope,
            "Failed to execute 'setLiveSeekableRange' on 'MediaSource': The provided double value is non-finite.",
        );
        return;
    }
    let Some(rc) = WebIdlStore::clone_rc::<MediaSourceState>(
        scope,
        args.this().into(),
        InterfaceId::MediaSource,
    ) else {
        return;
    };
    let mut st = rc.borrow_mut();
    if st.ready_state != "open" {
        drop(st);
        throw_dom_exception(
            scope,
            "Failed to execute 'setLiveSeekableRange' on 'MediaSource': The MediaSource's readyState is not 'open'.",
            "InvalidStateError",
        );
        return;
    }
    if start < 0.0 || start > end {
        drop(st);
        throw_type_error(
            scope,
            "Failed to execute 'setLiveSeekableRange' on 'MediaSource': The start value must be non-negative and less than or equal to end.",
        );
        return;
    }
    st.live_seekable_range = Some((start, end));
}

fn ms_clear_live_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<MediaSourceState>(
        scope,
        args.this().into(),
        InterfaceId::MediaSource,
    ) else {
        return;
    };
    let mut st = rc.borrow_mut();
    if st.ready_state != "open" {
        drop(st);
        throw_dom_exception(
            scope,
            "Failed to execute 'clearLiveSeekableRange' on 'MediaSource': The MediaSource's readyState is not 'open'.",
            "InvalidStateError",
        );
        return;
    }
    st.live_seekable_range = None;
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

/// Register `MediaSource`, `MediaSourceHandle`, `SourceBuffer`, and
/// `SourceBufferList` (`[Exposed=(Window,Worker)]`).
pub(super) fn install(scope: &mut v8::PinScope) {
    MediaSourceUrlRegistry::ensure(scope);
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaSourceHandle).finish();
    super::source_buffer::install(scope);
    super::source_buffer_list::install(scope);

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
