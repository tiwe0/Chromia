//! Live HTTP chunk-streaming HTML fetch, incremental decompression, and
//! speculative `<head>` preload wiring.
//!
//! Feeds decompressed HTML bytes incrementally into Wave 1's
//! [`crate::stylesheet_collector::StreamingPreloadController`] or
//! `LiveHtmlPreloader` while the response body is still downloading on the
//! wire, overlapping `<link rel="stylesheet">`, `<script src>`,
//! `<link rel="modulepreload">`, and `<link rel="preconnect">` with
//! `initial_html_fetch` while enforcing `<head>`-complete CSP and never
//! streaming `3xx` redirects or `Critical-CH` pre-retry responses.

mod preloader;

pub(crate) use preloader::{LiveHtmlPreloader, csp_allows_subresource};

use super::error::NetError;
use super::h1_client::H1StreamEvent;
use super::h2_client::H2StreamEvent;
use super::lock::lock;
use super::policy::ResourceType;
use super::{
    HttpClient, Method, Response, TimingStats, compression, effective_port, h1_client, h2_client,
    h2_retry, has_header, headers, host_header_value, insert_before_priority, intercept_hooks,
    is_plain_http, request_path, resolve_redirect, tls,
};
use crate::stealth::StealthProfile;
use crate::stylesheet_collector::StreamingPreloadController;
use std::collections::HashMap;
use std::io::Write;
use std::time::{Duration, Instant};
use url::Url;

/// Build a [`Response`] from HTTP/2 response parts and wire body bytes.
pub(crate) fn build_response_from_parts(
    parts: http::response::Parts,
    body: Vec<u8>,
    url: &str,
) -> Result<Response, NetError> {
    let mut response = head_of_parts(&parts, url);
    response.body = compression::decompress(&body, content_encoding(&response.headers))?;
    Ok(response)
}

/// The [`Response`] that HTTP/2 response parts begin. It has no body yet.
pub(super) fn head_of_parts(parts: &http::response::Parts, url: &str) -> Response {
    let (headers, set_cookies) = split_h2_headers(&parts.headers);
    Response {
        status: parts.status.as_u16(),
        status_text: parts.status.canonical_reason().unwrap_or("").to_string(),
        headers,
        set_cookies,
        body: Vec::new(),
        url: url.to_string(),
        accept_ch_upgrade: false,
        timings: TimingStats::default(),
    }
}

/// Build a [`Response`] from an HTTP/1.1 [`h1_client::RawResponse`].
pub(crate) fn build_response_from_raw(
    mut raw: h1_client::RawResponse,
    url: &str,
) -> Result<Response, NetError> {
    let body = std::mem::take(&mut raw.body);
    let mut response = head_of_raw(raw, url);
    response.body = compression::decompress(&body, content_encoding(&response.headers))?;
    Ok(response)
}

/// The [`Response`] that an HTTP/1.1 answer begins. It has no body yet.
pub(super) fn head_of_raw(raw: h1_client::RawResponse, url: &str) -> Response {
    let (headers, set_cookies) = split_h1_headers(&raw.headers);
    Response {
        status: raw.status,
        status_text: raw.status_text,
        headers,
        set_cookies,
        body: Vec::new(),
        url: url.to_string(),
        accept_ch_upgrade: false,
        timings: TimingStats::default(),
    }
}

fn split_h2_headers(map: &http::HeaderMap) -> (HashMap<String, String>, Vec<String>) {
    let (mut resp_headers, mut set_cookies) = (HashMap::new(), Vec::new());
    for (key, value) in map {
        if let Ok(v) = value.to_str() {
            if key.as_str().eq_ignore_ascii_case("set-cookie") {
                set_cookies.push(v.to_string());
            } else {
                intercept_hooks::insert_response_header(&mut resp_headers, key.as_str(), v);
            }
        }
    }
    (resp_headers, set_cookies)
}

fn split_h1_headers(pairs: &[(String, String)]) -> (HashMap<String, String>, Vec<String>) {
    let (mut resp_headers, mut set_cookies) = (HashMap::new(), Vec::new());
    for (name, value) in pairs {
        if name.eq_ignore_ascii_case("set-cookie") {
            set_cookies.push(value.clone());
        } else {
            intercept_hooks::insert_response_header(&mut resp_headers, name, value);
        }
    }
    (resp_headers, set_cookies)
}

fn header_ci<'a>(headers: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

pub(super) fn content_encoding(headers: &HashMap<String, String>) -> &str {
    header_ci(headers, "content-encoding")
        .map(str::trim)
        .unwrap_or("")
}

fn is_html_content_type(headers: &HashMap<String, String>) -> bool {
    let Some(ct) = header_ci(headers, "content-type") else {
        return true;
    };
    let lower = ct.to_ascii_lowercase();
    lower.contains("text/html") || lower.contains("application/xhtml+xml")
}

fn extract_csp_headers(headers: &HashMap<String, String>) -> (Vec<String>, Vec<String>) {
    let collect = |name: &str| -> Vec<String> {
        headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
            .collect()
    };
    (
        collect("content-security-policy"),
        collect("content-security-policy-report-only"),
    )
}

/// Sink receiving decompressed HTML chunks incrementally during a `2xx` HTML fetch.
pub(crate) trait HtmlChunkSink {
    fn on_html_chunk(&mut self, chunk: &[u8]);
    fn finish(&mut self);
}

impl HtmlChunkSink for Vec<u8> {
    fn on_html_chunk(&mut self, chunk: &[u8]) {
        self.extend_from_slice(chunk);
    }

    fn finish(&mut self) {}
}

impl HtmlChunkSink for StreamingPreloadController {
    fn on_html_chunk(&mut self, chunk: &[u8]) {
        StreamingPreloadController::on_html_chunk(self, chunk);
    }

    fn finish(&mut self) {
        StreamingPreloadController::finish(self);
    }
}

#[derive(Default)]
struct ChunkBuf(Vec<u8>);

impl Write for ChunkBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

enum DecoderBackend {
    Identity,
    Gzip(Box<flate2::write::GzDecoder<ChunkBuf>>),
    Deflate(Box<flate2::write::DeflateDecoder<ChunkBuf>>),
    Brotli(Box<brotli::DecompressorWriter<ChunkBuf>>),
    Zstd(Box<zstd::stream::write::Decoder<'static, ChunkBuf>>),
    FallbackOnly,
}

/// Incremental wire-chunk decompressor supporting `identity`, `gzip`, `deflate`,
/// `br`, and `zstd`, with automatic fallback to `compression::decompress` at EOF.
pub(super) struct StreamingDecompressor {
    backend: DecoderBackend,
    emitted_any: bool,
    failed: bool,
}

impl StreamingDecompressor {
    pub(super) fn new(encoding_raw: &str) -> Self {
        let backend = match encoding_raw.trim().to_ascii_lowercase().as_str() {
            "" | "identity" => DecoderBackend::Identity,
            "gzip" => {
                DecoderBackend::Gzip(Box::new(flate2::write::GzDecoder::new(ChunkBuf::default())))
            }
            "deflate" => DecoderBackend::Deflate(Box::new(flate2::write::DeflateDecoder::new(
                ChunkBuf::default(),
            ))),
            "br" => DecoderBackend::Brotli(Box::new(brotli::DecompressorWriter::new(
                ChunkBuf::default(),
                4096,
            ))),
            "zstd" => zstd::stream::write::Decoder::new(ChunkBuf::default())
                .map(|d| DecoderBackend::Zstd(Box::new(d)))
                .unwrap_or(DecoderBackend::FallbackOnly),
            _ => DecoderBackend::FallbackOnly,
        };
        Self {
            backend,
            emitted_any: false,
            failed: false,
        }
    }

    fn write_and_drain<W: Write>(
        dec: &mut W,
        buf_fn: impl FnOnce(&mut W) -> &mut ChunkBuf,
        wire_chunk: &[u8],
        failed: &mut bool,
        emitted_any: &mut bool,
        sink: &mut dyn HtmlChunkSink,
    ) {
        if dec.write_all(wire_chunk).is_err() {
            *failed = true;
            return;
        }
        let _ = dec.flush();
        let out = std::mem::take(&mut buf_fn(dec).0);
        if !out.is_empty() {
            *emitted_any = true;
            sink.on_html_chunk(&out);
        }
    }

    /// Whether nothing more can be read: the encoding is unknown, or what has come
    /// does not fit to it.
    pub(super) fn has_failed(&self) -> bool {
        self.failed || matches!(self.backend, DecoderBackend::FallbackOnly)
    }

    pub(super) fn push_wire(&mut self, wire_chunk: &[u8], sink: &mut dyn HtmlChunkSink) {
        if wire_chunk.is_empty() || self.failed {
            return;
        }
        let (f, e) = (&mut self.failed, &mut self.emitted_any);
        match &mut self.backend {
            DecoderBackend::Identity => {
                *e = true;
                sink.on_html_chunk(wire_chunk);
            }
            DecoderBackend::Gzip(d) => {
                Self::write_and_drain(d.as_mut(), |x| x.get_mut(), wire_chunk, f, e, sink)
            }
            DecoderBackend::Deflate(d) => {
                Self::write_and_drain(d.as_mut(), |x| x.get_mut(), wire_chunk, f, e, sink)
            }
            DecoderBackend::Brotli(d) => {
                Self::write_and_drain(d.as_mut(), |x| x.get_mut(), wire_chunk, f, e, sink)
            }
            DecoderBackend::Zstd(d) => {
                Self::write_and_drain(d.as_mut(), |x| x.get_mut(), wire_chunk, f, e, sink)
            }
            DecoderBackend::FallbackOnly => {}
        }
    }

    fn finish_and_flush(mut self, final_body: &[u8], sink: &mut dyn HtmlChunkSink) {
        if !self.failed {
            let tail: Option<Vec<u8>> = match self.backend {
                DecoderBackend::Identity | DecoderBackend::FallbackOnly => None,
                DecoderBackend::Gzip(dec) => dec.finish().ok().map(|b| b.0),
                DecoderBackend::Deflate(dec) => dec.finish().ok().map(|b| b.0),
                DecoderBackend::Brotli(mut dec) => {
                    let _ = dec.flush();
                    dec.into_inner().ok().map(|b| b.0)
                }
                DecoderBackend::Zstd(mut dec) => {
                    let _ = dec.flush();
                    Some(dec.into_inner().0)
                }
            };
            if let Some(bytes) = tail
                && !bytes.is_empty()
            {
                self.emitted_any = true;
                sink.on_html_chunk(&bytes);
            }
        }
        if !self.emitted_any && !final_body.is_empty() {
            sink.on_html_chunk(final_body);
        }
        sink.finish();
    }
}

struct StreamState<'a, S, F> {
    url: &'a str,
    defer_critical_ch: bool,
    make_sink: &'a mut F,
    sink: Option<S>,
    decompressor: Option<StreamingDecompressor>,
}

impl<S: HtmlChunkSink, F: FnMut(u16, &HashMap<String, String>, &str) -> Option<S>>
    StreamState<'_, S, F>
{
    fn reset(&mut self) {
        self.sink = None;
        self.decompressor = None;
    }

    fn on_headers(&mut self, status: u16, hmap: &HashMap<String, String>) {
        let will_retry_ch = self.defer_critical_ch && HttpClient::needs_critical_ch_retry(hmap);
        if !will_retry_ch && let Some(s) = (self.make_sink)(status, hmap, self.url) {
            self.decompressor = Some(StreamingDecompressor::new(content_encoding(hmap)));
            self.sink = Some(s);
        }
    }

    fn on_chunk(&mut self, wire_chunk: &[u8]) {
        if let (Some(dec), Some(sink)) = (self.decompressor.as_mut(), self.sink.as_mut()) {
            dec.push_wire(wire_chunk, sink);
        }
    }

    fn on_h1_event(&mut self, ev: H1StreamEvent<'_>) {
        match ev {
            H1StreamEvent::Headers(status, raw_hdrs) => {
                let (hmap, _) = split_h1_headers(raw_hdrs);
                self.on_headers(status, &hmap);
            }
            H1StreamEvent::Chunk(wire_chunk) => self.on_chunk(wire_chunk),
        }
    }

    fn on_h2_event(&mut self, ev: H2StreamEvent<'_>) {
        match ev {
            H2StreamEvent::Headers(parts) => {
                let (hmap, _) = split_h2_headers(&parts.headers);
                self.on_headers(parts.status.as_u16(), &hmap);
            }
            H2StreamEvent::Chunk(wire_chunk) => self.on_chunk(wire_chunk),
        }
    }

    fn finish(mut self, final_body: &[u8]) -> Option<S> {
        if let (Some(dec), Some(sink)) = (self.decompressor.take(), self.sink.as_mut()) {
            dec.finish_and_flush(final_body, sink);
        }
        self.sink
    }
}

fn deliver_buffered_sink<S, F>(resp: Response, make_sink: &mut F) -> (Response, Option<S>)
where
    S: HtmlChunkSink,
    F: FnMut(u16, &HashMap<String, String>, &str) -> Option<S>,
{
    let mut sink = make_sink(resp.status, &resp.headers, &resp.url);
    if let Some(ref mut s) = sink {
        s.on_html_chunk(&resp.body);
        s.finish();
    }
    (resp, sink)
}

/// Redirect-following GET that streams decompressed `2xx` HTML chunks into a
/// fresh [`LiveHtmlPreloader`] while the response body downloads.
pub(crate) async fn get_follow_with_live_preload(
    client: &HttpClient,
    url: &str,
    max_redirects: u8,
    profile: &StealthProfile,
    enforce_csp: bool,
    fetch_cap: Duration,
) -> Result<(Response, Option<LiveHtmlPreloader>), NetError> {
    get_follow_streaming(client, url, max_redirects, |status, hdrs, final_url| {
        if !(200..300).contains(&status) || !is_html_content_type(hdrs) {
            return None;
        }
        let (csp, csp_ro) = extract_csp_headers(hdrs);
        Some(LiveHtmlPreloader::new(
            final_url,
            client.clone(),
            profile.clone(),
            csp,
            csp_ro,
            enforce_csp,
            fetch_cap,
        ))
    })
    .await
}

/// Redirect-following GET wired directly to Wave 1's [`StreamingPreloadController`].
pub async fn get_follow_with_controller(
    client: &HttpClient,
    url: &str,
    max_redirects: u8,
    profile: &StealthProfile,
    enforce_csp: bool,
    fetch_cap: Duration,
) -> Result<(Response, Option<StreamingPreloadController>), NetError> {
    get_follow_streaming(client, url, max_redirects, |status, hdrs, final_url| {
        if !(200..300).contains(&status) || !is_html_content_type(hdrs) {
            return None;
        }
        let (csp, csp_ro) = extract_csp_headers(hdrs);
        Some(StreamingPreloadController::new(
            final_url,
            client.clone(),
            profile.clone(),
            csp,
            csp_ro,
            enforce_csp,
            fetch_cap,
        ))
    })
    .await
}

/// Redirect-following GET delivering incremental decompressed HTML chunks to
/// `make_sink` strictly for the final `2xx` HTML response (never for `3xx`
/// redirects or `Critical-CH` pre-retry responses).
pub(crate) async fn get_follow_streaming<S, F>(
    client: &HttpClient,
    url: &str,
    max_redirects: u8,
    mut make_sink: F,
) -> Result<(Response, Option<S>), NetError>
where
    S: HtmlChunkSink,
    F: FnMut(u16, &HashMap<String, String>, &str) -> Option<S>,
{
    let mut current_url = url.to_string();
    for _ in 0..max_redirects {
        let (resp, sink) = Box::pin(get_single_hop_streaming(
            client,
            &current_url,
            &mut make_sink,
        ))
        .await?;
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308)
            && let Some(loc) = resp.headers.get("location")
        {
            current_url = resolve_redirect(&current_url, loc)?;
            continue;
        }
        return Ok((resp, sink));
    }
    Box::pin(get_single_hop_streaming(
        client,
        &current_url,
        &mut make_sink,
    ))
    .await
}

async fn get_single_hop_streaming<S, F>(
    client: &HttpClient,
    url: &str,
    make_sink: &mut F,
) -> Result<(Response, Option<S>), NetError>
where
    S: HtmlChunkSink,
    F: FnMut(u16, &HashMap<String, String>, &str) -> Option<S>,
{
    let parsed = Url::parse(url)?;
    let host = parsed
        .host_str()
        .ok_or_else(|| NetError::Http(format!("no host in URL: {url}")))?;
    let accept_ch_upgraded = client.has_accept_ch(host).await;
    let mut hdrs = headers::nav_headers_for_url(&client.profile, url, accept_ch_upgraded);
    let meta = intercept_hooks::HookMeta {
        resource_type: Some(ResourceType::Document),
        ..Default::default()
    };

    if let Some(early) =
        intercept_hooks::apply_policy_or_mock(client, meta, "GET", url, &hdrs, None)
    {
        return Ok(deliver_buffered_sink(early?, make_sink));
    }
    if let Some(cached) =
        intercept_hooks::try_subresource_cache_hit(client, meta, "GET", url, &hdrs)
    {
        return Ok(deliver_buffered_sink(
            intercept_hooks::response_from_cached(url, cached),
            make_sink,
        ));
    }

    let h3_started = Instant::now();
    if let Ok(resp) = client.try_h3_request(url, Method::Get, &[]).await {
        intercept_hooks::record_network_completion(
            client,
            meta,
            "GET",
            url,
            &hdrs,
            None,
            &resp,
            h3_started.elapsed().as_millis() as u64,
        );
        return Ok(deliver_buffered_sink(resp, make_sink));
    }

    if !has_header(&hdrs, "cookie") {
        let cookies = lock(&client.cookies).cookies_for(&parsed);
        if let Some(cookies) = cookies {
            insert_before_priority(&mut hdrs, "cookie".to_string(), cookies);
        }
    }

    let started = Instant::now();
    let plain_http = is_plain_http(&parsed);
    let port = effective_port(&parsed);
    let host_hdr = host_header_value(&parsed, host);
    let path = request_path(&parsed);
    let defer_critical_ch = !accept_ch_upgraded;
    let mut state = StreamState {
        url,
        defer_critical_ch,
        make_sink,
        sink: None,
        decompressor: None,
    };

    let response = if plain_http {
        let mut tcp_stream = client.connect_tcp(host, port).await?;
        let raw = h1_client::send_get_streaming(&mut tcp_stream, &host_hdr, &path, &hdrs, |ev| {
            state.on_h1_event(ev);
        })
        .await?;
        build_response_from_raw(raw, url)?
    } else {
        let mut h2_result: Option<(http::response::Parts, Vec<u8>)> = None;
        for attempt in 0..2 {
            let (mut sender, conn_gen) = match client.get_sender(host, port).await {
                Ok(pair) => pair,
                Err(e) => {
                    tracing::debug!(host = %host, error = %e, "[net] H2 streaming connect failed");
                    break;
                }
            };
            state.reset();
            match h2_client::send_get_streaming(&mut sender, url, host, &hdrs, |ev| {
                state.on_h2_event(ev);
            })
            .await
            {
                Ok(res) => {
                    h2_result = Some(res);
                    break;
                }
                Err(e) => {
                    let _ = client.pool.evict_if_generation(host, port, conn_gen).await;
                    state.reset();
                    if attempt == 0 && h2_retry::is_stale_conn_error(&e) {
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        if let Some((parts, resp_body)) = h2_result {
            build_response_from_parts(parts, resp_body, url)?
        } else {
            state.reset();
            let tcp_stream = client.connect_tcp(host, port).await?;
            let mut tls_stream = tls::connect_tls_for_target(
                &client.tls_connector,
                &client.profile,
                host,
                port,
                tcp_stream,
            )
            .await?;
            let raw =
                h1_client::send_get_streaming(&mut tls_stream, &host_hdr, &path, &hdrs, |ev| {
                    state.on_h1_event(ev);
                })
                .await?;
            build_response_from_raw(raw, url)?
        }
    };

    let finished_sink = state.finish(&response.body);
    client.learn_alt_svc(url, &response.headers).await;
    let mut final_response = response;
    final_response.accept_ch_upgrade = client.learn_accept_ch(host, &final_response.headers).await;
    client
        .store_set_cookies(&parsed, &final_response.set_cookies)
        .await;

    let will_retry_ch =
        defer_critical_ch && HttpClient::needs_critical_ch_retry(&final_response.headers);
    intercept_hooks::record_network_completion(
        client,
        intercept_hooks::HookMeta {
            skip_download_capture: will_retry_ch,
            ..meta
        },
        "GET",
        url,
        &hdrs,
        None,
        &final_response,
        started.elapsed().as_millis() as u64,
    );

    if will_retry_ch {
        return Box::pin(get_single_hop_streaming(client, url, make_sink)).await;
    }
    Ok((final_response, finished_sink))
}
