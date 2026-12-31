//! Native V8 `evaluate_json`, batch structured `extract`, and all 19
//! `locator_*` / `handle_*` methods on [`TabHandle`], keeping `tab_handle.rs`
//! strictly below 800 lines.

use std::time::Duration;

use tokio::sync::oneshot;

use crate::host::HostError;
use crate::host::manager::tab_handle::{TabCmd, TabHandle};
use crate::host::manager::tab_worker_locator::TabLocatorCmd;
use crate::page_extract::{ExtractResult, ExtractSpec};
use crate::page_frames::FrameTarget;
use crate::page_interact::{
    ClickResult, HoverResult, PressResult, SelectOptionResult, TypeResult, WaitForResult,
};
use crate::page_locator::{
    BoundingBox, ElementHandle, ElementInfo, LocatorClickOptions, LocatorHoverOptions,
    LocatorPressOptions, LocatorQuery, LocatorSelectOptions, LocatorTypeOptions,
    LocatorWaitOptions, ScrollIntoViewResult,
};

impl TabHandle {
    async fn send_locator<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<Result<T, HostError>>) -> TabLocatorCmd,
    ) -> Result<T, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Locator(build(reply)))
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Evaluate JS on this tab's live page and serialize the result natively in
    /// V8 C++ (`v8::json::stringify`).
    pub async fn evaluate_json(&self, js: &str) -> Result<serde_json::Value, HostError> {
        self.evaluate_json_with_options(js, false, None).await
    }

    /// Evaluate JS on this tab's live page with optional Promise awaiting and
    /// timeout, serializing the result natively in V8 C++ (`v8::json::stringify`).
    pub async fn evaluate_json_with_options(
        &self,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<serde_json::Value, HostError> {
        if timeout == Some(Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "evaluate timeout must be greater than zero".into(),
            ));
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::EvaluateJson {
                frame: None,
                js: js.to_string(),
                await_promise,
                timeout,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Evaluate JS inside a targeted iframe on this tab, serializing the result
    /// natively in V8 C++ (`v8::json::stringify`).
    pub async fn evaluate_json_in_frame(
        &self,
        target: FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<serde_json::Value, HostError> {
        if timeout == Some(Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "evaluate timeout must be greater than zero".into(),
            ));
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::EvaluateJson {
                frame: Some(target),
                js: js.to_string(),
                await_promise,
                timeout,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Execute a native, zero-eval batch structured DOM extraction on this tab.
    pub async fn extract(&self, spec: ExtractSpec) -> Result<ExtractResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Extract { spec, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Count elements matching `query` on this tab.
    pub async fn locator_count(&self, query: LocatorQuery) -> Result<usize, HostError> {
        self.send_locator(|reply| TabLocatorCmd::Count { query, reply })
            .await
    }

    /// Inspect full DOM, CSSOM, form-control, and layout metadata for `query`.
    pub async fn locator_inspect(&self, query: LocatorQuery) -> Result<ElementInfo, HostError> {
        self.send_locator(|reply| TabLocatorCmd::Inspect { query, reply })
            .await
    }

    /// Read clean visible text of the element matching `query`.
    pub async fn locator_text(&self, query: LocatorQuery) -> Result<String, HostError> {
        self.send_locator(|reply| TabLocatorCmd::Text { query, reply })
            .await
    }

    /// Read HTML attribute `name` on the element matching `query`.
    pub async fn locator_get_attribute(
        &self,
        query: LocatorQuery,
        name: &str,
    ) -> Result<Option<String>, HostError> {
        self.send_locator(|reply| TabLocatorCmd::GetAttribute {
            query,
            name: name.to_string(),
            reply,
        })
        .await
    }

    /// Read the viewport-space bounding box of the element matching `query`.
    pub async fn locator_bounding_box(
        &self,
        query: LocatorQuery,
    ) -> Result<Option<BoundingBox>, HostError> {
        self.send_locator(|reply| TabLocatorCmd::BoundingBox { query, reply })
            .await
    }

    /// Return whether the element matching `query` is connected and visible.
    pub async fn locator_is_visible(&self, query: LocatorQuery) -> Result<bool, HostError> {
        self.send_locator(|reply| TabLocatorCmd::IsVisible { query, reply })
            .await
    }

    /// Scroll the element matching `query` into the viewport if off-screen.
    pub async fn locator_scroll_into_view(
        &self,
        query: LocatorQuery,
    ) -> Result<ScrollIntoViewResult, HostError> {
        self.send_locator(|reply| TabLocatorCmd::ScrollIntoView { query, reply })
            .await
    }

    /// Click the element matching `query` via the native Σ-Λ driver.
    pub async fn locator_click(
        &self,
        query: LocatorQuery,
        opts: LocatorClickOptions,
    ) -> Result<ClickResult, HostError> {
        self.send_locator(|reply| TabLocatorCmd::Click { query, opts, reply })
            .await
    }

    /// Hover over the element matching `query` via the native Σ-Λ driver.
    pub async fn locator_hover(
        &self,
        query: LocatorQuery,
        opts: LocatorHoverOptions,
    ) -> Result<HoverResult, HostError> {
        self.send_locator(|reply| TabLocatorCmd::Hover { query, opts, reply })
            .await
    }

    /// Type text into the editable element matching `query`.
    pub async fn locator_type(
        &self,
        query: LocatorQuery,
        opts: LocatorTypeOptions,
    ) -> Result<TypeResult, HostError> {
        self.send_locator(|reply| TabLocatorCmd::Type { query, opts, reply })
            .await
    }

    /// Press a key or shortcut chord targeting the element matching `query`.
    pub async fn locator_press(
        &self,
        query: LocatorQuery,
        opts: LocatorPressOptions,
    ) -> Result<PressResult, HostError> {
        self.send_locator(|reply| TabLocatorCmd::Press { query, opts, reply })
            .await
    }

    /// Select `<option>`(s) inside the `<select>` matching `query`.
    pub async fn locator_select_option(
        &self,
        query: LocatorQuery,
        opts: LocatorSelectOptions,
    ) -> Result<SelectOptionResult, HostError> {
        self.send_locator(|reply| TabLocatorCmd::SelectOption { query, opts, reply })
            .await
    }

    /// Wait until `query` reaches `opts.state`.
    pub async fn locator_wait_for(
        &self,
        query: LocatorQuery,
        opts: LocatorWaitOptions,
    ) -> Result<WaitForResult, HostError> {
        self.send_locator(|reply| TabLocatorCmd::WaitFor { query, opts, reply })
            .await
    }

    /// Resolve `query` to a short-lived ABA-proof [`ElementHandle`].
    pub async fn locator_resolve_handle(
        &self,
        query: LocatorQuery,
    ) -> Result<ElementHandle, HostError> {
        self.send_locator(|reply| TabLocatorCmd::ResolveHandle { query, reply })
            .await
    }

    /// Return whether `handle` still satisfies all liveness invariants.
    pub async fn handle_is_valid(&self, handle: ElementHandle) -> Result<bool, HostError> {
        self.send_locator(|reply| TabLocatorCmd::HandleIsValid { handle, reply })
            .await
    }

    /// Inspect full metadata of a live [`ElementHandle`].
    pub async fn handle_inspect(&self, handle: ElementHandle) -> Result<ElementInfo, HostError> {
        self.send_locator(|reply| TabLocatorCmd::HandleInspect { handle, reply })
            .await
    }

    /// Scroll a live [`ElementHandle`] into the viewport if off-screen.
    pub async fn handle_scroll_into_view(
        &self,
        handle: ElementHandle,
    ) -> Result<ScrollIntoViewResult, HostError> {
        self.send_locator(|reply| TabLocatorCmd::HandleScrollIntoView { handle, reply })
            .await
    }

    /// Click a validated live [`ElementHandle`] via the native Σ-Λ driver.
    pub async fn handle_click(
        &self,
        handle: ElementHandle,
        opts: LocatorClickOptions,
    ) -> Result<ClickResult, HostError> {
        self.send_locator(|reply| TabLocatorCmd::HandleClick {
            handle,
            opts,
            reply,
        })
        .await
    }

    /// Hover over a validated live [`ElementHandle`] via the native Σ-Λ driver.
    pub async fn handle_hover(
        &self,
        handle: ElementHandle,
        opts: LocatorHoverOptions,
    ) -> Result<HoverResult, HostError> {
        self.send_locator(|reply| TabLocatorCmd::HandleHover {
            handle,
            opts,
            reply,
        })
        .await
    }
}
