//! Native V8 implementation of WHATWG HTML §9.2 `EventSource` (Server-Sent
//! Events, `[Exposed=(Window,Worker)]`, inherits `EventTarget`).
//!
//! Its events reach the page through [`deliver`], which a loading page waits for
//! only for a moment, and end with the page.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;
use tokio::sync::Notify;

use super::event_stream::{self, StreamEvent};
use super::shared::{
    MAX_FRAME_BYTES, fire_message_event, fire_simple_event, get_event_handler, set_event_handler,
    url_origin_string,
};
use crate::js_runtime::deliveries::{PATIENCE, deliver};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, require_construct_call, throw_dom_exception, throw_type_error,
    to_rust_string, try_get_opt_bool, v8_str,
};
use crate::js_runtime::webidl::navigation::resolve_url;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const ES_CONNECTING: u16 = 0;
const ES_OPEN: u16 = 1;
const ES_CLOSED: u16 = 2;

const PRIV_ES_ONOPEN: &str = "__bo_es_onopen__";
const PRIV_ES_ONMESSAGE: &str = "__bo_es_onmessage__";
const PRIV_ES_ONERROR: &str = "__bo_es_onerror__";

struct EventSourceState {
    url: String,
    origin: String,
    with_credentials: bool,
    ready_state: u16,
    /// Wakes what reads the stream as soon as the page closes it.
    closed: Rc<Notify>,
}

enum News {
    Opened,
    Event(StreamEvent),
    Failed,
    /// Nothing comes any more.
    Ended,
}

/// Read the stream at `url` for `source`, until it ends, is `closed`, or the page
/// is over.
fn connect(
    scope: &mut v8::PinScope,
    source: v8::Local<v8::Object>,
    url: String,
    closed: Rc<Notify>,
) {
    let source = v8::Global::new(scope, source);
    deliver(
        scope,
        PATIENCE,
        async move |page| {
            page.give(News::Opened).await;
            let events = tokio::select! {
                events = event_stream::read(&url) => events,
                () = closed.notified() => return,
            };
            match events {
                Some(events) => {
                    for event in events {
                        page.give(News::Event(event)).await;
                    }
                }
                None => page.give(News::Failed).await,
            }
            page.give(News::Ended).await;
        },
        move |scope, news| {
            let source = v8::Local::new(scope, &source);
            hear(scope, source, news);
        },
    );
}

fn hear(scope: &mut v8::PinScope, source: v8::Local<v8::Object>, news: News) {
    let Some(rc) =
        WebIdlStore::clone_rc::<EventSourceState>(scope, source.into(), InterfaceId::EventSource)
    else {
        return;
    };
    if rc.borrow().ready_state == ES_CLOSED {
        return;
    }
    match news {
        News::Opened => {
            rc.borrow_mut().ready_state = ES_OPEN;
            fire_simple_event(scope, source, "open");
        }
        News::Event(event) => {
            if event.data.len() <= MAX_FRAME_BYTES
                && let Some(data) = v8_str(scope, &event.data)
            {
                let origin = rc.borrow().origin.clone();
                let (name, last_id) = (&event.name, &event.last_id);
                fire_message_event(scope, source, name, data.into(), &origin, last_id);
            }
        }
        News::Failed => fire_simple_event(scope, source, "error"),
        News::Ended => rc.borrow_mut().ready_state = ES_CLOSED,
    }
}

fn es_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "EventSource") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'EventSource': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw_url) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut with_credentials = false;
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to construct 'EventSource': The provided value is not of type 'EventSourceInit'.",
            );
            return;
        };
        let Ok(wc) = try_get_opt_bool(scope, dict, "withCredentials") else {
            return;
        };
        with_credentials = wc.unwrap_or(false);
    }

    let Some(resolved_url) = resolve_url(scope, &raw_url).map(String::from) else {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to construct 'EventSource': Cannot open an EventSource to '{raw_url}'. The URL is invalid."
            ),
            "SyntaxError",
        );
        return;
    };
    let this = args.this();
    let closed = Rc::new(Notify::new());
    let state = Rc::new(RefCell::new(EventSourceState {
        origin: url_origin_string(&resolved_url),
        url: resolved_url.clone(),
        with_credentials,
        ready_state: ES_CONNECTING,
        closed: Rc::clone(&closed),
    }));
    WebIdlStore::wrap(scope, this, InterfaceId::EventSource, state);
    connect(scope, this, resolved_url, closed);
}

fn es_get_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<EventSourceState>(
        scope,
        args.this().into(),
        InterfaceId::EventSource,
    ) {
        let u = rc.borrow().url.clone();
        if let Some(s) = v8_str(scope, &u) {
            rv.set(s.into());
        }
    }
}

fn es_get_with_credentials<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<EventSourceState>(
        scope,
        args.this().into(),
        InterfaceId::EventSource,
    ) {
        rv.set_bool(rc.borrow().with_credentials);
    }
}

fn es_get_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<EventSourceState>(
        scope,
        args.this().into(),
        InterfaceId::EventSource,
    ) {
        rv.set_uint32(u32::from(rc.borrow().ready_state));
    }
}

fn es_get_onopen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_ES_ONOPEN, rv);
}

fn es_set_onopen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_ES_ONOPEN, args.get(0));
}

fn es_get_onmessage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_ES_ONMESSAGE, rv);
}

fn es_set_onmessage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_ES_ONMESSAGE, args.get(0));
}

fn es_get_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_ES_ONERROR, rv);
}

fn es_set_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_ES_ONERROR, args.get(0));
}

fn es_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<EventSourceState>(
        scope,
        args.this().into(),
        InterfaceId::EventSource,
    ) {
        let mut state = rc.borrow_mut();
        state.ready_state = ES_CLOSED;
        state.closed.notify_one();
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::EventSource, es_ctor, 1)
        .inherit(InterfaceId::EventTarget)
        .getter("url", es_get_url)
        .getter("withCredentials", es_get_with_credentials)
        .getter("readyState", es_get_ready_state)
        .getter_setter("onopen", es_get_onopen, es_set_onopen)
        .getter_setter("onmessage", es_get_onmessage, es_set_onmessage)
        .getter_setter("onerror", es_get_onerror, es_set_onerror)
        .constant_u32("CONNECTING", u32::from(ES_CONNECTING))
        .constant_u32("OPEN", u32::from(ES_OPEN))
        .constant_u32("CLOSED", u32::from(ES_CLOSED))
        .method("close", es_close, 0)
        .finish();
}
