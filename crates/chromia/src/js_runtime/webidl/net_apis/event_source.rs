//! Native V8 implementation of WHATWG HTML §9.2 `EventSource` (Server-Sent
//! Events, `[Exposed=(Window,Worker)]`, inherits `EventTarget`).
//!
//! Its events reach the page through [`deliver`], which a loading page waits for
//! only for a moment, and end with the page.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::event_stream::{News, Stream};
use super::shared::{fire_message_event, fire_simple_event, get_event_handler, set_event_handler};
use crate::js_runtime::deliveries::{Delivery, PATIENCE, deliver};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, require_construct_call, throw_dom_exception, throw_type_error,
    to_rust_string, try_get_opt_bool, v8_str,
};
use crate::js_runtime::webidl::fetch_fn::drain_csp_violations_native;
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
    /// What reads the stream.
    delivery: Option<Delivery>,
}

/// Read `stream` for `source`, until that is closed or the page is over.
fn connect(scope: &mut v8::PinScope, source: v8::Local<v8::Object>, stream: Stream) -> Delivery {
    let source = v8::Global::new(scope, source);
    let read = async move |page| stream.read(page).await;
    deliver(scope, PATIENCE, read, move |scope, news| {
        let source = v8::Local::new(scope, &source);
        hear(scope, source, news);
    })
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
            if let Some(data) = v8_str(scope, &event.data) {
                let origin = rc.borrow().origin.clone();
                let (name, last_id) = (&event.name, &event.last_id);
                fire_message_event(scope, source, name, data.into(), &origin, last_id);
            }
        }
        News::Lost => {
            rc.borrow_mut().ready_state = ES_CONNECTING;
            fire_simple_event(scope, source, "error");
        }
        News::Failed => {
            rc.borrow_mut().ready_state = ES_CLOSED;
            drain_csp_violations_native(scope);
            fire_simple_event(scope, source, "error");
        }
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
    let stream = Stream::new(scope, &resolved_url);
    let state = Rc::new(RefCell::new(EventSourceState {
        origin: stream.origin.clone(),
        url: resolved_url,
        with_credentials,
        ready_state: ES_CONNECTING,
        delivery: None,
    }));
    WebIdlStore::wrap(scope, this, InterfaceId::EventSource, Rc::clone(&state));
    let delivery = connect(scope, this, stream);
    state.borrow_mut().delivery = Some(delivery);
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
        if let Some(delivery) = state.delivery.take() {
            delivery.end();
        }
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
