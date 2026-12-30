//! N-API `NativeTab` handle for multi-tab control inside a `NativeBrowser`.

use std::sync::Arc;

use napi::Result;
use napi_derive::napi;
use serde_json::Value;

use crate::convert::{
    ClickOpts, EvaluateOptions, HoverOpts, NavigateOptions, PressOpts, ScrollOpts,
    SelectOptionOpts, SetInputFilesOpts, TypeOpts, WaitForOpts, to_json_value,
};
use crate::errors::host_err_to_napi;
use crate::files::exec_tab_set_input_files;
use crate::frame::{NativeFrame, exec_list_frames, parse_frame_target};
use crate::page::NativePage;
use crate::runtime::{
    BrowserSession, exec_tab_click, exec_tab_content, exec_tab_evaluate, exec_tab_hover,
    exec_tab_navigate, exec_tab_press, exec_tab_query_html, exec_tab_query_text, exec_tab_scroll,
    exec_tab_select_option, exec_tab_type, exec_tab_wait_for,
};

/// Handle to a single browser tab sharing cookies, storage, and subresource
/// cache with sibling tabs inside the same browser instance.
#[napi]
pub struct NativeTab {
    pub(crate) session: Arc<BrowserSession>,
    pub(crate) tab_id: String,
}

#[napi]
impl NativeTab {
    /// Stable tab identifier (e.g. `"tab-1"`).
    #[napi(getter)]
    pub fn tab_id(&self) -> String {
        self.tab_id.clone()
    }

    /// Return current `TabInfo` metadata for this tab.
    #[napi]
    pub fn info(&self) -> Result<Value> {
        self.session.ensure_open()?;
        let info = self
            .session
            .handle
            .tab_info(&self.tab_id)
            .map_err(host_err_to_napi)?;
        to_json_value(&info)
    }

    /// Navigate this tab to `url` and return a `NativePage` snapshot.
    #[napi]
    pub async fn navigate(
        &self,
        url: String,
        options: Option<NavigateOptions>,
    ) -> Result<NativePage> {
        let snap =
            exec_tab_navigate(Arc::clone(&self.session), self.tab_id.clone(), url, options).await?;
        Ok(NativePage {
            session: Arc::clone(&self.session),
            tab_id: self.tab_id.clone(),
            snap,
        })
    }

    /// Alias of [`Self::navigate`].
    #[napi]
    pub async fn goto(&self, url: String, options: Option<NavigateOptions>) -> Result<NativePage> {
        self.navigate(url, options).await
    }

    /// Capture a fresh `NativePage` snapshot of this tab's currently loaded DOM.
    #[napi]
    pub async fn snapshot(&self) -> Result<NativePage> {
        self.session.ensure_open()?;
        let snap = self
            .session
            .handle
            .tab_snapshot(&self.tab_id)
            .await
            .map_err(host_err_to_napi)?;
        Ok(NativePage {
            session: Arc::clone(&self.session),
            tab_id: self.tab_id.clone(),
            snap,
        })
    }

    /// Return the live serialized HTML content of this tab.
    #[napi]
    pub async fn content(&self) -> Result<String> {
        exec_tab_content(Arc::clone(&self.session), self.tab_id.clone()).await
    }

    /// Evaluate JavaScript in this tab.
    #[napi]
    pub async fn evaluate(&self, js: String, options: Option<EvaluateOptions>) -> Result<String> {
        exec_tab_evaluate(Arc::clone(&self.session), self.tab_id.clone(), js, options).await
    }

    /// Return `document.querySelector(selector)?.textContent` in this tab.
    #[napi]
    pub async fn query_text(&self, selector: String) -> Result<Option<String>> {
        exec_tab_query_text(Arc::clone(&self.session), self.tab_id.clone(), selector).await
    }

    /// Return `document.querySelector(selector)?.outerHTML` in this tab.
    #[napi]
    pub async fn query_html(&self, selector: String) -> Result<Option<String>> {
        exec_tab_query_html(Arc::clone(&self.session), self.tab_id.clone(), selector).await
    }

    /// Click an element matching `selector` in this tab.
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

    /// Type text into an element matching `selector` in this tab.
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

    /// Scroll the window or a target element in this tab.
    #[napi]
    pub async fn scroll(&self, options: Option<ScrollOpts>) -> Result<Value> {
        exec_tab_scroll(Arc::clone(&self.session), self.tab_id.clone(), options).await
    }

    /// Wait for a selector, JS predicate, and/or network idle window in this tab.
    #[napi]
    pub async fn wait_for(&self, options: Option<WaitForOpts>) -> Result<Value> {
        exec_tab_wait_for(Arc::clone(&self.session), self.tab_id.clone(), options).await
    }

    /// Hover an element matching `selector` in this tab.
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

    /// Dispatch a trusted keyboard key or shortcut chord in this tab.
    #[napi]
    pub async fn press(&self, key: String, options: Option<PressOpts>) -> Result<Value> {
        exec_tab_press(Arc::clone(&self.session), self.tab_id.clone(), key, options).await
    }

    /// Select one or more enabled `<option>` elements inside a `<select>` in this tab.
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
    /// `<input type="file">` matching `selector` in this tab.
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
    /// `<iframe>` elements in this tab.
    #[napi]
    pub async fn frames(&self) -> Result<Value> {
        exec_list_frames(Arc::clone(&self.session), Some(self.tab_id.clone())).await
    }

    /// Construct a `NativeFrame` locator targeting a specific `<iframe>` in this tab.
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

    /// Make this tab the active tab of its parent browser instance.
    #[napi]
    pub fn activate(&self) -> Result<Value> {
        self.session.ensure_open()?;
        let info = self
            .session
            .handle
            .activate_tab(&self.tab_id)
            .map_err(host_err_to_napi)?;
        to_json_value(&info)
    }

    /// Close this tab and join its dedicated V8 worker thread.
    #[napi]
    pub async fn close(&self) -> Result<()> {
        self.session.ensure_open()?;
        self.session
            .handle
            .close_tab(&self.tab_id)
            .await
            .map_err(host_err_to_napi)
    }
}
