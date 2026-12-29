//! HTTP/2 stale-connection classification and generation-guarded retry/eviction
//! shared by all `HttpClient` GET/POST H2 paths.
//!
//! Guarantees that:
//! - Every `h2_client::send_*` error (both `attempt == 0` and `attempt == 1`,
//!   whether matched as stale or not) evicts ONLY the failed connection
//!   generation via [`ConnectionPool::evict_if_generation`] so dead senders
//!   never poison subsequent requests and stale concurrent failures never evict
//!   a newer healthy connection.
//! - Retries happen at most once (on `attempt == 0 && is_stale_conn_error(&e)`),
//!   preventing accidental double-POSTs on non-stale errors.

use std::future::Future;

use crate::net::error::NetError;
use crate::net::pool::ConnectionPool;

/// Detect whether an error indicates a stale/closed/reset pooled connection
/// that can be safely retried once on a fresh H2 connection (case-insensitive).
pub(crate) fn is_stale_conn_error(e: &NetError) -> bool {
    let msg = e.to_string().to_ascii_lowercase();
    msg.contains("not a result of an error") // h2 GOAWAY / NO_ERROR
        || msg.contains("connection reset")
        || msg.contains("unexpected eof")
        || msg.contains("unexpected end of file")
        || msg.contains("goaway")
        || msg.contains("connection error")
        || msg.contains("send_request")
        || msg.contains("broken pipe")
        || msg.contains("connection closed")
        || msg.contains("resetstream")
        || msg.contains("stream was reset")
        || msg.contains("http/2 not ready")
}

/// Execute an HTTP/2 request with generation-guarded eviction on every failure
/// and a single retry when `attempt == 0` hits a stale connection error.
///
/// Returns:
/// - `Ok(Some(res))`: H2 request succeeded.
/// - `Ok(None)`: caller should fall back to HTTP/1.1 (either `get_sender`
///   failed, e.g. HTTP/1.1-only host, or `fallback_on_send_err == true`).
/// - `Err(e)`: terminal H2 send error (after evicting the failed generation).
pub(crate) async fn execute_h2_with_retry<
    T,
    Res,
    GetSender,
    GetFut,
    SendOp,
    SendFut,
    EvictFn,
    EvictFut,
>(
    host: &str,
    uri: &str,
    fallback_on_send_err: bool,
    mut get_sender: GetSender,
    mut send_op: SendOp,
    mut evict_gen: EvictFn,
) -> Result<Option<Res>, NetError>
where
    GetSender: FnMut() -> GetFut,
    GetFut: Future<Output = Result<(T, u64), NetError>>,
    SendOp: FnMut(T) -> SendFut,
    SendFut: Future<Output = Result<Res, NetError>>,
    EvictFn: FnMut(u64) -> EvictFut,
    EvictFut: Future<Output = bool>,
{
    for attempt in 0..2 {
        let (sender, conn_gen) = match get_sender().await {
            Ok(pair) => pair,
            Err(e) => {
                tracing::debug!(host = %host, error = %e, "[net] H2 connection failed");
                return Ok(None);
            }
        };
        match send_op(sender).await {
            Ok(res) => return Ok(Some(res)),
            Err(e) => {
                // Always evict the failed connection generation (both attempt 0
                // and attempt 1, stale or non-stale) so dead senders never
                // linger in the pool poisoning subsequent requests.
                let _ = evict_gen(conn_gen).await;
                if attempt == 0 && is_stale_conn_error(&e) {
                    continue;
                }
                if fallback_on_send_err {
                    tracing::debug!(uri = %uri, error = %e, "[net] H2 POST failed");
                    return Ok(None);
                }
                return Err(e);
            }
        }
    }
    Ok(None)
}

/// Convenience wrapper binding `evict_gen` to [`ConnectionPool::evict_if_generation`].
pub(crate) async fn send_h2_with_pool_retry<T, Res, GetSender, GetFut, SendOp, SendFut>(
    pool: &ConnectionPool,
    host: &str,
    port: u16,
    uri: &str,
    fallback_on_send_err: bool,
    get_sender: GetSender,
    send_op: SendOp,
) -> Result<Option<Res>, NetError>
where
    GetSender: FnMut() -> GetFut,
    GetFut: Future<Output = Result<(T, u64), NetError>>,
    SendOp: FnMut(T) -> SendFut,
    SendFut: Future<Output = Result<Res, NetError>>,
{
    execute_h2_with_retry(
        host,
        uri,
        fallback_on_send_err,
        get_sender,
        send_op,
        |conn_gen| pool.evict_if_generation(host, port, conn_gen),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::{execute_h2_with_retry, is_stale_conn_error};
    use crate::net::error::NetError;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn stale_conn_error_matches_reset_eof_goaway_case_insensitively() {
        for sample in [
            "HTTP/2 response error: Connection Reset by Peer",
            "body read error: unexpected EOF",
            "HTTP/2 response error: unexpected end of file",
            "HTTP/2 not ready: GOAWAY received",
            "HTTP/2 response error: connection error detected",
            "failed to send request: send_request error",
            "HTTP/2 response error: broken pipe",
            "HTTP/2 response error: connection closed",
            "HTTP/2 response error: ResetStream(CANCEL)",
            "HTTP/2 response error: stream was reset",
            "HTTP/2 not ready: channel closed",
            "HTTP/2 response error: not a result of an error",
        ] {
            let err = NetError::Http(sample.to_string());
            assert!(
                is_stale_conn_error(&err),
                "expected stale match for: {sample}"
            );
        }

        for non_stale in [
            "failed to build request: invalid header name",
            "status 400 bad request",
            "DNS lookup failed",
        ] {
            let err = NetError::Http(non_stale.to_string());
            assert!(
                !is_stale_conn_error(&err),
                "expected non-stale for: {non_stale}"
            );
        }
    }

    #[tokio::test]
    async fn retries_once_on_connection_reset_and_evicts_failed_generation() {
        let send_calls = Arc::new(AtomicUsize::new(0));
        let evicted = Arc::new(Mutex::new(Vec::<u64>::new()));
        let next_gen = Arc::new(AtomicUsize::new(1));

        let res = execute_h2_with_retry(
            "api.x.com",
            "https://api.x.com/graphql",
            false,
            || {
                let g = next_gen.fetch_add(1, Ordering::SeqCst) as u64;
                async move { Ok((format!("sender-{g}"), g)) }
            },
            |_sender| {
                let n = send_calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n == 0 {
                        Err(NetError::Http(
                            "HTTP/2 response error: Connection reset by peer".into(),
                        ))
                    } else {
                        Ok("ok-on-retry")
                    }
                }
            },
            |g| {
                let evicted = Arc::clone(&evicted);
                async move {
                    evicted.lock().unwrap().push(g);
                    true
                }
            },
        )
        .await
        .expect("retry should succeed");

        assert_eq!(res, Some("ok-on-retry"));
        assert_eq!(send_calls.load(Ordering::SeqCst), 2);
        assert_eq!(*evicted.lock().unwrap(), vec![1]);
    }

    #[tokio::test]
    async fn attempt_1_failure_still_evicts_dead_generation() {
        let evicted = Arc::new(Mutex::new(Vec::<u64>::new()));
        let next_gen = Arc::new(AtomicUsize::new(10));

        let err = execute_h2_with_retry(
            "api.x.com",
            "https://api.x.com/post",
            false,
            || {
                let g = next_gen.fetch_add(1, Ordering::SeqCst) as u64;
                async move { Ok((g, g)) }
            },
            |_sender| async move {
                Err::<(), NetError>(NetError::Http("HTTP/2 response error: broken pipe".into()))
            },
            |g| {
                let evicted = Arc::clone(&evicted);
                async move {
                    evicted.lock().unwrap().push(g);
                    true
                }
            },
        )
        .await
        .expect_err("second attempt failure must return error");

        assert!(err.to_string().contains("broken pipe"));
        assert_eq!(
            *evicted.lock().unwrap(),
            vec![10, 11],
            "both attempt 0 and attempt 1 failed generations must be evicted"
        );
    }

    #[tokio::test]
    async fn non_stale_post_error_evicts_and_breaks_without_double_post() {
        let send_calls = Arc::new(AtomicUsize::new(0));
        let evicted = Arc::new(Mutex::new(Vec::<u64>::new()));

        let res = execute_h2_with_retry(
            "api.x.com",
            "https://api.x.com/submit",
            true,
            || async { Ok(("sender-1", 42u64)) },
            |_sender| {
                send_calls.fetch_add(1, Ordering::SeqCst);
                async {
                    Err::<&str, NetError>(NetError::Http(
                        "failed to build request: invalid header".into(),
                    ))
                }
            },
            |g| {
                let evicted = Arc::clone(&evicted);
                async move {
                    evicted.lock().unwrap().push(g);
                    true
                }
            },
        )
        .await
        .expect("fallback_on_send_err returns Ok(None) for H1 fallback");

        assert_eq!(res, None);
        assert_eq!(
            send_calls.load(Ordering::SeqCst),
            1,
            "non-stale POST error must NOT double-POST on attempt 1"
        );
        assert_eq!(*evicted.lock().unwrap(), vec![42]);
    }
}
