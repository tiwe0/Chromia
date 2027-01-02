//! HTTP/1.1 fallback client using httparse.
//!
//! Used when ALPN negotiates `http/1.1` instead of `h2`.

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::net::error::NetError;
use crate::net::h1_body::{Body, Rest};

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

/// Send a GET request, and return as soon as the head of its answer is there.
pub(super) async fn open<S>(
    mut stream: S,
    host: &str,
    path: &str,
    headers: &[(String, String)],
) -> Result<(RawResponse, Body<S>), NetError>
where
    S: AsyncReadExt + AsyncWriteExt + Unpin,
{
    write_request(&mut stream, "GET", host, path, headers, None).await?;
    read_head(stream, false).await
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
    let (mut response, mut body) = read_head(stream, head_request).await?;
    on_event(H1StreamEvent::Headers(response.status, &response.headers));
    while let Some(piece) = body.next().await? {
        on_event(H1StreamEvent::Chunk(piece));
        response.body.extend_from_slice(piece);
    }
    Ok(response)
}

/// Read the head of an answer. Its body is still to come.
async fn read_head<S>(mut stream: S, head_request: bool) -> Result<(RawResponse, Body<S>), NetError>
where
    S: AsyncReadExt + Unpin,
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

    // RFC 9110 §6.4.1: HEAD, 1xx, 204, 304 have no message body.
    let rest = if head_request || status == 204 || status == 304 || (100..200).contains(&status) {
        Rest::Nothing
    } else if chunked {
        Rest::Chunks
    } else if let Some(len) = content_length {
        Rest::Bytes(len)
    } else {
        Rest::All
    };
    let response = RawResponse {
        status,
        status_text,
        headers,
        body: Vec::new(),
    };
    Ok((response, Body::new(stream, rest, buf, header_len)))
}

type ParsedH1Headers = (u16, String, Vec<(String, String)>, Option<u64>, bool);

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
    let mut content_length: Option<u64> = None;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A server can say any length, but no memory is taken before something comes.
    #[tokio::test]
    async fn a_made_up_length_costs_nothing() {
        for length in [1 << 40, u64::MAX] {
            let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\nshort");
            let (_, mut body) = read_head(answer.as_bytes(), false).await.unwrap();
            assert_eq!(body.next().await.unwrap(), Some(&b"short"[..]));
            assert_eq!(body.next().await.unwrap(), None);
        }
    }
}
