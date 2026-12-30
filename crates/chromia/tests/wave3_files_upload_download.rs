//! Offline integration tests for Wave III:
//! - Part A: Native `<input type="file">` `FileList` injection (`Page::set_input_files`),
//!   `FileReader`, `file.text()`, `file.arrayBuffer()`, `URL.createObjectURL(file)`,
//!   `FormData` multipart POST verifying exact server-received bytes,
//!   `C:\fakepath\` sanitization, `multiple=false` / `disabled` / wrong-type guards,
//!   file clearing, trusted (`isTrusted === true`) `input`/`change` events, and
//!   local `InputFilePayload::from_path`.
//! - Part B: Download stream capture (`DownloadInterceptor`, `wait_for_download`)
//!   across `<a download>` (`http://`, `blob:` with immediate revoke, `data:`),
//!   navigation `Content-Disposition: attachment; filename*=UTF-8''...`, binary
//!   download MIME (`application/pdf`, `application/vnd.*`), `WaitTimeout`,
//!   FIFO ring eviction (`> 32` entries), and zero-footprint stealth.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use chromia::host::{CreateInstanceRequest, InstanceManager};
use chromia::stealth::presets;
use chromia::{
    CaptureError, DownloadInput, DownloadInterceptor, DownloadQuery, InputFilePayload,
    InteractError, MAX_DOWNLOADS, Page, SetInputFilesOptions, UrlPattern, WaitForDownloadOptions,
};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct RecordedUpload {
    content_type: String,
    body: Vec<u8>,
}

struct FileFixtureServer {
    addr: SocketAddr,
    uploads: Arc<Mutex<Vec<RecordedUpload>>>,
    download_cookies: Arc<Mutex<Vec<String>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for FileFixtureServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn read_http_request(
    stream: &mut tokio::net::TcpStream,
) -> Option<(String, Vec<(String, String)>, Vec<u8>)> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 64 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = head.lines();
    let req_line = lines.next()?.to_string();
    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_length = val.parse::<usize>().unwrap_or(0);
            }
            headers.push((key, val));
        }
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);
    Some((req_line, headers, body))
}

async fn spawn_file_fixture_server() -> FileFixtureServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let uploads: Arc<Mutex<Vec<RecordedUpload>>> = Arc::new(Mutex::new(Vec::new()));
    let download_cookies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let u_clone = Arc::clone(&uploads);
    let c_clone = Arc::clone(&download_cookies);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let uploads = Arc::clone(&u_clone);
            let dl_cookies = Arc::clone(&c_clone);
            tokio::spawn(async move {
                let Some((req_line, headers, body)) = read_http_request(&mut stream).await else {
                    return;
                };
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or("GET");
                let path = parts.next().unwrap_or("/");
                let header_of = |name: &str| -> String {
                    headers
                        .iter()
                        .find(|(k, _)| k == name)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default()
                };

                let (status, extra_headers, resp_body): (&str, Vec<(&str, String)>, Vec<u8>) =
                    match (method, path) {
                        ("GET", "/app") => (
                            "200 OK",
                            vec![
                                ("Content-Type", "text/html; charset=utf-8".into()),
                                ("Set-Cookie", "dl_auth=secret-cookie-123; Path=/; HttpOnly".into()),
                            ],
                            APP_HTML.as_bytes().to_vec(),
                        ),
                        ("POST", "/upload") => {
                            let ct = header_of("content-type");
                            let len = body.len();
                            uploads
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push(RecordedUpload {
                                    content_type: ct,
                                    body,
                                });
                            (
                                "200 OK",
                                vec![("Content-Type", "application/json".into())],
                                format!(r#"{{"received_bytes":{len}}}"#).into_bytes(),
                            )
                        }
                        ("GET", "/files/report.csv") => {
                            dl_cookies
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .push(header_of("cookie"));
                            (
                                "200 OK",
                                vec![("Content-Type", "text/csv; charset=utf-8".into())],
                                b"id,name,score\n1,alpha,99\n2,beta,87\n".to_vec(),
                            )
                        }
                        ("GET", "/files/rfc5987") => (
                            "200 OK",
                            vec![
                                ("Content-Type", "text/plain; charset=utf-8".into()),
                                (
                                    "Content-Disposition",
                                    "attachment; filename=\"fallback.txt\"; filename*=UTF-8''caf%C3%A9%20summary.txt".into(),
                                ),
                            ],
                            b"RFC5987 download payload!".to_vec(),
                        ),
                        ("GET", "/files/doc.pdf") => (
                            "200 OK",
                            vec![("Content-Type", "application/pdf".into())],
                            vec![0x25, 0x50, 0x44, 0x46, 0x2D, 0x31, 0x2E, 0x37, 0x00, 0xFF, 0xFE],
                        ),
                        ("GET", "/files/sheet") => (
                            "200 OK",
                            vec![(
                                "Content-Type",
                                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".into(),
                            )],
                            vec![0x50, 0x4B, 0x03, 0x04, 0xAA, 0xBB],
                        ),
                        ("GET", "/files/delayed.bin") => {
                            tokio::time::sleep(Duration::from_millis(80)).await;
                            (
                                "200 OK",
                                vec![
                                    ("Content-Type", "application/octet-stream".into()),
                                    ("Content-Disposition", "attachment; filename=\"delayed.bin\"".into()),
                                ],
                                vec![0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02],
                            )
                        }
                        _ => (
                            "404 Not Found",
                            vec![("Content-Type", "text/plain".into())],
                            b"not found".to_vec(),
                        ),
                    };

                let mut raw = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp_body.len()
                );
                for (k, v) in extra_headers {
                    raw.push_str(&format!("{k}: {v}\r\n"));
                }
                raw.push_str("\r\n");
                let _ = stream.write_all(raw.as_bytes()).await;
                let _ = stream.write_all(&resp_body).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    FileFixtureServer {
        addr,
        uploads,
        download_cookies,
        handle,
    }
}

const APP_HTML: &str = r##"<!doctype html>
<html>
<head><title>Wave III File Transfer</title></head>
<body>
  <form id="upload-form">
    <input id="single-file" name="single" type="file" />
    <input id="multi-file" name="docs" type="file" multiple />
    <input id="disabled-file" name="dis" type="file" disabled />
    <input id="text-input" name="note" type="text" value="hello-field" />
  </form>
  <div id="not-input">plain div</div>
  <a id="dl-http" href="/files/report.csv" download="custom-report.csv">Download HTTP CSV</a>
  <a id="dl-data" href="data:text/csv;base64,YSxiCjEsMgo=" download="inline-data.csv">Download Data</a>
  <a id="dl-blob" href="#" download="blob-export.bin">Download Blob</a>
  <script>
    window.__events = [];
    for (const id of ['single-file', 'multi-file']) {
      const el = document.getElementById(id);
      el.addEventListener('input', (e) => window.__events.push({ id, type: 'input', trusted: e.isTrusted, count: el.files.length }));
      el.addEventListener('change', (e) => window.__events.push({ id, type: 'change', trusted: e.isTrusted, count: el.files.length }));
    }
    window.__triggerBlobDownload = function(revokeImmediately) {
      const bytes = new Uint8Array([0x01, 0x02, 0x7F, 0x80, 0xFF]);
      const blob = new Blob([bytes], { type: 'application/octet-stream' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = 'generated-blob.bin';
      a.click();
      if (revokeImmediately) URL.revokeObjectURL(url);
      return url;
    };
  </script>
</body>
</html>"##;

#[tokio::test]
async fn wave3_file_upload_native_filelist_filereader_formdata_and_guards() {
    let srv = spawn_file_fixture_server().await;
    let base = format!("http://{}", srv.addr);

    let profile = presets::chrome_160_windows();
    let client = chromia::net::HttpClient::new_isolated(&profile, None).expect("client");
    let mut page = Box::pin(Page::navigate_with_client_state_and_budget(
        &format!("{base}/app"),
        profile,
        client,
        None,
        2,
        Some(Duration::from_secs(10)),
    ))
    .await
    .expect("navigate /app");

    // 1. Single binary + text upload with directory prefix stripped for C:\fakepath\
    let raw_bytes: Vec<u8> = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0xFF];
    let res = page
        .set_input_files(&SetInputFilesOptions::new(
            "#single-file",
            vec![InputFilePayload::from_bytes(
                "/tmp/nested/avatar.png",
                Some("image/png"),
                &raw_bytes,
            )],
        ))
        .await
        .expect("single set_input_files");
    assert_eq!(res.file_count, 1);
    assert_eq!(res.file_names, vec!["avatar.png"]);
    assert_eq!(res.total_bytes, raw_bytes.len());

    // Inspect native FileList, File, C:\fakepath\, trusted events, and JS value guard
    let inspect_json = page
        .evaluate_with_options(
            r#"(async () => {
                const inp = document.getElementById('single-file');
                const files = inp.files;
                const f0 = files[0];
                const ab = await f0.arrayBuffer();
                const abBytes = Array.from(new Uint8Array(ab));
                const frBytes = await new Promise((resolve, reject) => {
                    const fr = new FileReader();
                    fr.onload = () => resolve(Array.from(new Uint8Array(fr.result)));
                    fr.onerror = () => reject(fr.error);
                    fr.readAsArrayBuffer(f0);
                });
                const objUrl = URL.createObjectURL(f0);
                const fetchedBlob = await fetch(objUrl).then(r => r.arrayBuffer());
                URL.revokeObjectURL(objUrl);
                let setNonEmptyErr = null;
                try { inp.value = 'evil.txt'; } catch (e) { setNonEmptyErr = e.name; }
                return JSON.stringify({
                    isFileList: files instanceof FileList,
                    tag: Object.prototype.toString.call(files),
                    len: files.length,
                    itemSame: files.item(0) === f0,
                    itemOob: files.item(1),
                    spreadLen: [...files].length,
                    keys: Object.keys(files),
                    isFile: f0 instanceof File,
                    isBlob: f0 instanceof Blob,
                    name: f0.name,
                    type: f0.type,
                    size: f0.size,
                    value: inp.value,
                    abBytes,
                    frBytes,
                    fetchedBlobBytes: Array.from(new Uint8Array(fetchedBlob)),
                    setNonEmptyErr,
                    events: window.__events,
                });
            })()"#,
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("inspect single file");
    let v: Value = serde_json::from_str(&inspect_json).expect("json");
    assert_eq!(v["isFileList"], true, "{v}");
    assert_eq!(v["tag"], "[object FileList]");
    assert_eq!(v["len"], 1);
    assert_eq!(v["itemSame"], true);
    assert!(v["itemOob"].is_null());
    assert_eq!(v["spreadLen"], 1);
    assert_eq!(v["keys"], serde_json::json!(["0"]));
    assert_eq!(v["isFile"], true);
    assert_eq!(v["isBlob"], true);
    assert_eq!(v["name"], "avatar.png");
    assert_eq!(v["type"], "image/png");
    assert_eq!(v["size"], raw_bytes.len());
    assert_eq!(v["value"], r"C:\fakepath\avatar.png");
    assert_eq!(v["abBytes"], serde_json::json!(raw_bytes));
    assert_eq!(v["frBytes"], serde_json::json!(raw_bytes));
    assert_eq!(v["fetchedBlobBytes"], serde_json::json!(raw_bytes));
    assert_eq!(v["setNonEmptyErr"], "InvalidStateError");
    assert_eq!(
        v["events"],
        serde_json::json!([
            { "id": "single-file", "type": "input", "trusted": true, "count": 1 },
            { "id": "single-file", "type": "change", "trusted": true, "count": 1 },
        ])
    );

    // 2. Multiple upload + FormData(form) POST verifying exact server-received bytes
    let txt_payload = b"alpha,beta\n1,2\n";
    let bin_payload = vec![0x00, 0x01, 0xFE, 0xFF, 0x42];
    let multi_res = page
        .set_input_files(&SetInputFilesOptions::new(
            "#multi-file",
            vec![
                InputFilePayload::from_bytes("dir\\first.csv", Some("text/csv"), txt_payload),
                InputFilePayload::from_bytes(
                    "second.bin",
                    Some("application/octet-stream"),
                    &bin_payload,
                ),
            ],
        ))
        .await
        .expect("multi upload");
    assert_eq!(multi_res.file_count, 2);
    assert_eq!(multi_res.file_names, vec!["first.csv", "second.bin"]);

    let upload_resp = page
        .evaluate_with_options(
            r#"(async () => {
                const form = document.getElementById('upload-form');
                const fd = new FormData(form);
                const multi = document.getElementById('multi-file');
                const firstText = await multi.files[0].text();
                const resp = await fetch('/upload', { method: 'POST', body: fd });
                return JSON.stringify({
                    status: resp.status,
                    firstText,
                    multiValue: multi.value,
                    docsCount: fd.getAll('docs').length,
                });
            })()"#,
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("formdata upload");
    let uv: Value = serde_json::from_str(&upload_resp).expect("json");
    assert_eq!(uv["status"], 200);
    assert_eq!(uv["firstText"], "alpha,beta\n1,2\n");
    assert_eq!(uv["multiValue"], r"C:\fakepath\first.csv");
    assert_eq!(uv["docsCount"], 2);

    let recorded = srv.uploads.lock().unwrap().clone();
    assert_eq!(recorded.len(), 1);
    assert!(
        recorded[0]
            .content_type
            .starts_with("multipart/form-data; boundary=----WebKitFormBoundary")
    );
    let body = &recorded[0].body;
    assert!(
        body.windows(raw_bytes.len())
            .any(|w| w == raw_bytes.as_slice())
    );
    assert!(body.windows(txt_payload.len()).any(|w| w == txt_payload));
    assert!(
        body.windows(bin_payload.len())
            .any(|w| w == bin_payload.as_slice())
    );
    let body_lossy = String::from_utf8_lossy(body);
    assert!(body_lossy.contains("name=\"single\"; filename=\"avatar.png\""));
    assert!(body_lossy.contains("name=\"docs\"; filename=\"first.csv\""));
    assert!(body_lossy.contains("name=\"docs\"; filename=\"second.bin\""));
    assert!(body_lossy.contains("hello-field"));

    // 3. Guards: multiple=false rejects >1, disabled rejected, text input rejected, div rejected
    let multi_err = page
        .set_input_files(&SetInputFilesOptions::new(
            "#single-file",
            vec![
                InputFilePayload::from_bytes("a.txt", Some("text/plain"), b"a"),
                InputFilePayload::from_bytes("b.txt", Some("text/plain"), b"b"),
            ],
        ))
        .await
        .unwrap_err();
    assert!(matches!(multi_err, InteractError::InvalidOptions(_)));

    let dis_err = page
        .set_input_files(&SetInputFilesOptions::new(
            "#disabled-file",
            vec![InputFilePayload::from_bytes(
                "a.txt",
                Some("text/plain"),
                b"a",
            )],
        ))
        .await
        .unwrap_err();
    assert!(matches!(dis_err, InteractError::InvalidOptions(_)));

    let txt_err = page
        .set_input_files(&SetInputFilesOptions::new(
            "#text-input",
            vec![InputFilePayload::from_bytes(
                "a.txt",
                Some("text/plain"),
                b"a",
            )],
        ))
        .await
        .unwrap_err();
    assert!(matches!(txt_err, InteractError::InvalidOptions(_)));

    let div_err = page
        .set_input_files(&SetInputFilesOptions::new(
            "#not-input",
            vec![InputFilePayload::from_bytes(
                "a.txt",
                Some("text/plain"),
                b"a",
            )],
        ))
        .await
        .unwrap_err();
    assert!(matches!(div_err, InteractError::InvalidOptions(_)));

    // 4. Clear files with empty slice + verify form.reset() clears multi-file FileList
    let cleared = page
        .set_input_files(&SetInputFilesOptions::new("#single-file", vec![]))
        .await
        .expect("clear files");
    assert_eq!(cleared.file_count, 0);
    assert!(cleared.file_names.is_empty());
    assert_eq!(cleared.total_bytes, 0);
    assert_eq!(
        page.evaluate(
            "(() => { const s = document.getElementById('single-file'); const m = document.getElementById('multi-file'); const before = [s.files.length, s.value, m.files.length]; document.getElementById('upload-form').reset(); return JSON.stringify({ before, after: [m.files.length, m.value] }); })()"
        )
        .unwrap(),
        r#"{"before":[0,"",2],"after":[0,""]}"#
    );

    // 5. Local Rust helper `InputFilePayload::from_path`
    let tmp_path = std::env::temp_dir().join(format!(
        "chromia_wave3_from_path_{}.txt",
        std::process::id()
    ));
    std::fs::write(&tmp_path, b"from-local-disk-bytes").expect("write temp");
    let local_payload = InputFilePayload::from_path(&tmp_path).expect("from_path");
    let _ = std::fs::remove_file(&tmp_path);
    let local_res = page
        .set_input_files(&SetInputFilesOptions::new(
            "#single-file",
            vec![local_payload],
        ))
        .await
        .expect("upload from_path");
    assert_eq!(local_res.file_count, 1);
    assert_eq!(local_res.total_bytes, b"from-local-disk-bytes".len());
    assert_eq!(
        page.evaluate_with_options(
            "document.getElementById('single-file').files[0].text()",
            true,
            Duration::from_secs(3),
        )
        .await
        .unwrap(),
        "from-local-disk-bytes"
    );
}

#[tokio::test]
async fn wave3_download_capture_http_blob_data_navigation_wait_fifo_and_stealth() {
    let srv = spawn_file_fixture_server().await;
    let base = format!("http://{}", srv.addr);

    let manager = InstanceManager::new(2);
    let info = manager
        .create_instance(CreateInstanceRequest {
            instance_id: Some("wave3-dl".into()),
            profile: Some(presets::chrome_160_windows()),
            ..Default::default()
        })
        .await
        .expect("create instance");
    let inst = manager.get_instance(&info.instance_id).await.unwrap();
    inst.navigate(&format!("{base}/app"), 2)
        .await
        .expect("navigate /app");

    // 1. Clicking `<a href="/files/report.csv" download="custom-report.csv">`
    //    uses shared HttpClient + HttpOnly CookieJar without navigating away!
    let click_res = inst
        .click(chromia::ClickOptions {
            selector: "#dl-http".into(),
            humanize: false,
            ..chromia::ClickOptions::new("#dl-http")
        })
        .await
        .expect("click http download");
    assert!(
        !click_res.navigated,
        "clicking <a download> must not navigate"
    );

    let dls = inst.get_downloads(&DownloadQuery::default()).unwrap();
    assert_eq!(dls.len(), 1);
    assert_eq!(dls[0].tab_id, "tab-1");
    assert_eq!(dls[0].suggested_filename, "custom-report.csv");
    assert_eq!(dls[0].status, 200);
    assert_eq!(dls[0].body, b"id,name,score\n1,alpha,99\n2,beta,87\n");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&dls[0].body_base64)
            .unwrap(),
        dls[0].body
    );
    let seen_cookies = srv.download_cookies.lock().unwrap().clone();
    assert!(
        seen_cookies
            .iter()
            .any(|c| c.contains("dl_auth=secret-cookie-123")),
        "HTTP <a download> must carry HttpOnly session cookies: {seen_cookies:?}"
    );

    // 2. Clicking `<a href="data:..." download="inline-data.csv">`
    inst.click(chromia::ClickOptions {
        selector: "#dl-data".into(),
        humanize: false,
        ..chromia::ClickOptions::new("#dl-data")
    })
    .await
    .expect("click data download");
    let data_dls = inst
        .get_downloads(&DownloadQuery {
            since_seq: Some(dls[0].seq),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(data_dls.len(), 1);
    assert_eq!(data_dls[0].suggested_filename, "inline-data.csv");
    assert_eq!(data_dls[0].content_type.as_deref(), Some("text/csv"));
    assert_eq!(data_dls[0].body, b"a,b\n1,2\n");

    // 3. Programmatic detached `<a href="blob:..." download>` with immediate revokeObjectURL
    inst.evaluate("window.__triggerBlobDownload(true)")
        .await
        .expect("trigger blob download");
    let blob_dls = inst
        .get_downloads(&DownloadQuery {
            since_seq: Some(data_dls[0].seq),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(blob_dls.len(), 1);
    assert_eq!(blob_dls[0].suggested_filename, "generated-blob.bin");
    assert_eq!(blob_dls[0].body, vec![0x01, 0x02, 0x7F, 0x80, 0xFF]);

    // 4. Navigation to Content-Disposition: attachment; filename*=UTF-8''...
    let prev_seq = blob_dls[0].seq;
    inst.navigate(&format!("{base}/files/rfc5987"), 1)
        .await
        .expect("navigate rfc5987");
    let rfc_dls = inst
        .get_downloads(&DownloadQuery {
            since_seq: Some(prev_seq),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rfc_dls.len(), 1);
    assert_eq!(rfc_dls[0].suggested_filename, "café summary.txt");
    assert_eq!(rfc_dls[0].body, b"RFC5987 download payload!");

    // 5. Navigation to binary download MIME (`application/pdf` & `application/vnd.*`)
    let prev_seq = rfc_dls[0].seq;
    inst.navigate(&format!("{base}/files/doc.pdf"), 1)
        .await
        .expect("navigate pdf");
    inst.navigate(&format!("{base}/files/sheet"), 1)
        .await
        .expect("navigate vnd");
    let bin_dls = inst
        .get_downloads(&DownloadQuery {
            since_seq: Some(prev_seq),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(bin_dls.len(), 2);
    assert_eq!(bin_dls[0].suggested_filename, "doc.pdf");
    assert_eq!(
        bin_dls[0].body,
        vec![
            0x25, 0x50, 0x44, 0x46, 0x2D, 0x31, 0x2E, 0x37, 0x00, 0xFF, 0xFE
        ]
    );
    assert_eq!(bin_dls[1].suggested_filename, "sheet");
    assert_eq!(bin_dls[1].body, vec![0x50, 0x4B, 0x03, 0x04, 0xAA, 0xBB]);

    // 6. Concurrent `wait_for_download` + `WaitTimeout`
    let after_seq = bin_dls[1].seq;
    let inst_wait = Arc::clone(&inst);
    let wait_task = tokio::spawn(async move {
        inst_wait
            .wait_for_download(WaitForDownloadOptions {
                since_seq: Some(after_seq),
                filename_pattern: Some(UrlPattern::Glob("*.bin".into())),
                timeout_ms: Some(5_000),
                ..Default::default()
            })
            .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    inst.navigate(&format!("{base}/files/delayed.bin"), 1)
        .await
        .expect("navigate delayed.bin");
    let waited = wait_task.await.unwrap().expect("wait_for_download ok");
    assert_eq!(waited.suggested_filename, "delayed.bin");
    assert_eq!(waited.body, vec![0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02]);

    let timeout_err = inst
        .wait_for_download(WaitForDownloadOptions {
            since_seq: Some(waited.seq),
            timeout_ms: Some(50),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(matches!(
        timeout_err,
        chromia::host::HostError::WaitTimeout(_)
    ));

    // 7. Zero-footprint stealth check after uploads & downloads
    inst.navigate(&format!("{base}/app"), 2)
        .await
        .expect("re-navigate /app");
    inst.set_input_files(SetInputFilesOptions::new(
        "#single-file",
        vec![InputFilePayload::from_bytes(
            "stealth.txt",
            Some("text/plain"),
            b"ok",
        )],
    ))
    .await
    .expect("upload for stealth");
    inst.evaluate("window.__triggerBlobDownload(true)")
        .await
        .expect("blob dl for stealth");

    let stealth_json = inst
        .evaluate(
            r#"(() => {
                const keys = Reflect.ownKeys(window);
                const leakedStr = keys
                    .filter((k) => typeof k === 'string')
                    .filter((k) => k.startsWith('__bo_') || k.startsWith('__chromia') || k.startsWith('_chromia') || k === 'Deno');
                const leakedSym = keys
                    .filter((k) => typeof k === 'symbol')
                    .map((s) => Symbol.keyFor(s) || String(s))
                    .filter((d) => d.includes('chromia') || d.includes('__bo_'));
                const filesDesc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'files');
                const filesGetStr = filesDesc && filesDesc.get ? Function.prototype.toString.call(filesDesc.get) : '';
                const flCtorStr = Function.prototype.toString.call(window.FileList);
                return JSON.stringify({
                    leakedStr,
                    leakedSym,
                    filesGetNative: filesGetStr.includes('[native code]'),
                    fileListNative: flCtorStr.includes('[native code]'),
                });
            })()"#,
        )
        .await
        .expect("stealth eval");
    let sv: Value = serde_json::from_str(&stealth_json).expect("stealth json");
    assert_eq!(sv["leakedStr"], serde_json::json!([]), "{sv}");
    assert_eq!(sv["leakedSym"], serde_json::json!([]), "{sv}");
    assert_eq!(sv["filesGetNative"], true, "{sv}");
    assert_eq!(sv["fileListNative"], true, "{sv}");

    // 8. Clear downloads & verify standalone DownloadInterceptor FIFO eviction
    assert!(inst.clear_downloads() > 0);
    assert!(
        inst.get_downloads(&DownloadQuery::default())
            .unwrap()
            .is_empty()
    );

    let ring = DownloadInterceptor::new();
    for i in 0..(MAX_DOWNLOADS + 10) {
        ring.record(DownloadInput {
            tab_id: "tab-1",
            url: &format!("https://fifo.test/{i}.bin"),
            suggested_filename: Some(&format!("{i}.bin")),
            content_disposition: None,
            content_type: Some("application/octet-stream"),
            status: 200,
            body: &[i as u8; 8],
        });
    }
    let kept = ring.query(&DownloadQuery::default()).unwrap();
    assert_eq!(kept.len(), MAX_DOWNLOADS);
    assert_eq!(kept[0].seq, 11);
    assert_eq!(kept.last().unwrap().seq, (MAX_DOWNLOADS + 10) as u64);

    let err = ring
        .wait_for_download(&WaitForDownloadOptions {
            since_seq: Some(kept.last().unwrap().seq),
            timeout_ms: Some(30),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(matches!(err, CaptureError::WaitTimeout(_)));

    manager
        .destroy_instance(&info.instance_id, false)
        .await
        .unwrap();
}
