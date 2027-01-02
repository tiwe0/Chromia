//! What becomes of a `fetch()`. Each one is settled once: with the answer to its
//! request, or earlier if its signal is aborted or the body that it should send
//! cannot be read.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use deno_core::futures::FutureExt;
use deno_core::v8;
use tokio::sync::oneshot;

use super::abort_reason_or_default;
use super::request_parse::{FetchBody, ParsedFetchRequest, copy_array_buffer_bytes};
use crate::js_runtime::deliveries::{Delivery, deliver};
use crate::js_runtime::extensions::fetch_ext::{Answer, Request};
use crate::js_runtime::webidl::abort;
use crate::js_runtime::webidl::builder::v8_str;
use crate::js_runtime::webidl::net_apis::{Sender, Sent};
use crate::js_runtime::webidl::store::{NativeResponseSpec, WebIdlStore};
use crate::net::ResourceType;

/// The fetches of an isolate that are not settled, by their numbers.
#[derive(Default)]
struct Fetches {
    open: HashMap<u32, Fetch>,
    last: u32,
}

struct Fetch {
    promise: v8::Global<v8::PromiseResolver>,
    /// What may give it up, and the number of the step that does.
    signal: Option<(v8::Global<v8::Object>, u64)>,
    /// Who waits for the body to send.
    body: Option<oneshot::Sender<Vec<u8>>>,
    delivery: Delivery,
}

impl Fetch {
    fn resolve(&self, scope: &mut v8::PinScope, response: v8::Local<v8::Object>) {
        let promise = v8::Local::new(scope, &self.promise);
        promise.resolve(scope, response.into());
    }

    fn reject(&self, scope: &mut v8::PinScope, reason: v8::Local<v8::Value>) {
        let promise = v8::Local::new(scope, &self.promise);
        promise.reject(scope, reason);
    }

    /// Pages know a request that failed by these words.
    fn fail(&self, scope: &mut v8::PinScope) {
        if let Some(message) = v8_str(scope, "Failed to fetch") {
            let error = v8::Exception::type_error(scope, message);
            self.reject(scope, error);
        }
    }
}

/// Take the fetch `number` to settle it, and end its request. `None` if it is
/// settled already.
fn take(scope: &mut v8::PinScope, number: u32) -> Option<Fetch> {
    let fetches = WebIdlStore::try_clone_module_rc::<Fetches>(scope)?;
    let fetch = fetches.borrow_mut().open.remove(&number)?;
    if let Some((signal, step)) = &fetch.signal {
        let signal = v8::Local::new(scope, signal);
        abort::forget_step(scope, signal, *step);
    }
    fetch.delivery.end();
    Some(fetch)
}

/// What settles a fetch with the answer to its request. Without it, as its window is
/// gone, the fetch is forgotten.
struct Settling {
    fetches: Rc<RefCell<Fetches>>,
    number: u32,
    sent: Sent,
}

impl Settling {
    fn has_ended(&self, scope: &mut v8::PinScope, outcome: Result<Answer, String>) {
        let Some(fetch) = take(scope, self.number) else {
            return;
        };
        self.sent
            .has_ended(scope, outcome.as_ref().map_err(String::as_str));
        let url = self.sent.url();
        let answer = match outcome {
            Ok(answer) => answer,
            Err(error) => {
                tracing::debug!(%url, %error, "a fetch has failed");
                return fetch.fail(scope);
            }
        };
        let has_no_body = matches!(answer.status, 101 | 204 | 205 | 304) && answer.body.is_empty();
        let response = NativeResponseSpec {
            resp_type: "basic".to_string(),
            redirected: !answer.url.is_empty() && answer.url != url,
            url: answer.url,
            status: answer.status,
            status_text: answer.status_text,
            headers: answer.headers,
            body: (!has_no_body).then_some(answer.body),
        };
        match WebIdlStore::new_native_response(scope, response) {
            Some(response) => fetch.resolve(scope, response),
            None => fetch.fail(scope),
        }
    }
}

impl Drop for Settling {
    fn drop(&mut self) {
        self.fetches.borrow_mut().open.remove(&self.number);
    }
}

/// Forget all fetches, as another page follows in this isolate.
pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(fetches) = WebIdlStore::try_clone_module_rc::<Fetches>(scope) {
        fetches.borrow_mut().open.clear();
    }
}

/// Send the request of a `fetch()`, and give the promise of its answer.
pub(super) fn dispatch_fetch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    fetch: ParsedFetchRequest<'s>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    let fetches = WebIdlStore::clone_module_rc(scope, Fetches::default)?;
    let number = {
        let mut fetches = fetches.borrow_mut();
        fetches.last = fetches.last.wrapping_add(1);
        fetches.last
    };

    let mut request = Request::new(scope, ResourceType::Fetch, fetch.url);
    request.method = fetch.method;
    request.headers = fetch.headers.sorted_pairs();
    let has_body = !matches!(fetch.body, FetchBody::Empty);
    let settling = Settling {
        fetches: Rc::clone(&fetches),
        number,
        sent: Sent::of(scope, Sender::Fetch, &request, has_body),
    };
    let patience = request.patience();

    let mut give_body = None;
    let answer = match fetch.body {
        FetchBody::Empty => request.send().map(Some).boxed_local(),
        FetchBody::Bytes(bytes) => {
            request.body = Some(bytes);
            request.send().map(Some).boxed_local()
        }
        FetchBody::AsyncArrayBuffer(reading) => {
            let (give, body) = oneshot::channel();
            give_body = Some(give);
            when_read(scope, reading, number);
            let answer = async move {
                // Nobody gives a body that cannot be read, and the fetch has failed.
                request.body = Some(body.await.ok()?);
                Some(request.send().await)
            };
            answer.boxed_local()
        }
    };
    let delivery = deliver(
        scope,
        patience,
        async move |page| {
            if let Some(outcome) = answer.await {
                page.give(outcome).await;
            }
        },
        move |scope, outcome| settling.has_ended(scope, outcome),
    );

    let signal = fetch.signal.map(|signal| {
        let give_up = move |scope: &mut v8::PinScope, signal: v8::Local<v8::Object>| {
            if let Some(fetch) = take(scope, number) {
                let reason = abort_reason_or_default(scope, signal);
                fetch.reject(scope, reason);
            }
        };
        let step = abort::when_aborted(scope, signal, give_up);
        (v8::Global::new(scope, signal), step)
    });
    let fetch = Fetch {
        promise: v8::Global::new(scope, resolver),
        signal,
        body: give_body,
        delivery,
    };
    fetches.borrow_mut().open.insert(number, fetch);
    Some(resolver.get_promise(scope))
}

/// Give the fetch `number` its body when `reading` has ended.
fn when_read(scope: &mut v8::PinScope, reading: v8::Local<v8::Promise>, number: u32) {
    let number = v8::Integer::new_from_unsigned(scope, number).into();
    let is_read = v8::Function::builder(body_is_read)
        .data(number)
        .build(scope);
    let has_failed = v8::Function::builder(body_has_failed)
        .data(number)
        .build(scope);
    if let (Some(is_read), Some(has_failed)) = (is_read, has_failed) {
        reading.then2(scope, is_read, has_failed);
    }
}

fn body_is_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(number) = args.data().uint32_value(scope) else {
        return;
    };
    let body = match v8::Local::<v8::ArrayBuffer>::try_from(args.get(0)) {
        Ok(body) => copy_array_buffer_bytes(scope, body),
        Err(_) => Ok(Vec::new()),
    };
    match body {
        Ok(body) => {
            let fetches = WebIdlStore::try_clone_module_rc::<Fetches>(scope);
            let give = fetches.and_then(|fetches| {
                let mut fetches = fetches.borrow_mut();
                fetches.open.get_mut(&number)?.body.take()
            });
            if let Some(give) = give {
                // The request may have ended in the meantime.
                let _ = give.send(body);
            }
        }
        Err(error) => {
            tracing::debug!(%error, "the body of a fetch is too large");
            if let Some(fetch) = take(scope, number) {
                fetch.fail(scope);
            }
        }
    }
}

fn body_has_failed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let number = args.data().uint32_value(scope);
    if let Some(fetch) = number.and_then(|number| take(scope, number)) {
        fetch.reject(scope, args.get(0));
    }
}
