//! The requests of scripts: those of `fetch()`, `XMLHttpRequest` and `EventSource`,
//! and those for the images that they ask for.

use std::time::Duration;

use deno_core::futures::FutureExt;
use deno_core::futures::future::LocalBoxFuture;
use deno_core::{JsRuntime, v8};
use url::{Origin, Url};

use super::{
    LONG_POLL_EXEMPT_AGE, blocking, check_csp, client_of, is_sse_request_headers,
    tab_id_from_op_state,
};
use crate::js_runtime::extensions::worker_ext::get_blob_bytes;
use crate::js_runtime::webidl::navigation;
use crate::net::csp::Directive;
use crate::net::intercept_hooks::{self, HookMeta};
use crate::net::live_answer::LiveAnswer;
use crate::net::{HttpClient, PolicyDecision, ResourceType, Response, TimingStats, blocker};
use crate::perf_profile::{self, OpKind};
use crate::script_runner::{decode_data_uri, is_data_uri, resolve_http_url};
use crate::stealth::chrome_160_linux;

/// Servers let a request hang until they have news, or drop those that they
/// dislike. Each ends at some time, as in Chrome.
const LIMIT: Duration = Duration::from_secs(300);

/// What a script asks for.
#[derive(Clone)]
pub(crate) struct Request {
    /// The client of the page or worker.
    client: Option<HttpClient>,
    kind: ResourceType,
    /// The whole address, without a fragment.
    url: String,
    /// Who asks, as far as the server is told.
    origin: Option<String>,
    /// The tab that it belongs to, for those who watch the network.
    tab_id: Option<String>,
    pub(crate) method: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<Vec<u8>>,
}

/// Why there is no answer.
pub(crate) enum Failure {
    /// The page must not ask, or there is nothing to ask. Another time it is the same.
    Refused(String),
    /// Nobody has answered.
    Lost(String),
}

/// What comes back.
#[derive(Default)]
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) status_text: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
    pub(crate) url: String,
}

impl Request {
    /// A `GET` request of the page or worker that `scope` is in.
    pub(crate) fn new(scope: &mut v8::PinScope, kind: ResourceType, mut url: String) -> Self {
        if let Some(fragment) = url.find('#') {
            url.truncate(fragment);
        }
        let origin = (kind != ResourceType::Image).then(|| navigation::origin(scope));
        let origin = origin.filter(Origin::is_tuple);
        let state = JsRuntime::op_state_from(scope);
        let state = state.borrow();
        Self {
            client: client_of(&state),
            kind,
            url,
            origin: origin.map(|origin| origin.ascii_serialization()),
            tab_id: tab_id_from_op_state(&state),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
        }
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    /// Whether the server may go on for ever with its answer.
    fn is_event_stream(&self) -> bool {
        is_sse_request_headers(&self.headers)
    }

    /// How long a page that loads waits for the answer.
    pub(crate) fn patience(&self) -> Duration {
        match self.is_event_stream() {
            true => Duration::ZERO,
            false => LONG_POLL_EXEMPT_AGE,
        }
    }

    /// Send it. Whether the page may do so is decided at once, and not when
    /// somebody waits for the answer.
    pub(crate) fn send(mut self) -> LocalBoxFuture<'static, Result<Answer, String>> {
        let at_hand = self.at_hand();
        let active = super::track_active_js_fetch(self.is_event_stream());
        let answer = async move {
            let _profile = perf_profile::scope(OpKind::OpFetch);
            let _active = active;
            match at_hand? {
                Some(answer) => Ok(answer),
                None => in_time(self.ask()).await,
            }
        };
        answer.boxed_local()
    }

    /// Send it like [`Self::send`], but return as soon as the answer begins. That may
    /// go on for ever.
    pub(crate) fn open(mut self) -> LocalBoxFuture<'static, Result<LiveAnswer, Failure>> {
        let at_hand = self.at_hand();
        let answer = async move {
            match at_hand.map_err(Failure::Refused)? {
                Some(answer) => Ok(LiveAnswer::here(answer.into())),
                None => in_time(self.ask_for_stream()).await.map_err(Failure::Lost),
            }
        };
        answer.boxed_local()
    }

    /// Send it, and stand still until the answer is there, for at most `limit`.
    pub(crate) fn send_and_wait(mut self, limit: Duration) -> Result<Answer, String> {
        if let Some(answer) = self.at_hand()? {
            return Ok(answer);
        }
        let _active = super::track_active_resource();
        let answer = blocking::wait_for(limit, async move || {
            // The connections of the page stand still with it.
            let client = self.client.map(|client| client.clone_with_fresh_pool());
            self.client = client.transpose().map_err(|error| error.to_string())?;
            self.ask().await
        });
        answer.unwrap_or_else(|| Err(format!("no answer after {} s", limit.as_secs())))
    }

    /// The answer, if it takes no request on the network.
    fn at_hand(&mut self) -> Result<Option<Answer>, String> {
        for (name, _) in &mut self.headers {
            name.make_ascii_lowercase();
        }
        self.method.make_ascii_uppercase();
        self.look_at_policy()?;
        if let Some(contents) = self.contents_of_address() {
            return contents.map(Some);
        }

        let Some(url) = resolve_http_url("", &self.url) else {
            return Err(format!("unsupported or malformed URL '{}'", self.url));
        };
        self.url = url;
        let kind = match self.kind {
            ResourceType::Image => "image",
            _ => "xmlhttprequest",
        };
        if blocker::should_block(&self.url, "", kind) {
            return Ok(Some(self.found(Vec::new(), Vec::new())));
        }
        // These have a body, even if it is empty. The others only have one if there
        // is something in it.
        let has_body = match self.method.as_str() {
            "POST" | "PUT" | "PATCH" => true,
            "GET" | "HEAD" => false,
            _ => self.body.as_ref().is_some_and(|body| !body.is_empty()),
        };
        self.body = has_body.then(|| self.body.take().unwrap_or_default());
        match &self.client {
            Some(client) => self.answer_of_host(client),
            None => Ok(None),
        }
    }

    /// Whether the Content Security Policy of the page allows it. Otherwise it fails
    /// like one that nobody answers.
    fn look_at_policy(&self) -> Result<(), String> {
        let directive = match self.kind {
            ResourceType::Image => Directive::ImgSrc,
            _ => Directive::ConnectSrc,
        };
        // Of an address that holds its contents only the scheme matters.
        let address = match is_data_uri(&self.url) {
            true => "data:,",
            false => &self.url,
        };
        let Ok(address) = Url::parse(address) else {
            return Ok(());
        };
        check_csp(directive, &address, None, false)
            .map_err(|directive| format!("refused by the {directive} of the page"))
    }

    /// What is at an address whose contents are in itself (`data:`) or in this
    /// process (`blob:`).
    fn contents_of_address(&self) -> Option<Result<Answer, String>> {
        let named = |name: &str, value| (name.to_string(), value);
        let found = if is_data_uri(&self.url) {
            decode_data_uri(&self.url).map(|data| {
                let headers = vec![named("content-type", data.content_type)];
                self.found(headers, data.body)
            })
        } else if self.url.starts_with("blob:") {
            let blob = (self.method == "GET").then(|| get_blob_bytes(&self.url));
            blob.flatten().map(|(bytes, kind)| {
                let length = bytes.len().to_string();
                let headers = vec![named("content-length", length), named("content-type", kind)];
                self.found(headers, bytes)
            })
        } else {
            return None;
        };
        Some(found.ok_or_else(|| "there is nothing at this address".to_string()))
    }

    fn found(&self, headers: Vec<(String, String)>, body: Vec<u8>) -> Answer {
        Answer {
            status: 200,
            status_text: "OK".to_string(),
            headers,
            body,
            url: self.url.clone(),
        }
    }

    /// What the rules of the host say to this request.
    fn answer_of_host(&self, client: &HttpClient) -> Result<Option<Answer>, String> {
        let decision = intercept_hooks::check_policy(client, &self.method, &self.url, self.kind);
        let payload = match decision {
            PolicyDecision::Allow => return Ok(None),
            PolicyDecision::Block => return Err("blocked by network policy".to_string()),
            PolicyDecision::Mock(payload) => payload,
        };
        let response = intercept_hooks::response_from_mock(&self.url, payload);
        intercept_hooks::record_mock_capture(
            client,
            self.tab_id.as_deref(),
            &self.method,
            &self.url,
            Some(&self.headers),
            self.body.as_deref(),
            &response,
        );
        Ok(Some(response.into()))
    }

    /// The client that asks the network.
    fn take_client(&mut self) -> Result<HttpClient, String> {
        let client = self.client.take();
        let client = client.map_or_else(|| HttpClient::new(&chrome_160_linux()), Ok);
        client.map_err(|error| error.to_string())
    }

    async fn ask_for_stream(mut self) -> Result<LiveAnswer, String> {
        let client = self.take_client()?;
        let answer = client.open(
            &self.url,
            &self.headers,
            self.origin.as_deref(),
            self.tab_id,
        );
        answer.await.map_err(|error| error.to_string())
    }

    async fn ask(mut self) -> Result<Answer, String> {
        let client = self.take_client()?;
        let about = HookMeta {
            resource_type: Some(self.kind),
            tab_id: self.tab_id.as_deref(),
            skip_policy: true,
            skip_capture: false,
            skip_download_capture: true,
        };
        let (body, origin) = (self.body.as_deref(), self.origin.as_deref());
        let answer = client
            .send_fetch_with_meta(&self.method, &self.url, body, &self.headers, origin, about)
            .await;
        answer.map(Answer::from).map_err(|error| error.to_string())
    }
}

/// What `answer` gives, unless it takes too long.
async fn in_time<T>(answer: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    let answer = tokio::time::timeout(LIMIT, answer).await;
    answer.unwrap_or_else(|_| Err(format!("no answer after {} s", LIMIT.as_secs())))
}

impl From<Answer> for Response {
    fn from(answer: Answer) -> Self {
        Self {
            status: answer.status,
            status_text: answer.status_text,
            headers: answer.headers.into_iter().collect(),
            set_cookies: Vec::new(),
            body: answer.body,
            url: answer.url,
            accept_ch_upgrade: false,
            timings: TimingStats::default(),
        }
    }
}

impl From<Response> for Answer {
    fn from(response: Response) -> Self {
        let headers = response.headers.into_iter();
        let mut headers: Vec<_> = headers
            .map(|(name, value)| (name.to_ascii_lowercase(), value))
            .collect();
        headers.sort_unstable();
        Self {
            status: response.status,
            status_text: response.status_text,
            headers,
            body: response.body,
            url: response.url,
        }
    }
}
