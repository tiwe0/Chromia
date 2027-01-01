//! HTTP/1.1 fallback client using httparse.
//!
//! Used when ALPN negotiates `http/1.1` instead of `h2`.

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::net::error::NetError;

/// Raw HTTP/1.1 response before decompression.
pub struct RawResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Send an HTTP/1.1 GET request over a stream.
pub async fn send_get<S>(
    stream: &mut S,
    host: &str,
    path: &str,
    headers: &[(String, String)],
) -> Result<RawResponse, NetError>
where
    S: AsyncReadExt + AsyncWriteExt + Unpin,
{
    send_request(stream, "GET", host, path, headers, None).await
}

/// Incremental event emitted by [`send_get_streaming`].
pub enum H1StreamEvent<'a> {
    Headers(u16, &'a [(String, String)]),
    Chunk(&'a [u8]),
}

/// Send an HTTP/1.1 GET request and deliver response headers plus raw body
/// chunks incrementally as they arrive on the wire.
pub async fn send_get_streaming<S, F>(
    stream: &mut S,
    host: &str,
    path: &str,
    headers: &[(String, String)],
    mut on_event: F,
) -> Result<RawResponse, NetError>
where
    S: AsyncReadExt + AsyncWriteExt + Unpin,
    F: FnMut(H1StreamEvent<'_>),
{
    write_request(stream, "GET", host, path, headers, None).await?;
    read_response_streaming(stream, false, &mut on_event).await
}

/// Send an HTTP/1.1 POST request over a stream.
pub async fn send_post<S>(
    stream: &mut S,
    host: &str,
    path: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<RawResponse, NetError>
where
    S: AsyncReadExt + AsyncWriteExt + Unpin,
{
    send_request(stream, "POST", host, path, headers, Some(body)).await
}

/// Send an HTTP/1.1 request with an arbitrary method and optional body.
pub async fn send_method<S>(
    stream: &mut S,
    method: &str,
    host: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> Result<RawResponse, NetError>
where
    S: AsyncReadExt + AsyncWriteExt + Unpin,
{
    send_request(stream, method, host, path, headers, body).await
}

async fn send_request<S>(
    stream: &mut S,
    method: &str,
    host: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> Result<RawResponse, NetError>
where
    S: AsyncReadExt + AsyncWriteExt + Unpin,
{
    write_request(stream, method, host, path, headers, body).await?;
    // Read the response (RFC 9110 §6.4.1: HEAD responses carry no body).
    let no_body = method.eq_ignore_ascii_case("HEAD");
    read_response_streaming(stream, no_body, &mut |_| {}).await
}

async fn write_request<S>(
    stream: &mut S,
    method: &str,
    host: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> Result<(), NetError>
where
    S: AsyncWriteExt + Unpin,
{
    // Build the request using Title-Case names and specific order for H1.
    // Real Chrome H1 order: Host, Connection, (Content-Length), then others.
    let mut request = format!("{method} {path} HTTP/1.1\r\n");
    request.push_str(&format!("Host: {host}\r\n"));
    request.push_str("Connection: keep-alive\r\n");

    if let Some(body) = body {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }

    for (name, value) in headers {
        let lk = name.to_lowercase();
        // Skip headers we already added or pseudo-headers from H2 layer
        if lk == "host" || lk == "connection" || lk == "content-length" || lk.starts_with(':') {
            continue;
        }

        // Normalize casing to Title-Case for H1 (e.g., user-agent -> User-Agent)
        let h1_name = normalize_h1_header_name(name);
        request.push_str(&format!("{h1_name}: {value}\r\n"));
    }
    request.push_str("\r\n");

    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| NetError::Http(format!("failed to write request: {e}")))?;

    if let Some(body) = body {
        stream
            .write_all(body)
            .await
            .map_err(|e| NetError::Http(format!("failed to write body: {e}")))?;
    }

    stream
        .flush()
        .await
        .map_err(|e| NetError::Http(format!("failed to flush: {e}")))?;
    Ok(())
}

async fn read_response_streaming<S, F>(
    stream: &mut S,
    head_request: bool,
    on_event: &mut F,
) -> Result<RawResponse, NetError>
where
    S: AsyncReadExt + Unpin,
    F: FnMut(H1StreamEvent<'_>),
{
    let mut buf = Vec::with_capacity(8192);
    let header_len;

    // Read until we find the end of headers (\r\n\r\n). Keep read buffers on
    // the heap so async state machines stay compact under debug builds.
    let mut tmp = vec![0u8; 4096];
    loop {
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|e| NetError::Http(format!("read error: {e}")))?;
        if n == 0 {
            return Err(NetError::Http(
                "connection closed before headers".to_string(),
            ));
        }
        buf.extend_from_slice(&tmp[..n]);

        if let Some(pos) = find_header_end(&buf) {
            header_len = pos + 4; // include \r\n\r\n
            break;
        }

        if buf.len() > 65536 {
            return Err(NetError::Http("headers too large".to_string()));
        }
    }
    drop(tmp);

    let (status, status_text, headers, content_length, chunked) =
        parse_h1_response_headers(&buf[..header_len])?;

    on_event(H1StreamEvent::Headers(status, &headers));

    // Read the body (RFC 9110 §6.4.1: HEAD, 1xx, 204, 304 have no message body).
    let body_start = &buf[header_len..];
    let mut on_chunk = |slice: &[u8]| on_event(H1StreamEvent::Chunk(slice));
    let body = if head_request || status == 204 || status == 304 || (100..200).contains(&status) {
        Vec::new()
    } else if chunked {
        read_chunked_body_streaming(stream, body_start, &mut on_chunk).await?
    } else if let Some(len) = content_length {
        read_content_length_body_streaming(stream, body_start, len, &mut on_chunk).await?
    } else {
        // Read until connection close
        read_until_close_streaming(stream, body_start, &mut on_chunk).await?
    };

    Ok(RawResponse {
        status,
        status_text,
        headers,
        body,
    })
}

type ParsedH1Headers = (u16, String, Vec<(String, String)>, Option<usize>, bool);

/// Synchronous header parser so `httparse::EMPTY_HEADER` array stays off the
/// enclosing async future's state machine.
fn parse_h1_response_headers(header_bytes: &[u8]) -> Result<ParsedH1Headers, NetError> {
    let mut parsed_headers = [httparse::EMPTY_HEADER; 128];
    let mut response = httparse::Response::new(&mut parsed_headers);
    response
        .parse(header_bytes)
        .map_err(|e| NetError::Http(format!("failed to parse response: {e}")))?;

    let status = response.code.unwrap_or(0);
    let status_text = response.reason.unwrap_or("").to_string();

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut content_length: Option<usize> = None;
    let mut chunked = false;

    for header in response.headers.iter() {
        let name = header.name.to_lowercase();
        let value = String::from_utf8_lossy(header.value).to_string();
        if name == "content-length" {
            content_length = value.parse().ok();
        }
        if name == "transfer-encoding" && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        }
        headers.push((name, value));
    }
    Ok((status, status_text, headers, content_length, chunked))
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Standard Chrome H1 header casing normalization.
/// H2 uses lowercase exclusively, but H1 uses Title-Case.
fn normalize_h1_header_name(name: &str) -> String {
    match name.to_lowercase().as_str() {
        "upgrade-insecure-requests" => "Upgrade-Insecure-Requests".to_string(),
        "user-agent" => "User-Agent".to_string(),
        "accept" => "Accept".to_string(),
        "accept-encoding" => "Accept-Encoding".to_string(),
        "accept-language" => "Accept-Language".to_string(),
        "referer" => "Referer".to_string(),
        "cookie" => "Cookie".to_string(),
        "origin" => "Origin".to_string(),
        "priority" => "Priority".to_string(),
        "content-type" => "Content-Type".to_string(),
        s if s.starts_with("sec-") => {
            // sec-ch-ua -> Sec-Ch-Ua, sec-fetch-site -> Sec-Fetch-Site
            let parts: Vec<String> = s
                .split('-')
                .map(|p| {
                    let mut c = p.chars();
                    match c.next() {
                        None => String::new(),
                        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                    }
                })
                .collect();
            parts.join("-")
        }
        _ => {
            // Default to capitalized first letter of each part
            let parts: Vec<String> = name
                .split('-')
                .map(|p| {
                    let mut c = p.chars();
                    match c.next() {
                        None => String::new(),
                        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                    }
                })
                .collect();
            parts.join("-")
        }
    }
}

async fn read_content_length_body_streaming<S, OnChunk>(
    stream: &mut S,
    initial: &[u8],
    content_length: usize,
    on_chunk: &mut OnChunk,
) -> Result<Vec<u8>, NetError>
where
    S: AsyncReadExt + Unpin,
    OnChunk: FnMut(&[u8]),
{
    let mut body = Vec::with_capacity(content_length);
    let init_take = initial.len().min(content_length);
    if init_take > 0 {
        body.extend_from_slice(&initial[..init_take]);
        on_chunk(&initial[..init_take]);
    }

    let mut tmp = vec![0u8; 8192];
    while body.len() < content_length {
        let max_read = std::cmp::min(tmp.len(), content_length - body.len());
        let n = stream
            .read(&mut tmp[..max_read])
            .await
            .map_err(|e| NetError::Http(format!("body read error: {e}")))?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
        on_chunk(&tmp[..n]);
    }

    Ok(body)
}

async fn read_chunked_body_streaming<S, OnChunk>(
    stream: &mut S,
    initial: &[u8],
    on_chunk: &mut OnChunk,
) -> Result<Vec<u8>, NetError>
where
    S: AsyncReadExt + Unpin,
    OnChunk: FnMut(&[u8]),
{
    let mut raw = Vec::from(initial);
    let mut decoded = Vec::new();
    let mut tmp = vec![0u8; 8192];

    loop {
        // Ensure we have enough data for the next chunk header
        while !contains_crlf(&raw) {
            let n = stream
                .read(&mut tmp[..4096])
                .await
                .map_err(|e| NetError::Http(format!("chunked read error: {e}")))?;
            if n == 0 {
                return Ok(decoded);
            }
            raw.extend_from_slice(&tmp[..n]);
        }

        // Parse chunk size
        let crlf_pos = match raw.windows(2).position(|w| w == b"\r\n") {
            Some(pos) => pos,
            None => {
                return Err(NetError::Http(
                    "malformed chunked encoding: missing CRLF".into(),
                ));
            }
        };
        let size_str = std::str::from_utf8(&raw[..crlf_pos])
            .map_err(|e| NetError::Http(format!("invalid chunk size: {e}")))?;
        // Handle chunk extensions (size;ext=val)
        let size_str = size_str.split(';').next().unwrap_or(size_str).trim();
        let chunk_size = usize::from_str_radix(size_str, 16)
            .map_err(|e| NetError::Http(format!("invalid chunk size '{size_str}': {e}")))?;

        if chunk_size == 0 {
            break; // Last chunk
        }

        // Consume the size line
        raw.drain(..crlf_pos + 2);

        // Stream chunk payload bytes immediately as they arrive (even inside large chunks).
        let mut remaining = chunk_size;
        if !raw.is_empty() {
            let avail = raw.len().min(remaining);
            decoded.extend_from_slice(&raw[..avail]);
            on_chunk(&raw[..avail]);
            raw.drain(..avail);
            remaining -= avail;
        }
        while remaining > 0 {
            let n = stream
                .read(&mut tmp)
                .await
                .map_err(|e| NetError::Http(format!("chunk data read error: {e}")))?;
            if n == 0 {
                return Err(NetError::Http("unexpected EOF in chunked body".to_string()));
            }
            let take = n.min(remaining);
            decoded.extend_from_slice(&tmp[..take]);
            on_chunk(&tmp[..take]);
            remaining -= take;
            if n > take {
                raw.extend_from_slice(&tmp[take..n]);
            }
        }

        // Consume trailing \r\n after the chunk payload
        while raw.len() < 2 {
            let mut crlf_tmp = [0u8; 64];
            let n = stream
                .read(&mut crlf_tmp)
                .await
                .map_err(|e| NetError::Http(format!("chunk trailer read error: {e}")))?;
            if n == 0 {
                return Err(NetError::Http("unexpected EOF in chunked body".to_string()));
            }
            raw.extend_from_slice(&crlf_tmp[..n]);
        }
        raw.drain(..2);
    }

    Ok(decoded)
}

fn contains_crlf(buf: &[u8]) -> bool {
    buf.windows(2).any(|w| w == b"\r\n")
}

async fn read_until_close_streaming<S, OnChunk>(
    stream: &mut S,
    initial: &[u8],
    on_chunk: &mut OnChunk,
) -> Result<Vec<u8>, NetError>
where
    S: AsyncReadExt + Unpin,
    OnChunk: FnMut(&[u8]),
{
    let mut body = Vec::from(initial);
    if !initial.is_empty() {
        on_chunk(initial);
    }
    let mut tmp = vec![0u8; 8192];
    loop {
        let n = stream
            .read(&mut tmp)
            .await
            .map_err(|e| NetError::Http(format!("read error: {e}")))?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
        on_chunk(&tmp[..n]);
    }
    Ok(body)
}
