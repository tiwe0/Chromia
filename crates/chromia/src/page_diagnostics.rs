//! Structured page diagnostics snapshot (`--features debug`).
//!
//! Collects non-destructive developer telemetry from a live [`Page`]:
//! - retained console logs (page-load scripts + `evaluate()` calls, bounded)
//! - JavaScript exceptions & unhandled promise rejections (pure-Rust `OpState` +
//!   `InternalPageState`, zero JS globals!)
//! - `fetch()` / `XMLHttpRequest` log directly from Rust `InternalPageState`
//! - `document.cookie` write trace directly from Rust `InternalPageState`
//! - DOM arena statistics (`element_count`, `script_count`, `iframe_count`,
//!   `html_bytes`, `text_bytes`)
//! - CSSOM / screen viewport metrics
//! - bounded non-zero element layout bounding boxes for wireframe overlays
//!
//! Gated behind `#[cfg(feature = "debug")]` so default production builds incur
//! zero overhead. Never defines any properties on `window`/`globalThis`.

use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::event_loop::BrowserEventLoop;
use crate::js_runtime::state::{ConsoleLevel, DomState, MAX_SCRIPT_ERROR_HISTORY};
use crate::page::Page;
use serde::{Deserialize, Serialize};

/// Hard ceiling on the number of [`LayoutBoxEntry`] items returned by
/// [`Page::diagnostics`] so large DOMs never produce unbounded payloads.
pub const MAX_LAYOUT_BOXES: usize = 500;

/// A single console message captured during page load or `evaluate()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleLogEntry {
    /// Severity level: `"log"`, `"info"`, `"warn"`, `"error"`, or `"debug"`.
    pub level: String,
    /// Raw stringified arguments captured by the console op.
    pub args: Vec<String>,
    /// Joined human-readable message text (`args.join(" ")`).
    pub text: String,
}

/// A single JS `fetch()` or `XMLHttpRequest` entry observed on the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchLogEntry {
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub ok: Option<bool>,
    pub has_body: bool,
    pub duration_ms: Option<f64>,
    pub error: Option<String>,
    /// `"fetch"` or `"xhr"`.
    pub source: Option<String>,
}

/// High-level DOM structure and document size metrics.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomStats {
    pub element_count: usize,
    pub script_count: usize,
    pub iframe_count: usize,
    pub html_bytes: usize,
    pub text_bytes: usize,
}

/// Live browser viewport and screen geometry reported by JS/CSSOM.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ViewportDiagnostics {
    pub inner_width: f64,
    pub inner_height: f64,
    pub client_width: f64,
    pub client_height: f64,
    pub screen_width: u32,
    pub screen_height: u32,
    pub device_pixel_ratio: f64,
}

/// Bounding-box entry for a rendered DOM element (for wireframe overlays).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutBoxEntry {
    pub tag: String,
    pub id: String,
    pub class_name: String,
    pub text_preview: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Complete structured diagnostics snapshot for a live [`Page`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticsSnapshot {
    pub url: String,
    pub title: String,
    pub ready_state: String,
    pub verdict: String,
    pub is_challenge: bool,
    pub console_logs: Vec<ConsoleLogEntry>,
    pub script_errors: Vec<String>,
    pub fetch_log: Vec<FetchLogEntry>,
    pub cookie_writes: Vec<String>,
    pub dom_stats: DomStats,
    pub viewport: ViewportDiagnostics,
    pub layout_boxes: Vec<LayoutBoxEntry>,
}

/// Deserialization envelope returned by the anonymous viewport/layout IIFE.
#[derive(Debug, Default, Deserialize)]
struct JsViewportLayoutPayload {
    #[serde(default)]
    viewport: ViewportDiagnostics,
    #[serde(default)]
    layout_boxes: Vec<LayoutBoxEntry>,
}

/// Record a Rust-caught top-level `<script>` execution error into `DomState`'s
/// bounded debug error history so synchronous throws surface in
/// [`Page::diagnostics`] even when V8 does not dispatch `window.onerror`.
pub(crate) fn record_script_error(
    event_loop: &mut BrowserEventLoop,
    script: &str,
    err: &dyn std::fmt::Display,
) {
    let op_state = event_loop.runtime_mut().op_state();
    let mut state = op_state.borrow_mut();
    if let Some(dom_state) = state.try_borrow_mut::<DomState>() {
        dom_state.push_script_error(format!("{script}: {err}"));
    }
}

fn level_as_str(level: ConsoleLevel) -> &'static str {
    match level {
        ConsoleLevel::Log => "log",
        ConsoleLevel::Info => "info",
        ConsoleLevel::Warn => "warn",
        ConsoleLevel::Error => "error",
        ConsoleLevel::Debug => "debug",
    }
}

/// Walk the DOM arena to count total elements, `<script>` tags, and `<iframe>` tags.
fn count_dom_elements(dom: &Dom) -> (usize, usize, usize) {
    let mut elements = 0usize;
    let mut scripts = 0usize;
    let mut iframes = 0usize;
    let mut stack = vec![NodeId::DOCUMENT];
    while let Some(id) = stack.pop() {
        if let Some(node) = dom.get(id) {
            if let NodeData::Element(elem) = &node.data {
                elements += 1;
                if elem.name.local.eq_ignore_ascii_case("script") {
                    scripts += 1;
                } else if elem.name.local.eq_ignore_ascii_case("iframe") {
                    iframes += 1;
                }
            }
            for child in dom.children(id) {
                stack.push(child);
            }
        }
    }
    (elements, scripts, iframes)
}

/// Build the anonymous IIFE that collects live viewport geometry and bounded
/// element layout boxes without touching or defining any non-standard globals.
fn build_collector_script(max_boxes: usize) -> String {
    format!(
        r#"(function(maxBoxes) {{
    const g = globalThis;
    const w = (g.window && g.window !== g) ? g.window : g;
    const d = g.document;
    const de = d && d.documentElement;
    const scr = w.screen || {{}};
    const viewport = {{
        inner_width: Number.isFinite(Number(w.innerWidth)) ? Number(w.innerWidth) : 0,
        inner_height: Number.isFinite(Number(w.innerHeight)) ? Number(w.innerHeight) : 0,
        client_width: (de && Number.isFinite(Number(de.clientWidth))) ? Number(de.clientWidth) : 0,
        client_height: (de && Number.isFinite(Number(de.clientHeight))) ? Number(de.clientHeight) : 0,
        screen_width: (Number.isFinite(Number(scr.width)) && Number(scr.width) > 0) ? Math.round(Number(scr.width)) : 0,
        screen_height: (Number.isFinite(Number(scr.height)) && Number(scr.height) > 0) ? Math.round(Number(scr.height)) : 0,
        device_pixel_ratio: (Number.isFinite(Number(w.devicePixelRatio)) && Number(w.devicePixelRatio) > 0)
            ? Number(w.devicePixelRatio)
            : 1,
    }};

    const layoutBoxes = [];
    const SKIP_TAGS = new Set([
        'HEAD', 'SCRIPT', 'STYLE', 'META', 'LINK', 'TITLE', 'NOSCRIPT', 'TEMPLATE', 'BASE'
    ]);
    if (maxBoxes > 0 && d && typeof d.querySelectorAll === 'function') {{
        const els = d.querySelectorAll('*');
        for (let i = 0; i < els.length && layoutBoxes.length < maxBoxes; i++) {{
            const el = els[i];
            if (!el) continue;
            const rawTag = String(el.tagName || el.nodeName || '').toUpperCase();
            if (!rawTag || SKIP_TAGS.has(rawTag)) continue;
            let rect;
            try {{
                if (typeof el.getBoundingClientRect !== 'function') continue;
                rect = el.getBoundingClientRect();
            }} catch (_) {{
                continue;
            }}
            if (!rect) continue;
            const width = Number(rect.width);
            const height = Number(rect.height);
            const x = Number(rect.x !== undefined ? rect.x : rect.left);
            const y = Number(rect.y !== undefined ? rect.y : rect.top);
            if (!Number.isFinite(width) || !Number.isFinite(height)
                || !Number.isFinite(x) || !Number.isFinite(y)
                || width <= 0 || height <= 0) {{
                continue;
            }}
            let textPreview = '';
            try {{
                const rawText = typeof el.textContent === 'string' ? el.textContent : '';
                textPreview = rawText.replace(/\s+/g, ' ').trim().slice(0, 80);
            }} catch (_) {{}}
            layoutBoxes.push({{
                tag: rawTag.toLowerCase(),
                id: String(el.id || '').slice(0, 80),
                class_name: String(typeof el.className === 'string' ? el.className : '').slice(0, 120),
                text_preview: textPreview,
                x,
                y,
                width,
                height,
            }});
        }}
    }}

    return JSON.stringify({{
        viewport,
        layout_boxes: layoutBoxes,
    }});
}})({max_boxes});"#
    )
}

impl Page {
    /// Capture a structured, non-destructive diagnostics snapshot of this live
    /// page (console logs, JS errors, fetch/XHR requests, cookie writes, DOM
    /// stats, viewport metrics, and bounded layout boxes).
    ///
    /// Available only when built with `--features debug`. Reads telemetry
    /// purely from Rust `OpState` / `InternalPageState` and never defines any
    /// non-standard properties on `window` or `globalThis`.
    pub fn diagnostics(&mut self, max_layout_boxes: usize) -> DiagnosticsSnapshot {
        let cap = max_layout_boxes.min(MAX_LAYOUT_BOXES);

        // Snapshot DOM stats + retained console & Rust-captured script errors.
        let (console_logs, rust_errors, element_count, script_count, iframe_count) = {
            let op_state = self.event_loop.runtime_mut().op_state();
            let mut state = op_state.borrow_mut();
            let dom_state = state.borrow_mut::<DomState>();
            let raw_console = dom_state.snapshot_console_history();
            let console_logs: Vec<ConsoleLogEntry> = raw_console
                .into_iter()
                .map(|m| {
                    let text = m.args.join(" ");
                    ConsoleLogEntry {
                        level: level_as_str(m.level).to_string(),
                        args: m.args,
                        text,
                    }
                })
                .collect();
            let rust_errors = dom_state.snapshot_script_errors();
            let (elements, scripts, iframes) = count_dom_elements(&dom_state.dom);
            (console_logs, rust_errors, elements, scripts, iframes)
        };

        // Snapshot pure-Rust internal telemetry (readyState, script errors,
        // fetch/XHR log, cookie writes) without touching JS globals.
        let rt = self.event_loop.runtime_mut();
        let ready_state = {
            let rs = rt.document_ready_state();
            if rs.is_empty() {
                "loading".to_string()
            } else {
                rs
            }
        };
        let internal_errors = rt.script_errors_snapshot();
        let cookie_writes: Vec<String> = rt
            .cookie_writes_snapshot()
            .into_iter()
            .rev()
            .take(100)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|c| c.value)
            .collect();
        let fetch_log: Vec<FetchLogEntry> = rt
            .fetch_log_snapshot()
            .into_iter()
            .rev()
            .take(500)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|e| FetchLogEntry {
                method: e.method,
                url: e.url,
                status: e.status,
                ok: e.ok,
                has_body: e.has_body,
                duration_ms: e.duration_ms,
                error: e.error,
                source: Some(e.source),
            })
            .collect();

        let title = self.title();
        let html = self.content();
        let text = self.text_content();
        let verdict_enum = crate::classify::engine_classify(&html).verdict;

        // Collect viewport & layout boxes via a side-effect-free anonymous IIFE.
        let collector_js = build_collector_script(cap);
        let js_payload: JsViewportLayoutPayload = self
            .event_loop
            .execute_script(&collector_js)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();

        // Merge Rust-captured top-level script errors with runtime listener/CSP
        // errors, preserving order and capping total count.
        let mut script_errors = Vec::with_capacity(
            (rust_errors.len() + internal_errors.len()).min(MAX_SCRIPT_ERROR_HISTORY),
        );
        for err in rust_errors.into_iter().chain(internal_errors) {
            if !script_errors.contains(&err) {
                script_errors.push(err);
            }
        }
        if script_errors.len() > MAX_SCRIPT_ERROR_HISTORY {
            let drain_count = script_errors.len() - MAX_SCRIPT_ERROR_HISTORY;
            script_errors.drain(..drain_count);
        }

        DiagnosticsSnapshot {
            url: self.url.clone(),
            title,
            ready_state,
            verdict: verdict_enum.as_str().to_string(),
            is_challenge: verdict_enum.is_challenge(),
            console_logs,
            script_errors,
            fetch_log,
            cookie_writes,
            dom_stats: DomStats {
                element_count,
                script_count,
                iframe_count,
                html_bytes: html.len(),
                text_bytes: text.len(),
            },
            viewport: js_payload.viewport,
            layout_boxes: js_payload.layout_boxes,
        }
    }
}
