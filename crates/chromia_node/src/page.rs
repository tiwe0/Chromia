//! N-API `NativePage` snapshot handle bound to a specific
//! `(BrowserSession, tab_id)`.
//!
//! Static properties (`url`, `title`, `html`, `text`, `verdict`, `isChallenge`,
//! `tabId`) remain readable even after `browser.close()`, while live async
//! methods route directly to this page's `tab_id`.

use std::sync::Arc;

use chromia::host::PageSnapshot;
use napi::Result;
use napi_derive::napi;
use serde_json::Value;

use crate::convert::{
    ClickOpts, EvaluateOptions, HoverOpts, PressOpts, ScrollOpts, SelectOptionOpts,
    SetInputFilesOpts, TypeOpts, WaitForOpts,
};
use crate::files::exec_tab_set_input_files;
use crate::frame::{NativeFrame, exec_list_frames, parse_frame_target};
use crate::runtime::{
    BrowserSession, exec_tab_click, exec_tab_content, exec_tab_evaluate, exec_tab_hover,
    exec_tab_press, exec_tab_query_html, exec_tab_query_text, exec_tab_scroll,
    exec_tab_select_option, exec_tab_type, exec_tab_wait_for,
};

/// A rendered page snapshot bound to the tab that produced it.
#[napi]
pub struct NativePage {
    pub(crate) session: Arc<BrowserSession>,
    pub(crate) tab_id: String,
    pub(crate) snap: PageSnapshot,
}

#[napi]
impl NativePage {
    /// Final URL of the rendered page.
    #[napi(getter)]
    pub fn url(&self) -> String {
        self.snap.url.clone()
    }

    /// Document `<title>` of the rendered page.
    #[napi(getter)]
    pub fn title(&self) -> String {
        self.snap.title.clone()
    }

    /// Serialized HTML snapshot at navigation completion.
    #[napi(getter)]
    pub fn html(&self) -> String {
        self.snap.html.clone()
    }

    /// Extracted visible text content at navigation completion.
    #[napi(getter)]
    pub fn text(&self) -> String {
        self.snap.text.clone()
    }

    /// Honest outcome tag (`pass`, `thin-shell`, `render-incomplete`,
    /// `edge-block`, `sensor-fail`, `challenge-incomplete`).
    #[napi(getter)]
    pub fn verdict(&self) -> String {
        self.snap.verdict.clone()
    }

    /// Whether `verdict` indicates a served anti-bot challenge.
    #[napi(getter)]
    pub fn is_challenge(&self) -> bool {
        self.snap.is_challenge
    }

    /// Identifier of the browser tab that rendered this page.
    #[napi(getter)]
    pub fn tab_id(&self) -> String {
        self.tab_id.clone()
    }

    /// Return the live serialized HTML content of this page's tab.
    #[napi]
    pub async fn content(&self) -> Result<String> {
        exec_tab_content(Arc::clone(&self.session), self.tab_id.clone()).await
    }

    /// Evaluate JavaScript in this page's tab.
    #[napi]
    pub async fn evaluate(&self, js: String, options: Option<EvaluateOptions>) -> Result<String> {
        exec_tab_evaluate(Arc::clone(&self.session), self.tab_id.clone(), js, options).await
    }

    /// Return `document.querySelector(selector)?.textContent` in this page's tab.
    #[napi]
    pub async fn query_text(&self, selector: String) -> Result<Option<String>> {
        exec_tab_query_text(Arc::clone(&self.session), self.tab_id.clone(), selector).await
    }

    /// Return `document.querySelector(selector)?.outerHTML` in this page's tab.
    #[napi]
    pub async fn query_html(&self, selector: String) -> Result<Option<String>> {
        exec_tab_query_html(Arc::clone(&self.session), self.tab_id.clone(), selector).await
    }

    /// Click an element matching `selector` using the native Rust Σ-Λ humanize engine.
    #[napi]
    pub async fn click(&self, selector: String, options: Option<ClickOpts>) -> Result<Value> {
        exec_tab_click(
            Arc::clone(&self.session),
            self.tab_id.clone(),
            selector,
            options,
        )
        .await
    }

    /// Type text into an element matching `selector` using Σ-Λ keystroke timings.
    #[napi]
    pub async fn type_text(
        &self,
        selector: String,
        text: String,
        options: Option<TypeOpts>,
    ) -> Result<Value> {
        exec_tab_type(
            Arc::clone(&self.session),
            self.tab_id.clone(),
            selector,
            text,
            options,
        )
        .await
    }

    /// Scroll the window or a target element in this page's tab.
    #[napi]
    pub async fn scroll(&self, options: Option<ScrollOpts>) -> Result<Value> {
        exec_tab_scroll(Arc::clone(&self.session), self.tab_id.clone(), options).await
    }

    /// Wait for a selector, JS predicate, and/or network idle window in this page's tab.
    #[napi]
    pub async fn wait_for(&self, options: Option<WaitForOpts>) -> Result<Value> {
        exec_tab_wait_for(Arc::clone(&self.session), self.tab_id.clone(), options).await
    }

    /// Hover an element matching `selector` in this page's tab.
    #[napi]
    pub async fn hover(&self, selector: String, options: Option<HoverOpts>) -> Result<Value> {
        exec_tab_hover(
            Arc::clone(&self.session),
            self.tab_id.clone(),
            selector,
            options,
        )
        .await
    }

    /// Dispatch a trusted keyboard key or shortcut chord in this page's tab.
    #[napi]
    pub async fn press(&self, key: String, options: Option<PressOpts>) -> Result<Value> {
        exec_tab_press(Arc::clone(&self.session), self.tab_id.clone(), key, options).await
    }

    /// Select one or more enabled `<option>` elements inside a `<select>` in this page's tab.
    #[napi]
    pub async fn select_option(
        &self,
        selector: String,
        options: SelectOptionOpts,
    ) -> Result<Value> {
        exec_tab_select_option(
            Arc::clone(&self.session),
            self.tab_id.clone(),
            selector,
            options,
        )
        .await
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` matching `selector` in this page's tab.
    #[napi]
    pub async fn set_input_files(
        &self,
        selector: String,
        files: Value,
        options: Option<SetInputFilesOpts>,
    ) -> Result<Value> {
        exec_tab_set_input_files(
            Arc::clone(&self.session),
            self.tab_id.clone(),
            selector,
            files,
            options,
        )
        .await
    }

    /// Enumerate all active same-origin, nested, `srcdoc`, and cross-origin
    /// `<iframe>` elements in this page's tab.
    #[napi]
    pub async fn frames(&self) -> Result<Value> {
        exec_list_frames(Arc::clone(&self.session), Some(self.tab_id.clone())).await
    }

    /// Construct a `NativeFrame` locator targeting a specific `<iframe>` in this page's tab.
    #[napi]
    pub fn frame(&self, target: Value) -> Result<NativeFrame> {
        self.session.ensure_open()?;
        let parsed = parse_frame_target(target)?;
        Ok(NativeFrame {
            session: Arc::clone(&self.session),
            tab_id: Some(self.tab_id.clone()),
            target: parsed,
        })
    }
}
