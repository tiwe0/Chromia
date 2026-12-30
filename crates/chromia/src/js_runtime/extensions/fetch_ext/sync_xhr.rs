//! Synchronous XMLHttpRequest op (`op_net_xhr_sync`), split out of
//! `fetch_ext` to keep each submodule compact and focused.

use super::tab_id_from_op_state;
use crate::net::intercept_hooks::{self, HookMeta};
use crate::net::{PolicyDecision, ResourceType};
use deno_core::{OpState, op2};

/// Synchronous XHR op: makes a network request (GET or POST) synchronously,
/// returning a JSON string `{status, headers, body, url}`.
///
/// Used by the XHR polyfill so that synchronous challenge POSTs
/// complete even when V8 is busy with a proof-of-work computation
/// loop that starves the async event loop. Cookies set by the response are
/// written back to the shared FETCH_CLIENT cookie jar.
///
/// Body is marker-prefixed: "s:<utf8>" or "b:<base64>". Empty string = no body.
#[op2]
#[string]
pub fn op_net_xhr_sync(
    state: &mut OpState,
    #[string] url: String,
    #[string] method: String,
    #[string] headers_json: String,
    #[string] body: String,
    #[string] origin: String,
) -> String {
    let tab_id = tab_id_from_op_state(state);
    // Parse extra headers provided by JS (stripping internal pseudo-headers).
    let extra_headers: Vec<(String, String)> =
        serde_json::from_str::<Vec<(String, String)>>(&headers_json)
            .unwrap_or_default()
            .into_iter()
            .filter(|(k, _)| {
                !k.eq_ignore_ascii_case("x-chromia-request-type")
                    && !k.eq_ignore_ascii_case("x-chromia-origin")
            })
            .collect();

    // Decode the body.
    let body_bytes: Vec<u8> = if let Some(rest) = body.strip_prefix("b:") {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(rest.as_bytes())
            .unwrap_or_default()
    } else if let Some(rest) = body.strip_prefix("s:") {
        rest.as_bytes().to_vec()
    } else if body.is_empty() {
        Vec::new()
    } else {
        body.as_bytes().to_vec()
    };

    // Resolve relative/empty URLs against the document origin. Some
    // challenge scripts issue sync POSTs to a relative path (and to ''
    // = the document URL); if such a url reaches here unresolved (the JS-side
    // XHR open() / fetch resolution can be skipped for empty strings), the
    // network layer's Url::parse rejects it ("relative URL without a base")
    // and the POST silently fails. Resolve here as a robust,
    // path-independent fallback so every such POST lands.
    let url = if url::Url::parse(&url).is_ok() {
        url
    } else if let Ok(base) = url::Url::parse(&origin) {
        base.join(&url).map(|u| u.to_string()).unwrap_or(url)
    } else {
        url
    };

    let _active_fetch_guard = super::track_active_resource();
    let url_clone = url.clone();
    let method_upper = method.to_uppercase();
    let origin_str = if origin.is_empty() {
        None
    } else {
        Some(origin)
    };

    // Clone the thread-local client BEFORE spawning a new thread — TLS is
    // per-thread, so the spawned thread sees an empty slot. We pass the
    // main client in by ownership and share its state into a fresh client
    // owned by the spawned runtime.
    let main_client = super::fetch_client();
    if let Some(main) = main_client.as_ref() {
        match intercept_hooks::check_policy(main, &method_upper, &url, ResourceType::Xhr) {
            PolicyDecision::Block => {
                return serde_json::json!({
                    "status": 0, "url": url, "headers": [], "body": "", "error": "blocked by network policy"
                })
                .to_string();
            }
            PolicyDecision::Mock(payload) => {
                let mock_resp = intercept_hooks::response_from_mock(&url, payload);
                let body_opt = (!body_bytes.is_empty()).then_some(body_bytes.as_slice());
                intercept_hooks::record_mock_capture(
                    main,
                    tab_id.as_deref(),
                    &method_upper,
                    &url,
                    Some(&extra_headers),
                    body_opt,
                    &mock_resp,
                );
                let headers_arr: Vec<[String; 2]> = mock_resp
                    .headers
                    .iter()
                    .map(|(k, v)| [k.clone(), v.clone()])
                    .collect();
                return serde_json::json!({
                    "status": mock_resp.status,
                    "url": mock_resp.url,
                    "headers": headers_arr,
                    "body": mock_resp.text(),
                })
                .to_string();
            }
            PolicyDecision::Allow => {}
        }
    }

    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(rt) => rt,
            Err(_) => return "{}".to_string(),
        };
        rt.block_on(async move {
            // Fresh client for sync execution (avoids H2 deadlock on FETCH_CLIENT).
            // Shares cookies/caches AND preserves proxy + isolation settings.
            let client = match main_client.as_ref() {
                Some(main) => match main.clone_with_fresh_pool() {
                    Ok(c) => c,
                    Err(e) => {
                        return serde_json::json!({
                            "status": 0, "url": url_clone, "headers": [], "body": "", "error": e.to_string()
                        })
                        .to_string();
                    }
                },
                None => {
                    let p = crate::stealth::presets::chrome_160_ru();
                    match crate::net::HttpClient::new(&p) {
                        Ok(c) => c,
                        Err(e) => {
                            return serde_json::json!({
                                "status": 0, "url": url_clone, "headers": [], "body": "", "error": e.to_string()
                            })
                            .to_string();
                        }
                    }
                }
            };

            let timed = tokio::time::timeout(std::time::Duration::from_secs(15), async {
                let body_opt = if matches!(method_upper.as_str(), "GET" | "HEAD") {
                    None
                } else {
                    Some(body_bytes.as_slice())
                };
                client
                    .send_fetch_with_meta(
                        &method_upper,
                        &url_clone,
                        body_opt,
                        &extra_headers,
                        origin_str.as_deref(),
                        HookMeta {
                            resource_type: Some(ResourceType::Xhr),
                            tab_id: tab_id.as_deref(),
                            skip_policy: true,
                            skip_capture: false,
                            skip_download_capture: true,
                        },
                    )
                    .await
            })
            .await;

            match timed {
                Ok(Ok(resp)) => {
                    // Write response cookies back to the main client (whose
                    // jar is shared with the cookies-Arc above, so the write
                    // is observable from the V8 thread).
                    if let Some(main) = main_client.as_ref()
                        && let Ok(parsed) = url::Url::parse(&url_clone) {
                            for ck in &resp.set_cookies {
                                main.set_cookie_str(&parsed, ck).await;
                            }
                        }
                    let status = resp.status;
                    let resp_url = resp.url.clone();
                    let body_text = resp.text();
                    // Serialize headers as [[k,v],...] for JS.
                    let headers_arr: Vec<[String; 2]> =
                        resp.headers.into_iter().map(|(k, v)| [k, v]).collect();
                    serde_json::json!({
                        "status": status,
                        "url": resp_url,
                        "headers": headers_arr,
                        "body": body_text,
                    })
                    .to_string()
                }
                Ok(Err(e)) => {
                    tracing::debug!(url = %url_clone, error = %e, "[op_net_xhr_sync] error");
                    serde_json::json!({"status": 0, "url": url_clone, "headers": [], "body": "", "error": e.to_string()}).to_string()
                }
                Err(_) => {
                    tracing::debug!(url = %url_clone, "[op_net_xhr_sync] timeout");
                    serde_json::json!({"status": 0, "url": url_clone, "headers": [], "body": "", "error": "timeout"}).to_string()
                }
            }
        })
    })
    .join()
    .unwrap_or_else(|_| "{}".to_string())
}
