//! Evaluating scripts in a page ([`Page::evaluate_with_options`]).

use std::time::Duration;

use crate::event_loop::evaluate::{self, NoAnswer};
use crate::js_runtime::module_loader::set_document_url;
use crate::page::Page;

/// How long a script that is evaluated may take, with the promise that is waited
/// for, when the caller sets no limit.
pub const DEFAULT_EVAL_TIMEOUT: Duration = evaluate::DEFAULT_LIMIT;

/// Returns `true` when an error message from [`Page::evaluate_with_options`]
/// or [`Page::evaluate_json_with_options`] represents a wall-clock timeout
/// while executing JS or awaiting a Promise.
pub fn is_eval_timeout_error(err: &str) -> bool {
    err.contains("evaluate timed out")
}

impl Page {
    /// Drop the promises that were waited for, in the page and in its frames.
    ///
    /// Called by host workers when an external cancellation (e.g. caller drop)
    /// drops an in-flight evaluation, so that abandoned promises do not stay
    /// until the next one.
    pub(crate) fn clear_pending_eval_promise(&mut self) {
        self.event_loop.forget_promise();
        for child in &mut self.children {
            child.event_loop.forget_promise();
        }
    }

    /// Evaluate JavaScript with optional Promise awaiting and a wall-clock
    /// timeout, of 30 seconds if `timeout` is zero. Returns the value as text.
    ///
    /// When `await_promise` is `true` and the value is a promise, the page goes
    /// on until the promise is settled: its value is returned, or its reason as
    /// the error. A script that takes longer than `timeout` is ended, and so is
    /// all that it has called. The page can be used as before then.
    pub async fn evaluate_with_options(
        &mut self,
        js: &str,
        await_promise: bool,
        timeout: Duration,
    ) -> Result<String, deno_core::error::AnyError> {
        set_document_url(&self.url);
        let answer = self.event_loop.evaluate(&[], js, await_promise, timeout);
        let answer = answer.await.map_err(NoAnswer::into_message);
        answer.map_err(deno_core::error::AnyError::msg)
    }

    /// Evaluate JavaScript synchronously and serialize its completion value
    /// natively in V8 C++ (`v8::json::stringify`) without injecting any
    /// JavaScript `JSON.stringify` wrappers into the page.
    pub fn evaluate_json(&mut self, js: &str) -> Result<serde_json::Value, String> {
        set_document_url(&self.url);
        let answer = self.event_loop.evaluate_now(&[], js, DEFAULT_EVAL_TIMEOUT);
        answer.map_err(NoAnswer::into_message)
    }

    /// Like [`Page::evaluate_with_options`], with the value as JSON: serialized
    /// natively in V8 C++ (`v8::json::stringify`), with zero JS wrapper strings.
    pub async fn evaluate_json_with_options(
        &mut self,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<serde_json::Value, String> {
        set_document_url(&self.url);
        let limit = timeout.unwrap_or(DEFAULT_EVAL_TIMEOUT);
        let answer = self.event_loop.evaluate(&[], js, await_promise, limit);
        answer.await.map_err(NoAnswer::into_message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn evaluate_with_options_sync_and_promise_cases() {
        let mut page = Page::from_html("<html><body><div id='x'>hi</div></body></html>", None)
            .await
            .unwrap();

        // Non-Promise value with await_promise=false and true.
        assert_eq!(
            page.evaluate_with_options("21 * 2", false, Duration::from_secs(2))
                .await
                .unwrap(),
            "42"
        );
        assert_eq!(
            page.evaluate_with_options(
                "document.getElementById('x').textContent",
                true,
                Duration::from_secs(2)
            )
            .await
            .unwrap(),
            "hi"
        );

        // Already-fulfilled Promise.
        assert_eq!(
            page.evaluate_with_options("Promise.resolve('instant')", true, Duration::from_secs(2))
                .await
                .unwrap(),
            "instant"
        );

        // Already-rejected Promise.
        let rej = page
            .evaluate_with_options(
                "Promise.reject(new Error('immediate-fail'))",
                true,
                Duration::from_secs(2),
            )
            .await
            .unwrap_err();
        assert!(
            rej.to_string().contains("immediate-fail"),
            "unexpected rejection: {rej}"
        );

        // Async timer-backed Promise resolution.
        assert_eq!(
            page.evaluate_with_options(
                "new Promise(r => setTimeout(() => r('delayed-ok'), 35))",
                true,
                Duration::from_secs(3),
            )
            .await
            .unwrap(),
            "delayed-ok"
        );

        // Async IIFE returning JSON string.
        assert_eq!(
            page.evaluate_with_options(
                "(async () => { await new Promise(r => setTimeout(r, 20)); return JSON.stringify({ok: true}); })()",
                true,
                Duration::from_secs(3),
            )
            .await
            .unwrap(),
            r#"{"ok":true}"#
        );

        // Async timer-backed Promise rejection.
        let async_rej = page
            .evaluate_with_options(
                "new Promise((_, rej) => setTimeout(() => rej(new Error('async-boom')), 25))",
                true,
                Duration::from_secs(3),
            )
            .await
            .unwrap_err();
        assert!(
            async_rej.to_string().contains("async-boom"),
            "unexpected async rejection: {async_rej}"
        );

        // Pending Promise timeout + clean isolate recovery (must NOT poison js_terminated).
        let timed = page
            .evaluate_with_options("new Promise(() => {})", true, Duration::from_millis(120))
            .await
            .unwrap_err();
        assert!(
            is_eval_timeout_error(&timed.to_string()),
            "expected timeout error, got: {timed}"
        );
        assert!(
            !page.event_loop().runtime_mut().is_js_terminated(),
            "standalone Promise eval timeout must not set js_terminated"
        );

        // Sync infinite loop timeout + clean isolate recovery (must NOT poison js_terminated).
        let spin_timed = page
            .evaluate_with_options("while (true) {}", false, Duration::from_millis(120))
            .await
            .unwrap_err();
        assert!(
            is_eval_timeout_error(&spin_timed.to_string()),
            "expected spin timeout error, got: {spin_timed}"
        );
        assert!(
            !page.event_loop().runtime_mut().is_js_terminated(),
            "standalone sync eval timeout must not set js_terminated"
        );

        // Subsequent wait_for_spa() on the same Page must pump normally after eval timeouts.
        page.evaluate(
            "setTimeout(() => { const d = document.createElement('div'); d.id = 'post-eval-ok'; document.body.appendChild(d); }, 40);",
        )
        .unwrap();
        let wait_opts = crate::SpaWaitOptions {
            wait_for_selector: Some("#post-eval-ok".to_string()),
            ..Default::default()
        };
        page.wait_for_spa(&wait_opts, Duration::from_secs(2))
            .await
            .expect("wait_for_spa must succeed on Page after standalone eval timeouts");

        // Explicit pending-slot cleanup helper is safe and leaves zero leaked globals.
        page.clear_pending_eval_promise();
        assert_eq!(
            page.evaluate_with_options("100 + 23", true, Duration::from_secs(2))
                .await
                .unwrap(),
            "123"
        );
        let leaked = page
            .evaluate(
                "Reflect.ownKeys(globalThis).filter(k => String(k).toLowerCase().includes('chromia') || String(k).includes('eval_pending')).length",
            )
            .unwrap();
        assert_eq!(leaked, "0");
    }
}
