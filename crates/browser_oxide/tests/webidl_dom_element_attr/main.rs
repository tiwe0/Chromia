//! Integration tests for Wave 3B native V8 WebIDL DOM interfaces:
//! `Attr`, `NamedNodeMap`, `DOMStringMap`, and `Element`.
//!
//! Submodules:
//! - [`attr_dataset`]: React 19 `removeAttributeNode` empty-string drain,
//!   `[SameObject]` `Attr` / `NamedNodeMap`, live `Attr.value` ↔ `Element`
//!   sync, detached `Attr`, `InUseAttributeError` / `NotFoundError`,
//!   `DOMStringMap` (`dataset`) camelCase ↔ `data-kebab-case`, and direct Rust
//!   `MutationObserver` `"attributes"` records.
//! - [`element`]: Chrome 148 descriptors & prototype placement, brand checks,
//!   `[PutForwards=value]` `classList`, `innerHTML`/`outerHTML`/
//!   `insertAdjacent*`, CSS selectors & queries, `ParentNode`/`ChildNode`/
//!   `NonDocumentTypeChildNode`, Shadow DOM, Taffy layout/scroll/animate, child
//!   realm distinctness, Worker exclusion, and 100-graph cyclic GC reclamation.

mod attr_dataset;
mod element;

use browser_oxide::stealth::presets;
use browser_oxide::Page;
use serde_json::Value;

pub(crate) async fn page_with_html(html: &str) -> Page {
    Page::from_html_with_url(
        html,
        "https://element-attr.example/test",
        Some(presets::chrome_160_macos()),
    )
    .await
    .expect("create page")
}

pub(crate) fn eval_json(page: &mut Page, expr: &str) -> Value {
    let raw = page
        .evaluate(expr)
        .unwrap_or_else(|e| panic!("evaluate failed: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON '{raw}': {e}"))
}
