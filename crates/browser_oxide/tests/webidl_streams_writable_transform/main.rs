//! Integration tests for Wave 4 native V8 WHATWG Streams & Compression Streams:
//! `WritableStream`, `WritableStreamDefaultWriter`,
//! `WritableStreamDefaultController`, `TransformStream`,
//! `TransformStreamDefaultController`, `CompressionStream`, and
//! `DecompressionStream`.

mod transform_compression_tests;
mod writable_tests;

use browser_oxide::stealth::presets;
use browser_oxide::Page;
use serde_json::Value;
use std::time::Duration;

pub(crate) async fn page_with_html(html: &str) -> Page {
    Page::from_html_with_url(
        html,
        "https://streams-w4.example/test",
        Some(presets::chrome_160_macos()),
    )
    .await
    .expect("create page")
}

pub(crate) async fn eval_async_json(page: &mut Page, body: &str) -> Value {
    let script = format!(
        r#"(() => {{
            globalThis.__w4Res = null;
            globalThis.__w4Err = null;
            (async () => {{
                try {{
                    const out = await (async () => {{ {body} }})();
                    globalThis.__w4Res = JSON.stringify(out);
                }} catch (e) {{
                    globalThis.__w4Err = String(e && e.stack ? e.stack : e);
                }}
            }})();
        }})()"#
    );
    page.evaluate_async(&script, Duration::from_secs(5))
        .await
        .expect("run async test");
    let err = page
        .evaluate("globalThis.__w4Err || ''")
        .unwrap_or_default();
    assert!(err.is_empty(), "async JS test threw: {err}");
    let raw = page
        .evaluate("globalThis.__w4Res || 'null'")
        .expect("read result");
    assert_ne!(raw, "null", "async JS test did not settle");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON '{raw}': {e}"))
}
