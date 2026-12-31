//! Locator, [`ElementHandle`], structured extraction (`extract`), and
//! frame-targeted `evaluate_json` methods on [`EngineHandle`], keeping
//! `host/mod.rs` strictly below 800 lines.

use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use super::{
    BoundingBox, ClickResult, Cmd, ElementHandle, ElementInfo, EngineHandle, ExtractResult,
    ExtractSpec, FrameTarget, HostError, HoverResult, LocatorClickOptions, LocatorHoverOptions,
    LocatorPressOptions, LocatorQuery, LocatorSelectOptions, LocatorTypeOptions,
    LocatorWaitOptions, PressResult, ScrollIntoViewResult, SelectOptionResult, TypeResult,
    WaitForResult,
};

pub(super) enum EngineLocatorCmd {
    FrameEvaluateJson {
        target: FrameTarget,
        js: String,
        await_promise: bool,
        timeout: Option<Duration>,
        reply: Sender<Result<serde_json::Value, HostError>>,
    },
    Count {
        query: LocatorQuery,
        reply: Sender<Result<usize, HostError>>,
    },
    Inspect {
        query: LocatorQuery,
        reply: Sender<Result<ElementInfo, HostError>>,
    },
    Text {
        query: LocatorQuery,
        reply: Sender<Result<String, HostError>>,
    },
    GetAttribute {
        query: LocatorQuery,
        name: String,
        reply: Sender<Result<Option<String>, HostError>>,
    },
    BoundingBox {
        query: LocatorQuery,
        reply: Sender<Result<Option<BoundingBox>, HostError>>,
    },
    IsVisible {
        query: LocatorQuery,
        reply: Sender<Result<bool, HostError>>,
    },
    ScrollIntoView {
        query: LocatorQuery,
        reply: Sender<Result<ScrollIntoViewResult, HostError>>,
    },
    Click {
        query: LocatorQuery,
        opts: LocatorClickOptions,
        reply: Sender<Result<ClickResult, HostError>>,
    },
    Hover {
        query: LocatorQuery,
        opts: LocatorHoverOptions,
        reply: Sender<Result<HoverResult, HostError>>,
    },
    Type {
        query: LocatorQuery,
        opts: LocatorTypeOptions,
        reply: Sender<Result<TypeResult, HostError>>,
    },
    Press {
        query: LocatorQuery,
        opts: LocatorPressOptions,
        reply: Sender<Result<PressResult, HostError>>,
    },
    SelectOption {
        query: LocatorQuery,
        opts: LocatorSelectOptions,
        reply: Sender<Result<SelectOptionResult, HostError>>,
    },
    WaitFor {
        query: LocatorQuery,
        opts: LocatorWaitOptions,
        reply: Sender<Result<WaitForResult, HostError>>,
    },
    ResolveHandle {
        query: LocatorQuery,
        reply: Sender<Result<ElementHandle, HostError>>,
    },
    HandleIsValid {
        handle: ElementHandle,
        reply: Sender<Result<bool, HostError>>,
    },
    HandleInspect {
        handle: ElementHandle,
        reply: Sender<Result<ElementInfo, HostError>>,
    },
    HandleScrollIntoView {
        handle: ElementHandle,
        reply: Sender<Result<ScrollIntoViewResult, HostError>>,
    },
    HandleClick {
        handle: ElementHandle,
        opts: LocatorClickOptions,
        reply: Sender<Result<ClickResult, HostError>>,
    },
    HandleHover {
        handle: ElementHandle,
        opts: LocatorHoverOptions,
        reply: Sender<Result<HoverResult, HostError>>,
    },
}

impl EngineHandle {
    fn send_locator<T>(
        &self,
        build: impl FnOnce(Sender<Result<T, HostError>>) -> EngineLocatorCmd,
    ) -> Result<T, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::Locator(build(reply)))
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Evaluate JS inside a targeted iframe and serialize the result natively in
    /// V8 C++ (`v8::json::stringify`).
    pub fn evaluate_json_in_frame(
        &self,
        target: FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<serde_json::Value, HostError> {
        if timeout == Some(Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "evaluate timeout must be greater than 0".to_string(),
            ));
        }
        self.send_locator(|reply| EngineLocatorCmd::FrameEvaluateJson {
            target,
            js: js.to_string(),
            await_promise,
            timeout,
            reply,
        })
    }

    /// Execute a native, zero-eval batch structured DOM extraction on the current page.
    pub fn extract(&self, spec: ExtractSpec) -> Result<ExtractResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::Extract { spec, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Count elements matching `query` on the current page.
    pub fn locator_count(&self, query: LocatorQuery) -> Result<usize, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::Count { query, reply })
    }

    /// Inspect full DOM, CSSOM, form-control, and layout metadata for `query`.
    pub fn locator_inspect(&self, query: LocatorQuery) -> Result<ElementInfo, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::Inspect { query, reply })
    }

    /// Read clean visible text of the element matching `query`.
    pub fn locator_text(&self, query: LocatorQuery) -> Result<String, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::Text { query, reply })
    }

    /// Read HTML attribute `name` on the element matching `query`.
    pub fn locator_get_attribute(
        &self,
        query: LocatorQuery,
        name: &str,
    ) -> Result<Option<String>, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::GetAttribute {
            query,
            name: name.to_string(),
            reply,
        })
    }

    /// Read the viewport-space bounding box of the element matching `query`.
    pub fn locator_bounding_box(
        &self,
        query: LocatorQuery,
    ) -> Result<Option<BoundingBox>, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::BoundingBox { query, reply })
    }

    /// Return whether the element matching `query` is connected and visible.
    pub fn locator_is_visible(&self, query: LocatorQuery) -> Result<bool, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::IsVisible { query, reply })
    }

    /// Scroll the element matching `query` into the viewport if off-screen.
    pub fn locator_scroll_into_view(
        &self,
        query: LocatorQuery,
    ) -> Result<ScrollIntoViewResult, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::ScrollIntoView { query, reply })
    }

    /// Click the element matching `query` via the native Σ-Λ driver.
    pub fn locator_click(
        &self,
        query: LocatorQuery,
        opts: LocatorClickOptions,
    ) -> Result<ClickResult, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::Click { query, opts, reply })
    }

    /// Hover over the element matching `query` via the native Σ-Λ driver.
    pub fn locator_hover(
        &self,
        query: LocatorQuery,
        opts: LocatorHoverOptions,
    ) -> Result<HoverResult, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::Hover { query, opts, reply })
    }

    /// Type text into the editable element matching `query`.
    pub fn locator_type(
        &self,
        query: LocatorQuery,
        opts: LocatorTypeOptions,
    ) -> Result<TypeResult, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::Type { query, opts, reply })
    }

    /// Press a key or shortcut chord targeting the element matching `query`.
    pub fn locator_press(
        &self,
        query: LocatorQuery,
        opts: LocatorPressOptions,
    ) -> Result<PressResult, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::Press { query, opts, reply })
    }

    /// Select `<option>`(s) inside the `<select>` matching `query`.
    pub fn locator_select_option(
        &self,
        query: LocatorQuery,
        opts: LocatorSelectOptions,
    ) -> Result<SelectOptionResult, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::SelectOption { query, opts, reply })
    }

    /// Wait until `query` reaches `opts.state`.
    pub fn locator_wait_for(
        &self,
        query: LocatorQuery,
        opts: LocatorWaitOptions,
    ) -> Result<WaitForResult, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::WaitFor { query, opts, reply })
    }

    /// Resolve `query` to a short-lived ABA-proof [`ElementHandle`].
    pub fn locator_resolve_handle(&self, query: LocatorQuery) -> Result<ElementHandle, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::ResolveHandle { query, reply })
    }

    /// Return whether `handle` still satisfies all liveness invariants.
    pub fn handle_is_valid(&self, handle: ElementHandle) -> Result<bool, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::HandleIsValid { handle, reply })
    }

    /// Inspect full metadata of a live [`ElementHandle`].
    pub fn handle_inspect(&self, handle: ElementHandle) -> Result<ElementInfo, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::HandleInspect { handle, reply })
    }

    /// Scroll a live [`ElementHandle`] into the viewport if off-screen.
    pub fn handle_scroll_into_view(
        &self,
        handle: ElementHandle,
    ) -> Result<ScrollIntoViewResult, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::HandleScrollIntoView { handle, reply })
    }

    /// Click a validated live [`ElementHandle`] via the native Σ-Λ driver.
    pub fn handle_click(
        &self,
        handle: ElementHandle,
        opts: LocatorClickOptions,
    ) -> Result<ClickResult, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::HandleClick {
            handle,
            opts,
            reply,
        })
    }

    /// Hover over a validated live [`ElementHandle`] via the native Σ-Λ driver.
    pub fn handle_hover(
        &self,
        handle: ElementHandle,
        opts: LocatorHoverOptions,
    ) -> Result<HoverResult, HostError> {
        self.send_locator(|reply| EngineLocatorCmd::HandleHover {
            handle,
            opts,
            reply,
        })
    }
}

pub(super) async fn handle_engine_extract_cmd(
    current: &mut Option<crate::Page>,
    spec: ExtractSpec,
    reply: Sender<Result<ExtractResult, HostError>>,
) {
    let res = match current.as_mut() {
        Some(p) => p.extract(&spec).await.map_err(HostError::from),
        None => Err(HostError::NoPage),
    };
    let _ = reply.send(res);
}

pub(super) async fn handle_engine_locator_cmd(
    current: &mut Option<crate::Page>,
    cmd: EngineLocatorCmd,
) {
    match cmd {
        EngineLocatorCmd::FrameEvaluateJson {
            target,
            js,
            await_promise,
            timeout,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .evaluate_json_in_frame(&target, &js, await_promise, timeout)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::Count { query, reply } => {
            let res = match current.as_mut() {
                Some(p) => p.locator_count(&query).await.map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::Inspect { query, reply } => {
            let res = match current.as_mut() {
                Some(p) => p.locator_inspect(&query).await.map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::Text { query, reply } => {
            let res = match current.as_mut() {
                Some(p) => p.locator_text(&query).await.map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::GetAttribute { query, name, reply } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .locator_get_attribute(&query, &name)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::BoundingBox { query, reply } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .locator_bounding_box(&query)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::IsVisible { query, reply } => {
            let res = match current.as_mut() {
                Some(p) => p.locator_is_visible(&query).await.map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::ScrollIntoView { query, reply } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .locator_scroll_into_view(&query)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::Click { query, opts, reply } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .locator_click(&query, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::Hover { query, opts, reply } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .locator_hover(&query, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::Type { query, opts, reply } => {
            let res = match current.as_mut() {
                Some(p) => p.locator_type(&query, &opts).await.map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::Press { query, opts, reply } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .locator_press(&query, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::SelectOption { query, opts, reply } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .locator_select_option(&query, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::WaitFor { query, opts, reply } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .locator_wait_for(&query, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::ResolveHandle { query, reply } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .locator_resolve_handle(&query)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::HandleIsValid { handle, reply } => {
            let res = match current.as_mut() {
                Some(p) => p.handle_is_valid(&handle).await.map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::HandleInspect { handle, reply } => {
            let res = match current.as_mut() {
                Some(p) => p.handle_inspect(&handle).await.map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::HandleScrollIntoView { handle, reply } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .handle_scroll_into_view(&handle)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::HandleClick {
            handle,
            opts,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .handle_click(&handle, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        EngineLocatorCmd::HandleHover {
            handle,
            opts,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .handle_hover(&handle, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
    }
}
