//! Answers that are read while they come, such as the streams of events that never
//! end.

use std::time::Instant;

use tokio::io::{AsyncRead, AsyncWrite};
use url::Url;

use super::capture::{ExchangeInput, NetworkInterceptor};
use super::error::NetError;
use super::h1_body;
use super::lock::lock;
use super::streaming_html::{self, StreamingDecompressor};
use super::{
    HttpClient, Response, effective_port, h1_client, h2_client, h2_retry, has_header, headers,
    host_header_value, insert_before_priority, intercept_hooks, is_plain_http, merge_headers,
    request_path, tls,
};

/// How much of a body is kept for those who watch the network.
const MAX_KEPT: usize = 1 << 20;

/// An answer whose body is still to come. Those who watch the network hear of it
/// when this is dropped.
pub(crate) struct LiveAnswer {
    /// What has come, with as much of the body as is kept.
    head: Response,
    body: Body,
    decoder: StreamingDecompressor,
    /// How it was asked for, if it came over the network.
    request: Option<Request>,
}

struct Request {
    client: HttpClient,
    tab_id: Option<String>,
    headers: Vec<(String, String)>,
    started: Instant,
}

enum Body {
    Here(Option<Vec<u8>>),
    OverHttp1(h1_body::Body<Box<dyn Connection>>),
    OverHttp2(http2::RecvStream),
}

trait Connection: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> Connection for T {}

impl LiveAnswer {
    /// One that is there already.
    pub(crate) fn here(mut head: Response) -> Self {
        let body = Body::Here(Some(std::mem::take(&mut head.body)));
        Self {
            head,
            body,
            decoder: StreamingDecompressor::new(""),
            request: None,
        }
    }

    pub(crate) fn status(&self) -> u16 {
        self.head.status
    }

    /// The value of the header `name`, which is written in lower case.
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        let mut headers = self.head.headers.iter();
        let found = headers.find(|(key, _)| key.eq_ignore_ascii_case(name));
        found.map(|(_, value)| value.as_str())
    }

    /// The next piece of the body, or `None` at its end.
    pub(crate) async fn next(&mut self) -> Result<Option<Vec<u8>>, NetError> {
        loop {
            let mut decoded = Vec::new();
            let len = match &mut self.body {
                Body::Here(body) => return Ok(body.take()),
                Body::OverHttp1(body) => match body.next().await? {
                    Some(piece) => {
                        self.decoder.push_wire(piece, &mut decoded);
                        piece.len()
                    }
                    None => return Ok(None),
                },
                Body::OverHttp2(body) => match h2_client::next_piece(body).await? {
                    Some(piece) => {
                        self.decoder.push_wire(&piece, &mut decoded);
                        piece.len()
                    }
                    None => return Ok(None),
                },
            };
            self.watch(len, &decoded);
            if self.decoder.has_failed() {
                return Err(NetError::Http("cannot decode the body".into()));
            }
            if !decoded.is_empty() {
                return Ok(Some(decoded));
            }
        }
    }

    /// Count `len` bytes that have come, and keep what they mean if somebody wants
    /// to see it.
    fn watch(&mut self, len: usize, decoded: &[u8]) {
        let Some(request) = &self.request else {
            return;
        };
        request.client.meter().record_rx(len as u64);
        if request.watched().is_some() {
            let kept = &mut self.head.body;
            let len = decoded.len().min(MAX_KEPT - kept.len());
            kept.extend_from_slice(&decoded[..len]);
        }
    }
}

impl Drop for LiveAnswer {
    fn drop(&mut self) {
        let Some((request, interceptor)) = self.request.as_ref().and_then(Request::watched) else {
            return;
        };
        interceptor.record_exchange(ExchangeInput {
            tab_id: request.tab_id.as_deref(),
            method: "GET",
            url: &self.head.url,
            status: self.head.status,
            response_headers: &self.head.headers,
            response_body: &self.head.body,
            request_headers: Some(&request.headers),
            request_body: None,
            duration_ms: request.started.elapsed().as_millis() as u64,
        });
    }
}

impl Request {
    /// This, and who records it, if somebody does.
    fn watched(&self) -> Option<(&Self, &NetworkInterceptor)> {
        let interceptor = self.client.interceptor()?;
        (interceptor.has_capture_interest()).then_some((self, interceptor.as_ref()))
    }
}

impl HttpClient {
    /// Send a `GET` request of a script, and return as soon as the head of the
    /// answer is there.
    pub(crate) async fn open(
        &self,
        url: &str,
        extra_headers: &[(String, String)],
        origin: Option<&str>,
        tab_id: Option<String>,
    ) -> Result<LiveAnswer, NetError> {
        let started = Instant::now();
        let address = Url::parse(url)?;
        let host = address.host_str();
        let host = host.ok_or_else(|| NetError::Http(format!("no host in URL: {url}")))?;
        let port = effective_port(&address);

        let mut headers = headers::nav_headers_fetch(&self.profile, url, origin);
        merge_headers(&mut headers, extra_headers);
        if !has_header(&headers, "cookie")
            && let Some(cookies) = lock(&self.cookies).cookies_for(&address)
        {
            insert_before_priority(&mut headers, "cookie".to_string(), cookies);
        }

        let over_http2 = match is_plain_http(&address) {
            true => None,
            false => {
                let get_sender = || self.get_sender(host, port);
                let send = |mut sender| {
                    let headers = &headers;
                    let method = http::Method::GET;
                    async move { h2_client::open(&mut sender, method, url, headers, None).await }
                };
                let pool = &self.pool;
                h2_retry::send_h2_with_pool_retry(pool, host, port, url, false, get_sender, send)
                    .await?
            }
        };
        let (mut head, body) = match over_http2 {
            Some(answer) => {
                let (parts, body) = answer.into_parts();
                let head = streaming_html::head_of_parts(&parts, url);
                (head, Body::OverHttp2(body))
            }
            None => {
                let stream = self.connect_tcp(host, port).await?;
                let stream: Box<dyn Connection> = match is_plain_http(&address) {
                    true => Box::new(stream),
                    false => {
                        let (connector, profile) = (&self.tls_connector, &self.profile);
                        let tls =
                            tls::connect_tls_for_target(connector, profile, host, port, stream);
                        Box::new(tls.await?)
                    }
                };
                let (host, path) = (host_header_value(&address, host), request_path(&address));
                let (raw, body) = h1_client::open(stream, &host, &path, &headers).await?;
                (streaming_html::head_of_raw(raw, url), Body::OverHttp1(body))
            }
        };

        self.learn_alt_svc(url, &head.headers).await;
        head.accept_ch_upgrade = self.learn_accept_ch(host, &head.headers).await;
        self.store_set_cookies(&address, &head.set_cookies).await;
        intercept_hooks::count_exchange(self, "GET", url, &headers, None, &head);
        let encoding = streaming_html::content_encoding(&head.headers);
        Ok(LiveAnswer {
            decoder: StreamingDecompressor::new(encoding),
            request: Some(Request {
                client: self.clone(),
                tab_id,
                headers,
                started,
            }),
            head,
            body,
        })
    }
}
