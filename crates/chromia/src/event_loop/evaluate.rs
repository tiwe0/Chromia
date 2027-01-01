//! Scripts that the user of a page evaluates: in the page or in one of its
//! frames, as text or as JSON, and with the value of their promises if asked to.

use std::time::{Duration, Instant};

use deno_core::v8;

use super::BrowserEventLoop;
use crate::js_runtime::webidl::builder::{delete_private, get_private, set_private};
use crate::js_runtime::webidl::dom::iframe_realm::frame_bridge::with_same_origin_chain;

/// For a script that comes without a limit.
pub(crate) const DEFAULT_LIMIT: Duration = Duration::from_secs(30);

/// Where the page keeps the promise that is waited for. No script sees it.
const PROMISE: &str = "chromia::eval_pending_promise";

/// What the caller gets the value of a script as.
pub(crate) trait Answer: Sized {
    fn of(
        scope: &mut v8::PinScope<'_, '_>,
        value: v8::Local<'_, v8::Value>,
    ) -> Result<Self, String>;
}

impl Answer for String {
    fn of(
        scope: &mut v8::PinScope<'_, '_>,
        value: v8::Local<'_, v8::Value>,
    ) -> Result<Self, String> {
        Ok(text(scope, value))
    }
}

/// As V8 writes it, whatever the page has done to `JSON.stringify`. What JSON
/// cannot express is `null`, as `undefined` and functions.
impl Answer for serde_json::Value {
    fn of(
        scope: &mut v8::PinScope<'_, '_>,
        value: v8::Local<'_, v8::Value>,
    ) -> Result<Self, String> {
        if value.is_undefined() {
            return Ok(Self::Null);
        }
        v8::tc_scope!(let scope, scope);
        let Some(json) = v8::json::stringify(scope, value) else {
            let error = scope.exception();
            return error.map_or(Ok(Self::Null), |error| Err(text(scope, error)));
        };
        let json = json.to_rust_string_lossy(scope);
        if json == "undefined" {
            return Ok(Self::Null);
        }
        serde_json::from_str(&json).map_err(|error| format!("V8 wrote invalid JSON: {error}"))
    }
}

/// Why there is no answer.
pub(crate) enum NoAnswer {
    /// The script threw this, or its promise was rejected with it.
    Threw(String),
    /// It needed more time or memory than it may have.
    Ended(String),
    /// Its frame is not in the page any more.
    NoFrame,
}

impl NoAnswer {
    /// For callers that have only text.
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Threw(message) | Self::Ended(message) => message,
            Self::NoFrame => "the frame is no longer attached".to_string(),
        }
    }
}

/// What a script has come to when it returns.
enum Started<T> {
    Done(Result<T, String>),
    /// Its value is a promise, which is waited for.
    Waits,
}

impl BrowserEventLoop {
    /// The value of `script`, without waiting for anything.
    ///
    /// `frames` leads from the page to a frame that shares its scripts, by the
    /// numbers of the elements, and is empty for the page itself.
    pub(crate) fn evaluate_now<T: Answer>(
        &mut self,
        frames: &[u32],
        script: &str,
        limit: Duration,
    ) -> Result<T, NoAnswer> {
        match self.start(frames, script, false, limit)? {
            Started::Done(answer) => answer.map_err(NoAnswer::Threw),
            Started::Waits => unreachable!("only on request"),
        }
    }

    /// The value of `script`. If it is a promise and the caller `waits`, the page
    /// goes on until the promise is settled. All this takes `limit` at most, or
    /// 30 seconds if that is zero.
    pub(crate) async fn evaluate<T: Answer>(
        &mut self,
        frames: &[u32],
        script: &str,
        waits: bool,
        limit: Duration,
    ) -> Result<T, NoAnswer> {
        let limit = if limit.is_zero() {
            DEFAULT_LIMIT
        } else {
            limit
        };
        let started = Instant::now();
        if let Started::Done(answer) = self.start(frames, script, waits, limit)? {
            return answer.map_err(NoAnswer::Threw);
        }
        let left = limit.saturating_sub(started.elapsed());
        let answer = self.wait_until(left, |runtime| runtime.with_scope(settled::<T>));
        let answer = answer.await;
        self.forget_promise();
        match answer {
            Some(answer) => answer.map_err(NoAnswer::Threw),
            None => Err(self.ended("evaluate timed out awaiting Promise", limit)),
        }
    }

    fn start<T: Answer>(
        &mut self,
        frames: &[u32],
        script: &str,
        waits: bool,
        limit: Duration,
    ) -> Result<Started<T>, NoAnswer> {
        if let Some(reason) = self.runtime.memory_error() {
            return Err(NoAnswer::Ended(reason.to_string()));
        }
        self.runtime.drain_cross_tab_events();
        let guard = self.guard(limit);
        let started = self.runtime.with_scope(|scope| {
            let page = scope.get_current_context().global(scope);
            // An earlier caller may have given up.
            delete_private(scope, page, PROMISE);
            with_same_origin_chain(scope, frames, |scope| start(scope, page, script, waits))
        });
        if guard.finish() || self.runtime.memory_error().is_some() {
            return Err(self.ended("evaluate timed out", limit));
        }
        started.ok_or(NoAnswer::NoFrame)
    }

    /// Drop the promise of a caller that does not wait any more.
    pub(crate) fn forget_promise(&mut self) {
        self.runtime.with_scope(forget_promise);
    }

    /// The reason is the memory if it is used up, and else the time.
    pub(super) fn ended(&mut self, message: &str, limit: Duration) -> NoAnswer {
        NoAnswer::Ended(match self.runtime.memory_error() {
            Some(reason) => reason.to_string(),
            None => format!("{message} after {}ms", limit.as_millis()),
        })
    }
}

/// Run `script` in the current realm. `page` keeps its promise.
fn start<T: Answer>(
    scope: &mut v8::PinScope<'_, '_>,
    page: v8::Local<'_, v8::Object>,
    script: &str,
    waits: bool,
) -> Started<T> {
    v8::tc_scope!(let scope, scope);
    let value = v8::String::new(scope, script)
        .and_then(|source| v8::Script::compile(scope, source, None))
        .and_then(|script| script.run(scope));
    let Some(value) = value else {
        let error = scope.exception().map(|error| text(scope, error));
        return Started::Done(Err(error.unwrap_or_else(|| "the script failed".to_string())));
    };
    if waits && let Ok(promise) = v8::Local::<v8::Promise>::try_from(value) {
        // The caller learns that it is rejected, so the page need not.
        promise.mark_as_handled();
        set_private(scope, page, PROMISE, promise.into());
        return Started::Waits;
    }
    Started::Done(T::of(scope, value))
}

/// What the promise that is waited for has come to.
fn settled<T: Answer>(scope: &mut v8::PinScope<'_, '_>) -> Option<Result<T, String>> {
    let page = scope.get_current_context().global(scope);
    let promise = get_private(scope, page, PROMISE);
    let Some(Ok(promise)) = promise.map(v8::Local::<v8::Promise>::try_from) else {
        return Some(Err("the page has been replaced".to_string()));
    };
    match promise.state() {
        v8::PromiseState::Pending => None,
        v8::PromiseState::Fulfilled => {
            let value = promise.result(scope);
            Some(T::of(scope, value))
        }
        v8::PromiseState::Rejected => {
            let reason = promise.result(scope);
            Some(Err(text(scope, reason)))
        }
    }
}

fn forget_promise(scope: &mut v8::PinScope<'_, '_>) {
    let page = scope.get_current_context().global(scope);
    delete_private(scope, page, PROMISE);
}

/// `value` as the caller reads it.
pub(crate) fn text(scope: &mut v8::PinScope<'_, '_>, value: v8::Local<'_, v8::Value>) -> String {
    v8::tc_scope!(let scope, scope);
    let text = value
        .to_string(scope)
        .or_else(|| {
            // Its own `toString()` has failed.
            scope.reset();
            value.to_detail_string(scope)
        })
        .map(|text| text.to_rust_string_lossy(scope));
    text.unwrap_or_default()
}
