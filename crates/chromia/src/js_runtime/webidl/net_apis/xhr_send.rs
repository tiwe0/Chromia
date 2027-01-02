//! `XMLHttpRequest.prototype.send()`, and what the object and its listeners hear of
//! the answer.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use deno_core::v8;

use super::sent::{Sender, Sent};
use super::shared::{MAX_BODY_BYTES, fire_progress_event, fire_simple_event, serialize_xhr_body};
use super::xhr::{XHR_DONE, XHR_HEADERS_RECEIVED, XHR_LOADING, XHR_OPENED, XhrState};
use crate::js_runtime::deliveries::deliver;
use crate::js_runtime::extensions::fetch_ext::{Answer, Request};
use crate::js_runtime::webidl::builder::throw_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::net::ResourceType;
use crate::v8_deadline;

/// How long a script stands still for the answer to a synchronous request.
const SYNC_LIMIT: Duration = Duration::from_secs(15);

/// Why there is no answer.
enum Failure {
    Error(String),
    Timeout,
}

/// The request of a `send()`. By the time that it ends, the object may have given it
/// up, or sent another one.
struct Sending {
    xhr: Rc<RefCell<XhrState>>,
    number: u64,
    sent: Sent,
}

impl Sending {
    /// Whether the object still waits for it.
    fn is_current(&self) -> bool {
        let xhr = self.xhr.borrow();
        !xhr.aborted && xhr.send_seq == self.number
    }

    /// Change the object and tell its listeners, as the request has ended.
    fn has_ended(
        &self,
        scope: &mut v8::PinScope,
        object: v8::Local<v8::Object>,
        outcome: Result<Answer, Failure>,
    ) {
        if !self.is_current() {
            return;
        }
        let (error, event) = match outcome {
            Ok(answer) if answer.body.len() > MAX_BODY_BYTES => {
                ("the answer is too large".to_string(), "error")
            }
            Ok(answer) => {
                self.sent.has_ended(scope, Ok(&answer));
                return self.succeed(scope, object, answer);
            }
            Err(Failure::Error(error)) => (error, "error"),
            Err(Failure::Timeout) => ("timed out".to_string(), "timeout"),
        };
        self.sent.has_ended(scope, Err(&error));
        self.fail(scope, object, event);
    }

    fn succeed(&self, scope: &mut v8::PinScope, object: v8::Local<v8::Object>, answer: Answer) {
        let size = answer.body.len() as f64;
        {
            let mut xhr = self.xhr.borrow_mut();
            xhr.status = answer.status;
            xhr.status_text = answer.status_text;
            xhr.response_url = answer.url;
            xhr.resp_headers = answer.headers;
            xhr.raw_bytes = answer.body;
        }
        let steps: [(u16, &[&str]); 3] = [
            (XHR_HEADERS_RECEIVED, &[]),
            (XHR_LOADING, &["progress"]),
            (XHR_DONE, &["load", "loadend"]),
        ];
        for (ready_state, events) in steps {
            self.enter(ready_state);
            fire_simple_event(scope, object, "readystatechange");
            for event in events {
                if self.is_current() {
                    fire_progress_event(scope, object, event, size, size, true);
                }
            }
            if !self.is_current() {
                return;
            }
        }
    }

    fn fail(&self, scope: &mut v8::PinScope, object: v8::Local<v8::Object>, event: &str) {
        self.enter(XHR_DONE);
        fire_simple_event(scope, object, "readystatechange");
        for event in [event, "loadend"] {
            if self.is_current() {
                fire_progress_event(scope, object, event, 0.0, 0.0, false);
            }
        }
    }

    fn enter(&self, ready_state: u16) {
        let mut xhr = self.xhr.borrow_mut();
        xhr.ready_state = ready_state;
        xhr.send_flag = ready_state != XHR_DONE;
    }
}

/// `XMLHttpRequest.prototype.send(body = null)`
pub(super) fn xhr_send<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let object = args.this();
    let Some(xhr) =
        WebIdlStore::clone_rc::<XhrState>(scope, object.into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    let is_open = {
        let xhr = xhr.borrow();
        xhr.ready_state == XHR_OPENED && !xhr.send_flag
    };
    if !is_open {
        throw_dom_exception(
            scope,
            "Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.",
            "InvalidStateError",
        );
        return;
    }

    let mut request = Request::new(scope, ResourceType::Xhr, xhr.borrow().url.clone());
    request.method = xhr.borrow().method.clone();
    request.headers = xhr.borrow().req_headers.clone();
    if !matches!(request.method.as_str(), "GET" | "HEAD") {
        let Ok((body, kind)) = serialize_xhr_body(scope, args.get(0)) else {
            return;
        };
        request.body = Some(body);
        if let Some((kind, replaces)) = kind {
            let headers = &mut request.headers;
            let is_kind = |name: &str| name.eq_ignore_ascii_case("content-type");
            headers.retain(|(name, _)| !(replaces && is_kind(name)));
            if !headers.iter().any(|(name, _)| is_kind(name)) {
                headers.push(("content-type".to_string(), kind));
            }
        }
    }

    let (number, is_async) = {
        let mut xhr = xhr.borrow_mut();
        xhr.send_flag = true;
        xhr.aborted = false;
        xhr.send_seq = xhr.send_seq.wrapping_add(1);
        (xhr.send_seq, xhr.async_flag)
    };
    let has_body = request.body.as_ref().is_some_and(|body| !body.is_empty());
    let sending = Sending {
        xhr: Rc::clone(&xhr),
        number,
        sent: Sent::of(scope, Sender::Xhr, &request, has_body),
    };
    if !is_async {
        let outcome = request.send_and_wait(SYNC_LIMIT).map_err(Failure::Error);
        // A script that must end has no listeners any more.
        if !v8_deadline::must_stop() {
            sending.has_ended(scope, object, outcome);
        }
        return;
    }

    fire_progress_event(scope, object, "loadstart", 0.0, 0.0, false);
    if !sending.is_current() {
        return;
    }
    let limit = match xhr.borrow().timeout {
        0 => Duration::MAX,
        timeout => Duration::from_millis(timeout.into()),
    };
    let patience = request.patience();
    let answer = request.send();
    let object = v8::Global::new(scope, object);
    let delivery = deliver(
        scope,
        patience,
        async move |page| {
            let outcome = match tokio::time::timeout(limit, answer).await {
                Ok(answer) => answer.map_err(Failure::Error),
                Err(_) => Err(Failure::Timeout),
            };
            page.give(outcome).await;
        },
        move |scope, outcome| {
            let object = v8::Local::new(scope, &object);
            sending.has_ended(scope, object, outcome);
        },
    );
    xhr.borrow_mut().request = Some(delivery);
}
