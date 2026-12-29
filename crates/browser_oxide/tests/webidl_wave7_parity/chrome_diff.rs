//! Local Chrome 148 differential parity test for Wave 7 (all 97 global
//! Graphics & Media interfaces + `[NoInterfaceObject]` `FontFaceSet` + 2
//! legacy aliases + 5 WebGPU namespaces across Secure Window, DedicatedWorker,
//! and Insecure `data:`).

use base64::Engine as _;
use browser_oxide::net::HttpClient;
use browser_oxide::stealth::presets::chrome_160_windows;
use browser_oxide::{Page, SpaWaitOptions};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

fn spawn_fixture_server(routes: &[(&str, &str, &str)]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fixture server");
    let addr = listener.local_addr().expect("local addr");
    let map: Vec<(String, String, String)> = routes
        .iter()
        .map(|(p, ct, b)| ((*p).to_string(), (*ct).to_string(), (*b).to_string()))
        .collect();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let map = map.clone();
            std::thread::spawn(move || {
                let mut s = stream;
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, ct, body) = map
                    .iter()
                    .find(|(p, _, _)| p == path)
                    .map(|(_, ct, b)| ("200 OK", ct.as_str(), b.as_str()))
                    .unwrap_or(("404 Not Found", "text/plain", "not found"));
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            });
        }
    });
    format!("http://{addr}")
}

async fn dump_chrome_dom(
    chrome: &str,
    url: &str,
    tag: &str,
    virtual_time_budget_ms: Option<u32>,
) -> String {
    let profile_dir = std::env::temp_dir().join(format!("bo_w7_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile_dir);
    let _ = std::fs::create_dir_all(&profile_dir);
    let user_data_arg = format!("--user-data-dir={}", profile_dir.display());
    let mut args = vec![
        "--headless=new".to_string(),
        "--no-sandbox".to_string(),
        "--disable-gpu".to_string(),
        "--disable-dev-shm-usage".to_string(),
        "--no-proxy-server".to_string(),
        "--mute-audio".to_string(),
        "--no-first-run".to_string(),
        "--disable-extensions".to_string(),
        "--disable-background-networking".to_string(),
        "--disable-default-apps".to_string(),
        user_data_arg,
    ];
    if let Some(ms) = virtual_time_budget_ms {
        args.push(format!("--virtual-time-budget={ms}"));
    }
    args.push("--dump-dom".to_string());
    args.push(url.to_string());
    let out = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(chrome)
            .kill_on_drop(true)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("DBUS_SYSTEM_BUS_ADDRESS")
            .args(&args)
            .output(),
    )
    .await;
    let _ = std::fs::remove_dir_all(&profile_dir);
    let out = out
        .unwrap_or_else(|_| panic!("local google-chrome ({tag}) timed out"))
        .expect("spawn local google-chrome");
    assert!(
        out.status.success(),
        "google-chrome exited non-zero: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn extract_parity_json(dom: &str, tag: &str) -> Value {
    let marker = r#"<pre id="parity" data-ready="1">"#;
    let start = dom.find(marker).unwrap_or_else(|| {
        panic!(
            "Chrome DOM ({tag}) missing ready #parity marker; len={}, head={:?}",
            dom.len(),
            &dom[..dom.len().min(300)]
        )
    }) + marker.len();
    let end = dom[start..]
        .find("</pre>")
        .expect("Chrome DOM missing </pre>")
        + start;
    let raw = dom[start..end]
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("parse Chrome JSON ({e}): {raw}"))
}

const WAVE7_SECURE_PARITY_HTML: &str = r#"<!doctype html><html><head><title>Wave7 Parity</title></head><body>
<pre id="parity"></pre>
<script>
(async () => {
    const allIfaces = [
        'CanvasRenderingContext2D', 'CanvasGradient', 'CanvasPattern', 'TextMetrics', 'ImageData',
        'OffscreenCanvas', 'OffscreenCanvasRenderingContext2D', 'ImageBitmapRenderingContext',
        'WebGLObject', 'WebGLRenderingContext', 'WebGL2RenderingContext',
        'WebGLActiveInfo', 'WebGLShaderPrecisionFormat', 'WebGLUniformLocation', 'WebGLContextEvent',
        'WebGLBuffer', 'WebGLFramebuffer', 'WebGLProgram', 'WebGLQuery', 'WebGLRenderbuffer',
        'WebGLSampler', 'WebGLShader', 'WebGLSync', 'WebGLTexture',
        'WebGLTransformFeedback', 'WebGLVertexArrayObject',
        'FontFace', 'FontFaceSet', 'FontFaceSetLoadEvent',
        'MediaSource', 'MediaSourceHandle', 'SourceBuffer', 'SourceBufferList', 'MediaCapabilities',
        'MediaStream', 'MediaStreamTrack', 'MediaStreamEvent', 'MediaRecorder', 'BlobEvent',
        'MediaSession', 'MediaMetadata', 'MediaDevices', 'MediaDeviceInfo', 'InputDeviceInfo',
        'TimeRanges', 'MediaError',
        'RTCDataChannel', 'RTCPeerConnection', 'RTCSessionDescription', 'RTCIceCandidate',
        'RTCPeerConnectionIceEvent', 'RTCDataChannelEvent', 'RTCTrackEvent',
        'RTCRtpSender', 'RTCRtpReceiver', 'RTCRtpTransceiver', 'RTCStatsReport',
        'RTCError', 'RTCErrorEvent', 'RTCSctpTransport', 'RTCDtlsTransport',
        'RTCIceTransport', 'RTCCertificate',
        'GPU', 'GPUAdapter', 'GPUAdapterInfo', 'GPUDevice', 'GPUQueue',
        'GPUSupportedLimits', 'GPUSupportedFeatures', 'WGSLLanguageFeatures',
        'GPUCanvasContext', 'GPUDeviceLostInfo', 'GPUError',
        'GPUValidationError', 'GPUOutOfMemoryError', 'GPUInternalError',
        'GPUUncapturedErrorEvent', 'GPUPipelineError',
        'GPUCompilationInfo', 'GPUCompilationMessage',
        'GPUBuffer', 'GPUTexture', 'GPUTextureView', 'GPUSampler',
        'GPUBindGroupLayout', 'GPUPipelineLayout', 'GPUBindGroup',
        'GPUShaderModule', 'GPUComputePipeline', 'GPURenderPipeline',
        'GPUCommandBuffer', 'GPUCommandEncoder', 'GPURenderPassEncoder',
        'GPUComputePassEncoder', 'GPURenderBundle', 'GPURenderBundleEncoder',
        'GPUQuerySet',
    ];
    const namespaces = ['GPUBufferUsage', 'GPUMapMode', 'GPUTextureUsage', 'GPUShaderStage', 'GPUColorWrite'];
    const inspectIfaces = (scopeObj) => {
        const out = {};
        for (const n of allIfaces) {
            const C = scopeObj[n];
            if (typeof C !== 'function') { out[n] = null; continue; }
            const p = C.prototype;
            const gDesc = Object.getOwnPropertyDescriptor(scopeObj, n);
            const pp = p ? Object.getPrototypeOf(p) : null;
            const parentTag = pp === Object.prototype ? 'Object' : (pp && pp[Symbol.toStringTag]) || null;
            let ctorKind = 'ok';
            try { new C(); } catch (e) { ctorKind = e.name; }
            out[n] = {
                len: C.length,
                globalDesc: gDesc ? [gDesc.writable, gDesc.enumerable, gDesc.configurable] : null,
                tag: p ? p[Symbol.toStringTag] : null,
                parentTag,
                ctorKind,
            };
        }
        return out;
    };
    const inspectNamespaces = (scopeObj) => {
        const out = {};
        for (const ns of namespaces) {
            const o = scopeObj[ns];
            if (!o || typeof o !== 'object') { out[ns] = null; continue; }
            const props = {};
            for (const k of Object.getOwnPropertyNames(o)) {
                props[k] = o[k];
            }
            out[ns] = { tag: o[Symbol.toStringTag], props };
        }
        return out;
    };
    const workerSrc = `
        const allIfaces = ${JSON.stringify(allIfaces)};
        const namespaces = ${JSON.stringify(namespaces)};
        const ifaces = {};
        for (const n of allIfaces) {
            const C = self[n];
            if (typeof C !== 'function') { ifaces[n] = null; continue; }
            const p = C.prototype;
            const pp = p ? Object.getPrototypeOf(p) : null;
            ifaces[n] = {
                len: C.length,
                tag: p ? p[Symbol.toStringTag] : null,
                parentTag: pp === Object.prototype ? 'Object' : (pp && pp[Symbol.toStringTag]) || null,
            };
        }
        const ns = {};
        for (const k of namespaces) {
            const o = self[k];
            ns[k] = o ? o[Symbol.toStringTag] : null;
        }
        postMessage(JSON.stringify({
            ifaces,
            ns,
            fontsTag: self.fonts ? self.fonts[Symbol.toStringTag] : null,
            navGpuTag: navigator.gpu ? navigator.gpu[Symbol.toStringTag] : null,
        }));
    `;
    const workerUrl = URL.createObjectURL(new Blob([workerSrc], { type: 'text/javascript' }));
    const workerReport = await new Promise((resolve) => {
        const w = new Worker(workerUrl);
        w.onmessage = (e) => { w.terminate(); URL.revokeObjectURL(workerUrl); resolve(JSON.parse(e.data)); };
        w.onerror = (e) => resolve({ err: String(e && e.message || e) });
    });

    const el = document.getElementById('parity');
    el.textContent = JSON.stringify({
        windowIfaces: inspectIfaces(globalThis),
        windowNamespaces: inspectNamespaces(globalThis),
        windowAliases: {
            webkitMediaStream: globalThis.webkitMediaStream === globalThis.MediaStream,
            webkitRTCPeerConnection: globalThis.webkitRTCPeerConnection === globalThis.RTCPeerConnection,
        },
        docFontsTag: document.fonts ? document.fonts[Symbol.toStringTag] : null,
        navGpuTag: navigator.gpu ? navigator.gpu[Symbol.toStringTag] : null,
        worker: workerReport,
    });
    el.setAttribute('data-ready', '1');
})();
</script></body></html>"#;

const WAVE7_INSECURE_HTML: &str = r#"<!doctype html><body><pre id="parity"></pre><script>
(() => {
    const keys = [
        'MediaDevices', 'MediaDeviceInfo', 'InputDeviceInfo',
        'GPU', 'GPUAdapter', 'GPUDevice', 'GPUValidationError', 'GPUPipelineError',
        'GPUBufferUsage', 'GPUMapMode', 'GPUTextureUsage', 'GPUShaderStage', 'GPUColorWrite',
    ];
    const present = {};
    for (const k of keys) present[k] = k in globalThis;
    const el = document.getElementById('parity');
    el.textContent = JSON.stringify({
        isSecure: isSecureContext,
        present,
        navGpu: typeof navigator.gpu,
        navMediaDevices: typeof navigator.mediaDevices,
    });
    el.setAttribute('data-ready', '1');
})();
</script></body></html>"#;

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires local /usr/bin/google-chrome binary"]
async fn chrome_wave7_webidl_parity() {
    let chrome = "/usr/bin/google-chrome";
    assert!(
        std::path::Path::new(chrome).exists(),
        "local Chrome not found at {chrome}"
    );
    let base = spawn_fixture_server(&[("/", "text/html; charset=utf-8", WAVE7_SECURE_PARITY_HTML)]);
    let url = format!("{base}/");

    let wait = SpaWaitOptions {
        wait_for_selector: Some("#parity[data-ready='1']".into()),
        ..Default::default()
    };
    let profile = chrome_160_windows();
    let client = HttpClient::new(&profile).expect("build HttpClient");
    let mut page = Box::pin(Page::navigate_with_client_state_budget_and_wait(
        &url,
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(15)),
        Some(&wait),
    ))
    .await
    .expect("navigate Wave 7 parity page");
    let bo_raw = page
        .evaluate("document.getElementById('parity').textContent")
        .expect("read browser_oxide #parity");
    let bo_str: String = serde_json::from_str(&bo_raw).unwrap_or(bo_raw);
    let bo_json: Value = serde_json::from_str(&bo_str).expect("parse browser_oxide JSON");
    drop(page);

    let chrome_dom = dump_chrome_dom(chrome, &url, "secure", Some(5000)).await;
    let chrome_json = extract_parity_json(&chrome_dom, "secure");

    let mut diffs = Vec::new();
    for (name, c_val) in chrome_json["windowIfaces"].as_object().unwrap() {
        let b_val = &bo_json["windowIfaces"][name];
        if b_val != c_val {
            diffs.push(format!("Window.{name}: bo={b_val} vs chrome={c_val}"));
        }
    }
    if bo_json["windowNamespaces"] != chrome_json["windowNamespaces"] {
        diffs.push(format!(
            "Window.namespaces: bo={} vs chrome={}",
            bo_json["windowNamespaces"], chrome_json["windowNamespaces"]
        ));
    }
    if bo_json["windowAliases"] != chrome_json["windowAliases"] {
        diffs.push(format!(
            "Window.aliases: bo={} vs chrome={}",
            bo_json["windowAliases"], chrome_json["windowAliases"]
        ));
    }
    if bo_json["docFontsTag"] != chrome_json["docFontsTag"] {
        diffs.push(format!(
            "Window.docFontsTag: bo={} vs chrome={}",
            bo_json["docFontsTag"], chrome_json["docFontsTag"]
        ));
    }
    if bo_json["navGpuTag"] != chrome_json["navGpuTag"] {
        diffs.push(format!(
            "Window.navGpuTag: bo={} vs chrome={}",
            bo_json["navGpuTag"], chrome_json["navGpuTag"]
        ));
    }
    for (name, c_val) in chrome_json["worker"]["ifaces"].as_object().unwrap() {
        let b_val = &bo_json["worker"]["ifaces"][name];
        if b_val != c_val {
            diffs.push(format!("Worker.{name}: bo={b_val} vs chrome={c_val}"));
        }
    }
    if bo_json["worker"]["ns"] != chrome_json["worker"]["ns"] {
        diffs.push(format!(
            "Worker.ns: bo={} vs chrome={}",
            bo_json["worker"]["ns"], chrome_json["worker"]["ns"]
        ));
    }
    if bo_json["worker"]["fontsTag"] != chrome_json["worker"]["fontsTag"] {
        diffs.push(format!(
            "Worker.fontsTag: bo={} vs chrome={}",
            bo_json["worker"]["fontsTag"], chrome_json["worker"]["fontsTag"]
        ));
    }
    if bo_json["worker"]["navGpuTag"] != chrome_json["worker"]["navGpuTag"] {
        diffs.push(format!(
            "Worker.navGpuTag: bo={} vs chrome={}",
            bo_json["worker"]["navGpuTag"], chrome_json["worker"]["navGpuTag"]
        ));
    }

    let mut insecure_page = Box::pin(Page::with_profile(
        WAVE7_INSECURE_HTML,
        "http://example.com/insecure",
        chrome_160_windows(),
    ))
    .await
    .expect("build insecure page");
    let bo_insec_raw = insecure_page
        .evaluate("document.getElementById('parity').textContent")
        .expect("read insecure #parity");
    let bo_insec_str: String = serde_json::from_str(&bo_insec_raw).unwrap_or(bo_insec_raw);
    let bo_insec: Value = serde_json::from_str(&bo_insec_str).expect("parse insecure JSON");
    drop(insecure_page);

    let data_url = format!(
        "data:text/html;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(WAVE7_INSECURE_HTML.as_bytes())
    );
    let chrome_insec_dom = dump_chrome_dom(chrome, &data_url, "insecure", None).await;
    let chrome_insec = extract_parity_json(&chrome_insec_dom, "insecure");
    if bo_insec != chrome_insec {
        diffs.push(format!("Insecure: bo={bo_insec} vs chrome={chrome_insec}"));
    }

    assert!(
        diffs.is_empty(),
        "Wave 7 Chrome 148 parity diffs ({}):\n{}",
        diffs.len(),
        diffs.join("\n")
    );
}
