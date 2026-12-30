//! End-to-end tests for Wave III file upload (`set_input_files`) and download
//! stream capture (`downloads`, `wait_for_download`) across REST, WebSocket
//! (`/ws` and `/ws/instances/{id}`), Bearer authentication, and strict `400`
//! security/validation bounds (rejecting filesystem paths, invalid base64, and
//! oversized payloads).

use crate::fixtures::{TestServer, http_json};
use crate::wave_a_fixture::ws_rpc;
use chromia::host::{InputFilePayload, MAX_UPLOAD_FILE_BYTES, MAX_UPLOAD_FILES};
use http::{Method, StatusCode};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn b64_encode(bytes: &[u8]) -> String {
    InputFilePayload::from_bytes("x", None::<&str>, bytes).content_base64
}

fn b64_decode(s: &str) -> Vec<u8> {
    InputFilePayload {
        name: "x".into(),
        mime_type: None,
        content_base64: s.to_string(),
    }
    .decode_validated()
    .expect("valid base64")
    .bytes
}

async fn spawn_file_transfer_target() -> (
    SocketAddr,
    Arc<Mutex<Vec<Vec<u8>>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind target");
    let addr = listener.local_addr().expect("addr");
    let uploads: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let u_clone = Arc::clone(&uploads);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let uploads = Arc::clone(&u_clone);
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(4096);
                let mut tmp = [0u8; 4096];
                let header_end = loop {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..header_end]);
                let first = head.lines().next().unwrap_or("");
                let mut parts = first.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let content_len = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                let mut body = buf[header_end..].to_vec();
                while body.len() < content_len {
                    let Ok(n) = stream.read(&mut tmp).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&tmp[..n]);
                }
                body.truncate(content_len);

                let (status, extra_hdrs, resp_body): (&str, Vec<(&str, &str)>, Vec<u8>) =
                    match (method, path) {
                        ("GET", "/app") => (
                            "200 OK",
                            vec![("Content-Type", "text/html; charset=utf-8")],
                            br#"<!doctype html><html><head><title>File Transfer E2E</title></head><body>
                              <form id="f">
                                <input id="up" name="attachment" type="file" multiple />
                              </form>
                              <a id="dl-csv" href="/download/report.csv" download="server-report.csv">CSV</a>
                              <a id="dl-data" href="data:text/plain;base64,ZGF0YS1vayE=" download="note.txt">Data</a>
                              <script>
                                window.__blobDl = () => {
                                  const b = new Blob(['blob-e2e-bytes'], { type: 'text/plain' });
                                  const u = URL.createObjectURL(b);
                                  const a = document.createElement('a');
                                  a.href = u; a.download = 'blob-e2e.txt'; a.click();
                                  URL.revokeObjectURL(u);
                                };
                              </script>
                            </body></html>"#
                                .to_vec(),
                        ),
                        ("POST", "/upload") => {
                            let len = body.len();
                            uploads.lock().unwrap().push(body);
                            (
                                "200 OK",
                                vec![("Content-Type", "application/json")],
                                format!(r#"{{"ok":true,"bytes":{len}}}"#).into_bytes(),
                            )
                        }
                        ("GET", "/download/report.csv") => (
                            "200 OK",
                            vec![("Content-Type", "text/csv")],
                            b"col1,col2\n10,20\n".to_vec(),
                        ),
                        ("GET", "/download/attach") => (
                            "200 OK",
                            vec![
                                ("Content-Type", "application/octet-stream"),
                                (
                                    "Content-Disposition",
                                    "attachment; filename*=UTF-8''invoice%2042.pdf",
                                ),
                            ],
                            b"%PDF-1.7-INVOICE-42".to_vec(),
                        ),
                        _ => (
                            "404 Not Found",
                            vec![("Content-Type", "text/plain")],
                            b"not found".to_vec(),
                        ),
                    };

                let mut raw = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp_body.len()
                );
                for (k, v) in extra_hdrs {
                    raw.push_str(&format!("{k}: {v}\r\n"));
                }
                raw.push_str("\r\n");
                let _ = stream.write_all(raw.as_bytes()).await;
                let _ = stream.write_all(&resp_body).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    (addr, uploads, handle)
}

#[tokio::test]
async fn wave3_rest_upload_download_auth_and_security_bounds_e2e() {
    let (target_addr, uploads, target_handle) = spawn_file_transfer_target().await;
    let target_base = format!("http://{target_addr}");
    let token = "wave3-secret-token";
    let mut srv = TestServer::start("wave3_rest", 4, Some(token.into()), vec![]).await;
    let base = srv.base_http();

    // 1. Bearer auth rejects unauthenticated access to all new endpoints
    for (method, path, body) in [
        (
            Method::POST,
            "/api/v1/instances/x/set_input_files",
            Some(json!({ "selector": "#up", "files": [] })),
        ),
        (
            Method::POST,
            "/api/v1/instances/x/tabs/tab-1/set_input_files",
            Some(json!({ "selector": "#up", "files": [] })),
        ),
        (Method::GET, "/api/v1/instances/x/downloads", None),
        (Method::DELETE, "/api/v1/instances/x/downloads", None),
        (
            Method::POST,
            "/api/v1/instances/x/wait_for_download",
            Some(json!({ "timeout_ms": 50 })),
        ),
    ] {
        let (st, _) = http_json(method, &format!("{base}{path}"), None, body).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "expected 401 on {path}");
    }

    // 2. Create instance & navigate
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances"),
        Some(token),
        Some(json!({ "instance_id": "ft-rest", "preset": "chrome_160_windows" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);

    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/ft-rest/navigate"),
        Some(token),
        Some(json!({ "url": format!("{target_base}/app") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 3. Security & validation: filesystem path forbidden, bad base64, oversized, >16 files -> 400
    let (st, err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/ft-rest/set_input_files"),
        Some(token),
        Some(json!({
            "selector": "#up",
            "files": [{ "name": "passwd", "path": "/etc/passwd", "content_base64": "YQ==" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "filesystem_path_forbidden");

    let (st, err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/ft-rest/set_input_files"),
        Some(token),
        Some(json!({
            "selector": "#up",
            "files": [{ "name": "bad.txt", "content_base64": "@@@not-base64@@@" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "invalid_base64");

    let oversized_b64 = "A".repeat((MAX_UPLOAD_FILE_BYTES / 3 + 4) * 4);
    let (st, err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/ft-rest/set_input_files"),
        Some(token),
        Some(json!({
            "selector": "#up",
            "files": [{ "name": "huge.bin", "content_base64": oversized_b64 }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "upload_too_large");

    let too_many: Vec<Value> = (0..=MAX_UPLOAD_FILES)
        .map(|i| json!({ "name": format!("f{i}.txt"), "content_base64": "YQ==" }))
        .collect();
    let (st, err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/ft-rest/set_input_files"),
        Some(token),
        Some(json!({ "selector": "#up", "files": too_many })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "too_many_files");

    // 4. Valid REST upload + FormData POST verification
    let payload_b64 = b64_encode(b"rest-upload-exact-bytes");
    let (st, up_res) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/ft-rest/tabs/tab-1/set_input_files"),
        Some(token),
        Some(json!({
            "selector": "#up",
            "files": [{
                "name": "nested/rest.txt",
                "mime_type": "text/plain",
                "content_base64": payload_b64
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{up_res}");
    assert_eq!(up_res["file_count"], 1);
    assert_eq!(up_res["file_names"], json!(["rest.txt"]));

    let (st, eval) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/ft-rest/evaluate"),
        Some(token),
        Some(json!({
            "script": "fetch('/upload', { method: 'POST', body: new FormData(document.getElementById('f')) }).then(r => r.text())",
            "await_promise": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{eval}");
    let rec = uploads.lock().unwrap().clone();
    assert_eq!(rec.len(), 1);
    assert!(
        String::from_utf8_lossy(&rec[0]).contains("rest-upload-exact-bytes"),
        "server did not receive uploaded bytes"
    );

    // 5. REST downloads capture (<a download> HTTP + data + blob + attachment nav)
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/ft-rest/click"),
        Some(token),
        Some(json!({ "selector": "#dl-csv", "humanize": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/ft-rest/evaluate"),
        Some(token),
        Some(json!({ "script": "window.__blobDl(); 'ok'" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, list) = http_json(
        Method::GET,
        &format!("{base}/api/v1/instances/ft-rest/downloads?filename_glob=*.csv"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(list["total"], 1);
    assert_eq!(
        list["downloads"][0]["suggested_filename"],
        "server-report.csv"
    );
    assert_eq!(
        b64_decode(list["downloads"][0]["body_base64"].as_str().unwrap()),
        b"col1,col2\n10,20\n"
    );

    // 6. Concurrent REST wait_for_download + DELETE /downloads
    let wait_base = base.clone();
    let wait_task = tokio::spawn(async move {
        http_json(
            Method::POST,
            &format!("{wait_base}/api/v1/instances/ft-rest/wait_for_download"),
            Some(token),
            Some(json!({
                "filename_pattern": { "substring": "invoice 42.pdf" },
                "timeout_ms": 5000
            })),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    let (st, _) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/ft-rest/navigate"),
        Some(token),
        Some(json!({ "url": format!("{target_base}/download/attach") })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (wait_st, waited) = wait_task.await.unwrap();
    assert_eq!(wait_st, StatusCode::OK, "{waited}");
    assert_eq!(waited["suggested_filename"], "invoice 42.pdf");
    assert_eq!(
        b64_decode(waited["body_base64"].as_str().unwrap()),
        b"%PDF-1.7-INVOICE-42"
    );

    let (st, cleared) = http_json(
        Method::DELETE,
        &format!("{base}/api/v1/instances/ft-rest/downloads"),
        Some(token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["cleared"], true);
    assert!(cleared["count"].as_u64().unwrap() >= 3);

    let (st, timeout_err) = http_json(
        Method::POST,
        &format!("{base}/api/v1/instances/ft-rest/wait_for_download"),
        Some(token),
        Some(json!({ "timeout_ms": 40 })),
    )
    .await;
    assert_eq!(st, StatusCode::GATEWAY_TIMEOUT, "{timeout_err}");
    assert_eq!(timeout_err["error"]["code"], "wait_timeout");

    srv.stop().await;
    target_handle.abort();
}

#[tokio::test]
async fn wave3_ws_upload_and_download_rpc_e2e() {
    let (target_addr, _uploads, target_handle) = spawn_file_transfer_target().await;
    let target_base = format!("http://{target_addr}");
    let mut srv = TestServer::start("wave3_ws", 4, None, vec![]).await;

    let (mut ws, _) = tokio_tungstenite::connect_async(&format!("{}/ws", srv.base_ws()))
        .await
        .expect("connect /ws");

    let created = ws_rpc(
        &mut ws,
        "1",
        "instance.create",
        json!({ "instance_id": "ft-ws", "preset": "chrome_160_windows" }),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");

    let nav = ws_rpc(
        &mut ws,
        "2",
        "page.navigate",
        json!({ "instance_id": "ft-ws", "url": format!("{target_base}/app") }),
    )
    .await;
    assert_eq!(nav["ok"], true, "{nav}");

    // WS path rejection
    let bad_path = ws_rpc(
        &mut ws,
        "3",
        "page.set_input_files",
        json!({
            "instance_id": "ft-ws",
            "selector": "#up",
            "files": [{ "name": "x", "path": "/etc/hosts", "content_base64": "YQ==" }]
        }),
    )
    .await;
    assert_eq!(bad_path["ok"], false);
    assert_eq!(bad_path["error"]["code"], "filesystem_path_forbidden");

    // Instance-scoped WS `/ws/instances/ft-ws`: tab.set_input_files + downloads.*
    let (mut scoped, _) =
        tokio_tungstenite::connect_async(&format!("{}/ws/instances/ft-ws", srv.base_ws()))
            .await
            .expect("connect scoped ws");

    let up = ws_rpc(
        &mut scoped,
        "4",
        "tab.set_input_files",
        json!({
            "tab_id": "tab-1",
            "selector": "#up",
            "files": [{
                "name": "ws-doc.txt",
                "mime_type": "text/plain",
                "content_base64": b64_encode(b"ws-hello")
            }]
        }),
    )
    .await;
    assert_eq!(up["ok"], true, "{up}");
    assert_eq!(up["result"]["file_names"], json!(["ws-doc.txt"]));

    // Click data download via WS and verify downloads.list + downloads.wait + downloads.clear
    let clicked = ws_rpc(
        &mut scoped,
        "5",
        "page.click",
        json!({ "selector": "#dl-data", "humanize": false }),
    )
    .await;
    assert_eq!(clicked["ok"], true, "{clicked}");

    let listed = ws_rpc(
        &mut scoped,
        "6",
        "downloads.list",
        json!({ "filename_pattern": { "substring": "note.txt" } }),
    )
    .await;
    assert_eq!(listed["ok"], true, "{listed}");
    assert_eq!(listed["result"]["total"], 1);
    assert_eq!(
        b64_decode(
            listed["result"]["downloads"][0]["body_base64"]
                .as_str()
                .unwrap()
        ),
        b"data-ok!"
    );

    let waited = ws_rpc(
        &mut scoped,
        "7",
        "downloads.wait",
        json!({ "filename_pattern": { "glob": "*.txt" }, "timeout_ms": 2000 }),
    )
    .await;
    assert_eq!(waited["ok"], true, "{waited}");
    assert_eq!(waited["result"]["suggested_filename"], "note.txt");

    let cleared = ws_rpc(&mut scoped, "8", "downloads.clear", json!({})).await;
    assert_eq!(cleared["ok"], true, "{cleared}");
    assert_eq!(cleared["result"]["cleared"], true);
    assert_eq!(cleared["result"]["count"], 1);

    srv.stop().await;
    target_handle.abort();
}
