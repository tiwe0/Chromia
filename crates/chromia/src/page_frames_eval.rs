//! Frame-targeted JavaScript evaluation ([`Page::frame_evaluate`]) and DOM text
//! querying ([`Page::frame_query_text`]).

use std::time::Duration;

use crate::event_loop::evaluate::{Answer, NoAnswer};
use crate::js_runtime::webidl::builder::{get_prop, to_rust_string};
use crate::page::Page;
use crate::page_eval::DEFAULT_EVAL_TIMEOUT;
use crate::page_frames::{DocUrlGuard, FrameError, FrameTarget};
use crate::stealth::humanize::actions::{self, ActionError};

impl Page {
    async fn evaluate_in<T: Answer>(
        &mut self,
        target: &FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Duration,
    ) -> Result<T, FrameError> {
        let frame = self.resolve_frame_async(target).await?;
        let _url_guard = DocUrlGuard::push(frame.url());
        let answer = match self.event_loop_of(Some(&frame)) {
            Some((event_loop, frames)) => {
                event_loop
                    .evaluate(frames, js, await_promise, timeout)
                    .await
            }
            None => Err(NoAnswer::NoFrame),
        };
        answer.map_err(|reason| match reason {
            NoAnswer::Threw(message) => FrameError::Engine(message),
            NoAnswer::Ended(message) => FrameError::EvaluateTimeout(message),
            NoAnswer::NoFrame => FrameError::FrameNotFound(reason.into_message()),
        })
    }

    /// Evaluate JavaScript inside the target `<iframe>` with optional Promise
    /// awaiting and wall-clock `timeout`, like [`Page::evaluate_with_options`].
    pub async fn frame_evaluate(
        &mut self,
        target: &FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Duration,
    ) -> Result<String, FrameError> {
        self.evaluate_in(target, js, await_promise, timeout).await
    }

    /// Evaluate JavaScript inside the target `<iframe>` (same-origin or
    /// cross-origin) and return its value as JSON, like
    /// [`Page::evaluate_json_with_options`].
    pub async fn evaluate_json_in_frame(
        &mut self,
        target: &FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<serde_json::Value, FrameError> {
        let timeout = timeout.unwrap_or(DEFAULT_EVAL_TIMEOUT);
        self.evaluate_in(target, js, await_promise, timeout).await
    }

    /// Query `document.querySelector(selector)?.textContent` inside the target
    /// `<iframe>`. Returns `Ok(None)` when the selector does not match or has
    /// empty text content.
    pub async fn frame_query_text(
        &mut self,
        target: &FrameTarget,
        selector: &str,
    ) -> Result<Option<String>, FrameError> {
        let sel = selector.trim();
        if sel.is_empty() {
            return Err(FrameError::InvalidOptions(
                "selector must be non-empty".to_string(),
            ));
        }
        let resolved = self.resolve_frame_async(target).await?;
        self.with_frame_scope(&resolved, |scope| {
            match actions::query_selector(scope, sel) {
                Ok(el) => {
                    let text = get_prop(scope, el, "textContent")
                        .and_then(|v| to_rust_string(scope, v))
                        .unwrap_or_default();
                    if text.is_empty() {
                        Ok(None)
                    } else {
                        Ok(Some(text))
                    }
                }
                Err(ActionError::NotFound(_)) => Ok(None),
                Err(e) => Err(FrameError::from(e)),
            }
        })?
    }
}
