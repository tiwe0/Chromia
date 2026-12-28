//! Integration tests for Wave 4 native V8 WHATWG Readable Streams & Queuing
//! Strategies:
//! `ByteLengthQueuingStrategy`, `CountQueuingStrategy`, `ReadableStream`,
//! `ReadableStreamDefaultReader`, `ReadableStreamBYOBReader`,
//! `ReadableStreamDefaultController`, `ReadableByteStreamController`, and
//! `ReadableStreamBYOBRequest`.

mod compose_realm_gc_tests;
mod default_and_byob_tests;
mod descriptors_and_queuing;

use browser_oxide::stealth::presets;
use browser_oxide::Page;
use serde_json::Value;
use std::time::Duration;

pub(crate) async fn page_with_html(html: &str) -> Page {
    Page::from_html_with_url(
        html,
        "https://readable-w4.example/test",
        Some(presets::chrome_160_macos()),
    )
    .await
    .expect("create page")
}

pub(crate) async fn eval_async_json(page: &mut Page, body: &str) -> Value {
    let script = format!(
        r#"(() => {{
            globalThis.__rsRes = null;
            globalThis.__rsErr = null;
            (async () => {{
                try {{
                    const out = await (async () => {{ {body} }})();
                    globalThis.__rsRes = JSON.stringify(out);
                }} catch (e) {{
                    globalThis.__rsErr = String(e && e.stack ? e.stack : e);
                }}
            }})();
        }})()"#
    );
    page.evaluate(&script).expect("schedule async test");
    for _ in 0..40 {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(15))
            .await;
        let done = page
            .evaluate("globalThis.__rsRes !== null || globalThis.__rsErr !== null")
            .unwrap_or_default();
        if done == "true" {
            break;
        }
    }
    let err = page
        .evaluate("globalThis.__rsErr || ''")
        .unwrap_or_default();
    assert!(err.is_empty(), "async JS test threw: {err}");
    let raw = page
        .evaluate("globalThis.__rsRes || 'null'")
        .expect("read result");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON '{raw}': {e}"))
}
