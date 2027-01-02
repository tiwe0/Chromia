//! What becomes of the requests of scripts besides their answers: the list of them
//! for those who look at a page from outside, the entries of `performance`, and the
//! cookies that come with an answer.

use std::collections::HashMap;

use deno_core::{JsRuntime, v8};

use crate::js_runtime::extensions::fetch_ext::{Answer, Request, with_client_of};
use crate::js_runtime::internal_state::{
    InternalFetchLogEntry, PerfResourceEntry, merge_js_cookies_str, push_fetch_log,
    push_perf_resource_entry,
};
use crate::js_runtime::webidl::navigation;
use crate::js_runtime::webidl::performance::read_now_ms;
use crate::net::HttpClient;
use crate::net::lock::lock;

/// Who has sent a request, as the list calls it.
#[derive(Clone, Copy)]
pub(in crate::js_runtime::webidl) enum Sender {
    Fetch,
    Xhr,
}

/// A request that is on its way.
pub(in crate::js_runtime::webidl) struct Sent {
    sender: Sender,
    method: String,
    url: String,
    has_body: bool,
    started: f64,
}

impl Sent {
    pub(in crate::js_runtime::webidl) fn of(
        scope: &mut v8::PinScope,
        sender: Sender,
        request: &Request,
        has_body: bool,
    ) -> Self {
        Self {
            sender,
            method: request.method.to_ascii_uppercase(),
            url: request.url().to_string(),
            has_body,
            started: read_now_ms(scope, 0.0),
        }
    }

    pub(in crate::js_runtime::webidl) fn url(&self) -> &str {
        &self.url
    }

    /// Note how it has ended, and show the page the cookies that it has got.
    pub(in crate::js_runtime::webidl) fn has_ended(
        &self,
        scope: &mut v8::PinScope,
        outcome: Result<&Answer, &str>,
    ) {
        if !self.url.starts_with("http") {
            return;
        }
        let took = read_now_ms(scope, 0.0) - self.started;
        let took = (took.max(0.0) * 100.0).round() / 100.0;
        let answer = outcome.ok();
        let headers = answer.iter().flat_map(|answer| &answer.headers);
        let headers: HashMap<_, _> = headers
            .map(|(name, value)| (name.clone(), value.chars().take(300).collect()))
            .collect();
        let source = match self.sender {
            Sender::Fetch => "fetch",
            Sender::Xhr => "xhr",
        };
        let entry = InternalFetchLogEntry {
            method: self.method.clone(),
            url: self.url.clone(),
            status: answer.map(|answer| answer.status),
            ok: Some(answer.is_some_and(|answer| (200..300).contains(&answer.status))),
            has_body: self.has_body,
            duration_ms: answer.map(|_| took),
            error: outcome.err().map(|error| error.chars().take(200).collect()),
            source: source.to_string(),
            response_headers: headers,
        };
        push_fetch_log(scope, entry);

        let Some(answer) = answer else {
            return;
        };
        let initiator = match self.sender {
            Sender::Fetch => "fetch",
            Sender::Xhr => "xmlhttprequest",
        };
        let entry = PerfResourceEntry {
            url: self.url.clone(),
            entry_type: initiator.to_string(),
            start_time: self.started,
            duration: took,
            size: answer.body.len() as f64,
        };
        push_perf_resource_entry(scope, entry);
        show_cookies(scope);
    }
}

/// Give `document.cookie` what the page may see of its cookies. Those of another
/// site that it has asked stay hidden.
fn show_cookies(scope: &mut v8::PinScope) {
    let page = navigation::current_url(scope);
    if !matches!(page.scheme(), "http" | "https") {
        return;
    }
    let cookies_of = |client: &HttpClient| lock(&client.cookies()).js_cookies_for(&page);
    let cookies = with_client_of(&JsRuntime::op_state_from(scope).borrow(), cookies_of);
    if let Some(cookies) = cookies.flatten() {
        merge_js_cookies_str(scope, &cookies);
    }
}
