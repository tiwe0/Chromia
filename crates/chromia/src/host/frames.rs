//! Frame-targeted [`EngineHandle`] methods and worker dispatch for single-page
//! host callers (e.g. `chromia-mcp`), keeping `host/mod.rs` strictly below 800L.

use std::sync::mpsc::channel;

use super::{
    ClickOptions, ClickResult, Cmd, EngineHandle, FrameInfo, FrameTarget, HostError, HoverOptions,
    HoverResult, PressOptions, PressResult, ScrollOptions, ScrollResult, SelectOptionOptions,
    SelectOptionResult, SetInputFilesOptions, SetInputFilesResult, TypeOptions, TypeResult,
    WaitForOptions, WaitForResult,
};

impl EngineHandle {
    /// Enumerate all active iframes (same-origin & cross-origin) on the current page.
    pub fn list_frames(&self) -> Result<Vec<FrameInfo>, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::ListFrames { reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Evaluate JavaScript inside a targeted iframe on the current page.
    pub fn frame_evaluate(
        &self,
        target: FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Option<std::time::Duration>,
    ) -> Result<String, HostError> {
        if timeout == Some(std::time::Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "evaluate timeout must be greater than 0".to_string(),
            ));
        }
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::FrameEvaluate {
                target,
                js: js.to_string(),
                await_promise,
                timeout,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Query `document.querySelector(selector)?.textContent` inside a targeted iframe.
    pub fn frame_query_text(
        &self,
        target: FrameTarget,
        selector: &str,
    ) -> Result<Option<String>, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::FrameQueryText {
                target,
                selector: selector.to_string(),
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Click an element inside a targeted iframe via the native Σ-Λ driver.
    pub fn frame_click(
        &self,
        target: FrameTarget,
        opts: ClickOptions,
    ) -> Result<ClickResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::FrameClick {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Type text into an element inside a targeted iframe via the native Σ-Λ driver.
    pub fn frame_type_text(
        &self,
        target: FrameTarget,
        opts: TypeOptions,
    ) -> Result<TypeResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::FrameTypeText {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Scroll a targeted iframe's window or container element.
    pub fn frame_scroll(
        &self,
        target: FrameTarget,
        opts: ScrollOptions,
    ) -> Result<ScrollResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::FrameScroll {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Wait for a selector, JS predicate, or network idle inside a targeted iframe.
    pub fn frame_wait_for(
        &self,
        target: FrameTarget,
        opts: WaitForOptions,
    ) -> Result<WaitForResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::FrameWaitFor {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Hover an element inside a targeted iframe via the native Σ-Λ driver.
    pub fn frame_hover(
        &self,
        target: FrameTarget,
        opts: HoverOptions,
    ) -> Result<HoverResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::FrameHover {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Press a key or shortcut chord inside a targeted iframe.
    pub fn frame_press(
        &self,
        target: FrameTarget,
        opts: PressOptions,
    ) -> Result<PressResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::FramePress {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Select `<option>`(s) inside a `<select>` in a targeted iframe.
    pub fn frame_select_option(
        &self,
        target: FrameTarget,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::FrameSelectOption {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` inside a targeted iframe.
    pub fn frame_set_input_files(
        &self,
        target: FrameTarget,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::FrameSetInputFiles {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }
}

pub(super) async fn handle_engine_frame_cmd(current: &mut Option<crate::Page>, cmd: Cmd) {
    match cmd {
        Cmd::ListFrames { reply } => {
            let res = match current.as_mut() {
                Some(p) => Ok(p.list_frames_async().await),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        Cmd::FrameEvaluate {
            target,
            js,
            await_promise,
            timeout,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => {
                    let dur = timeout.unwrap_or(if await_promise {
                        crate::DEFAULT_EVAL_TIMEOUT
                    } else {
                        std::time::Duration::ZERO
                    });
                    p.frame_evaluate(&target, &js, await_promise, dur)
                        .await
                        .map_err(HostError::from)
                }
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        Cmd::FrameQueryText {
            target,
            selector,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .frame_query_text(&target, &selector)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        Cmd::FrameClick {
            target,
            opts,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p.frame_click(&target, &opts).await.map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        Cmd::FrameTypeText {
            target,
            opts,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .frame_type_text(&target, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        Cmd::FrameScroll {
            target,
            opts,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .frame_scroll(&target, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        Cmd::FrameWaitFor {
            target,
            opts,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .frame_wait_for(&target, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        Cmd::FrameHover {
            target,
            opts,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p.frame_hover(&target, &opts).await.map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        Cmd::FramePress {
            target,
            opts,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p.frame_press(&target, &opts).await.map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        Cmd::FrameSelectOption {
            target,
            opts,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .frame_select_option(&target, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        Cmd::FrameSetInputFiles {
            target,
            opts,
            reply,
        } => {
            let res = match current.as_mut() {
                Some(p) => p
                    .frame_set_input_files(&target, &opts)
                    .await
                    .map_err(HostError::from),
                None => Err(HostError::NoPage),
            };
            let _ = reply.send(res);
        }
        _ => {}
    }
}
