//! Frame-targeted JavaScript evaluation (`frame_evaluate`, including
//! `await_promise` + `V8DeadlineWatcher`) and DOM text querying
//! (`frame_query_text`) for [`Page`].
//!
//! Uses ZERO `v8::Global`s and ZERO JS-visible globals: any pending
//! `v8::Promise` is stashed in a single constant API-private `v8::Private` slot
//! on `globalThis` and deleted on every exit path.

use std::time::{Duration, Instant};

use deno_core::v8;

use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, to_rust_string,
};
use crate::js_runtime::webidl::dom::iframe_realm::frame_bridge;
use crate::page::Page;
use crate::page_eval::{
    InitialEvalJsonOutcome, PollPromiseJsonOutcome, is_eval_timeout_error,
    poll_stashed_promise_json, resolve_eval_timeout, run_initial_eval_json,
};
use crate::page_frames::{DocUrlGuard, FrameError, FrameTarget, ResolvedFrame};
use crate::page_spa::V8ActionGuard;
use crate::stealth::humanize::actions::{self, ActionError};

/// Grace margin added to the async Promise poll loop's `V8DeadlineWatcher`
/// beyond the caller's `timeout` (matches `page_eval.rs`).
const ASYNC_POLL_WATCHER_GRACE: Duration = Duration::from_millis(100);
/// Constant API-private `v8::Private` slot holding an in-flight frame eval
/// `v8::Promise` on `globalThis` (zero `v8::Global`, zero JS visibility).
pub(crate) const PENDING_FRAME_EVAL_PROMISE_KEY: &str = "chromia::frame_eval_pending_promise";

fn stringify_v8_value(scope: &mut v8::PinScope<'_, '_>, val: v8::Local<'_, v8::Value>) -> String {
    v8::tc_scope!(let tc, scope);
    if let Some(s) = val.to_string(tc) {
        return s.to_rust_string_lossy(tc);
    }
    tc.reset();
    if let Some(s) = val.to_detail_string(tc) {
        return s.to_rust_string_lossy(tc);
    }
    String::new()
}

fn clear_pending_frame_promise_on_global(scope: &mut v8::PinScope<'_, '_>) {
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PENDING_FRAME_EVAL_PROMISE_KEY);
}

enum InitialFrameEval {
    Settled(Result<String, String>),
    Pending,
    Terminated,
}

enum PollFramePromise {
    Pending,
    Fulfilled(String),
    Rejected(String),
}

fn run_eval_in_current_scope(
    scope: &mut v8::PinScope<'_, '_>,
    stash_global: v8::Local<'_, v8::Object>,
    js: &str,
    await_promise: bool,
) -> InitialFrameEval {
    delete_private(scope, stash_global, PENDING_FRAME_EVAL_PROMISE_KEY);

    let Some(source) = v8::String::new(scope, js) else {
        return InitialFrameEval::Settled(Err("failed to create V8 string".to_string()));
    };
    v8::tc_scope!(let tc, scope);
    let Some(script) = v8::Script::compile(tc, source, None) else {
        if tc.has_terminated() {
            return InitialFrameEval::Terminated;
        }
        let msg = tc
            .exception()
            .map(|exc| stringify_v8_value(tc, exc))
            .unwrap_or_else(|| "script compilation failed".to_string());
        return InitialFrameEval::Settled(Err(msg));
    };
    let Some(val) = script.run(tc) else {
        if tc.has_terminated() {
            return InitialFrameEval::Terminated;
        }
        let msg = tc
            .exception()
            .map(|exc| stringify_v8_value(tc, exc))
            .unwrap_or_else(|| "script execution failed".to_string());
        return InitialFrameEval::Settled(Err(msg));
    };

    if !await_promise {
        return InitialFrameEval::Settled(Ok(stringify_v8_value(tc, val)));
    }
    let Ok(promise) = v8::Local::<v8::Promise>::try_from(val) else {
        return InitialFrameEval::Settled(Ok(stringify_v8_value(tc, val)));
    };
    match promise.state() {
        v8::PromiseState::Fulfilled => {
            let res = promise.result(tc);
            InitialFrameEval::Settled(Ok(stringify_v8_value(tc, res)))
        }
        v8::PromiseState::Rejected => {
            promise.mark_as_handled();
            let reason = promise.result(tc);
            InitialFrameEval::Settled(Err(stringify_v8_value(tc, reason)))
        }
        v8::PromiseState::Pending => {
            promise.mark_as_handled();
            set_private(
                tc,
                stash_global,
                PENDING_FRAME_EVAL_PROMISE_KEY,
                promise.into(),
            );
            InitialFrameEval::Pending
        }
    }
}

fn poll_frame_promise_on_global(scope: &mut v8::PinScope<'_, '_>) -> PollFramePromise {
    let global = scope.get_current_context().global(scope);
    let Some(val) = get_private(scope, global, PENDING_FRAME_EVAL_PROMISE_KEY) else {
        return PollFramePromise::Rejected("pending frame evaluation promise missing".to_string());
    };
    let Ok(promise) = v8::Local::<v8::Promise>::try_from(val) else {
        return PollFramePromise::Rejected("pending frame evaluation slot invalid".to_string());
    };
    match promise.state() {
        v8::PromiseState::Pending => PollFramePromise::Pending,
        v8::PromiseState::Fulfilled => {
            let res = promise.result(scope);
            PollFramePromise::Fulfilled(stringify_v8_value(scope, res))
        }
        v8::PromiseState::Rejected => {
            promise.mark_as_handled();
            let reason = promise.result(scope);
            PollFramePromise::Rejected(stringify_v8_value(scope, reason))
        }
    }
}

impl Page {
    /// Clear any stashed pending frame-eval `v8::Promise` slot on the parent
    /// and all child iframe isolates (called on host cancellation).
    pub(crate) fn clear_pending_frame_eval_promise(&mut self) {
        self.event_loop
            .runtime_mut()
            .with_scope(clear_pending_frame_promise_on_global);
        for child in &mut self.children {
            child
                .event_loop
                .runtime_mut()
                .with_scope(clear_pending_frame_promise_on_global);
        }
    }

    /// Evaluate JavaScript inside the target `<iframe>` with optional Promise
    /// awaiting and wall-clock `timeout` (guarded by `V8DeadlineWatcher` without
    /// poisoning `js_terminated`).
    pub async fn frame_evaluate(
        &mut self,
        target: &FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Duration,
    ) -> Result<String, FrameError> {
        let resolved = self.resolve_frame_async(target).await?;
        let url_guard = DocUrlGuard::push(resolved.url());

        let t0 = Instant::now();
        let sync_guard = (!timeout.is_zero())
            .then(|| V8ActionGuard::new(self.frame_isolate_handle(&resolved), timeout));

        let initial = match &resolved {
            ResolvedFrame::SameOrigin { iframe_chain, .. } => self
                .event_loop
                .runtime_mut()
                .with_scope(|scope| {
                    let main_global = scope.get_current_context().global(scope);
                    frame_bridge::with_same_origin_chain(scope, iframe_chain, |cs| {
                        run_eval_in_current_scope(cs, main_global, js, await_promise)
                    })
                })
                .ok_or_else(|| {
                    FrameError::FrameNotFound(format!(
                        "same-origin frame {:?} detached",
                        iframe_chain
                    ))
                })?,
            ResolvedFrame::CrossOrigin { child_idx, .. } => self.children[*child_idx]
                .event_loop
                .runtime_mut()
                .with_scope(|scope| {
                    let global = scope.get_current_context().global(scope);
                    run_eval_in_current_scope(scope, global, js, await_promise)
                }),
        };

        let _sync_fired = sync_guard.is_some_and(V8ActionGuard::finish);
        self.cancel_frame_terminate(&resolved);
        drop(url_guard);

        match initial {
            InitialFrameEval::Settled(Ok(val)) => return Ok(val),
            InitialFrameEval::Settled(Err(msg)) => return Err(FrameError::Engine(msg)),
            InitialFrameEval::Terminated => {
                return Err(FrameError::EvaluateTimeout(format!(
                    "frame evaluate timed out after {}ms",
                    timeout.as_millis()
                )));
            }
            InitialFrameEval::Pending => {}
        }

        let rem0 = timeout.saturating_sub(t0.elapsed());
        let mut async_guard = (!rem0.is_zero()).then(|| {
            V8ActionGuard::new(
                self.frame_isolate_handle(&resolved),
                rem0.saturating_add(ASYNC_POLL_WATCHER_GRACE),
            )
        });
        let mut settled: Option<Result<String, String>> = None;

        loop {
            let rem = timeout.saturating_sub(t0.elapsed());
            if rem.is_zero() || async_guard.as_ref().is_some_and(V8ActionGuard::was_fired) {
                break;
            }
            let tick_t0 = Instant::now();
            let step = Duration::from_millis(50).min(rem);
            self.pump_frame_event_loop(&resolved, step).await;

            let polled = match &resolved {
                ResolvedFrame::SameOrigin { .. } => self
                    .event_loop
                    .runtime_mut()
                    .with_scope(poll_frame_promise_on_global),
                ResolvedFrame::CrossOrigin { child_idx, .. } => self.children[*child_idx]
                    .event_loop
                    .runtime_mut()
                    .with_scope(poll_frame_promise_on_global),
            };
            match polled {
                PollFramePromise::Fulfilled(v) => {
                    settled = Some(Ok(v));
                    break;
                }
                PollFramePromise::Rejected(r) => {
                    settled = Some(Err(r));
                    break;
                }
                PollFramePromise::Pending => {}
            }

            let tick_elapsed = tick_t0.elapsed();
            let rem_after = timeout.saturating_sub(t0.elapsed());
            if tick_elapsed < Duration::from_millis(15) && !rem_after.is_zero() {
                tokio::time::sleep(
                    Duration::from_millis(15)
                        .saturating_sub(tick_elapsed)
                        .min(rem_after),
                )
                .await;
            } else {
                tokio::task::yield_now().await;
            }
        }

        let _async_fired = async_guard.take().is_some_and(V8ActionGuard::finish);
        self.cancel_frame_terminate(&resolved);

        let final_outcome = match &resolved {
            ResolvedFrame::SameOrigin { .. } => self.event_loop.runtime_mut().with_scope(|scope| {
                let res = settled.or_else(|| match poll_frame_promise_on_global(scope) {
                    PollFramePromise::Fulfilled(v) => Some(Ok(v)),
                    PollFramePromise::Rejected(r) => Some(Err(r)),
                    PollFramePromise::Pending => None,
                });
                clear_pending_frame_promise_on_global(scope);
                res
            }),
            ResolvedFrame::CrossOrigin { child_idx, .. } => self.children[*child_idx]
                .event_loop
                .runtime_mut()
                .with_scope(|scope| {
                    let res = settled.or_else(|| match poll_frame_promise_on_global(scope) {
                        PollFramePromise::Fulfilled(v) => Some(Ok(v)),
                        PollFramePromise::Rejected(r) => Some(Err(r)),
                        PollFramePromise::Pending => None,
                    });
                    clear_pending_frame_promise_on_global(scope);
                    res
                }),
        };

        match final_outcome {
            Some(Ok(val)) => Ok(val),
            Some(Err(reason)) => Err(FrameError::Engine(reason)),
            None => Err(FrameError::EvaluateTimeout(format!(
                "frame evaluate timed out awaiting Promise after {}ms",
                timeout.as_millis()
            ))),
        }
    }

    /// Evaluate JavaScript inside the target `<iframe>` (same-origin or
    /// cross-origin) with optional Promise awaiting and timeout, serializing
    /// the completion value natively in V8 C++ (`v8::json::stringify`) without
    /// calling JS `window.JSON.stringify` or leaking globals.
    pub async fn evaluate_json_in_frame(
        &mut self,
        target: &FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<serde_json::Value, FrameError> {
        let resolved = self.resolve_frame_async(target).await?;

        if let ResolvedFrame::CrossOrigin { child_idx, .. } = &resolved {
            return self.children[*child_idx]
                .evaluate_json_with_options(js, await_promise, timeout)
                .await
                .map_err(|msg| {
                    if is_eval_timeout_error(&msg) {
                        FrameError::EvaluateTimeout(msg)
                    } else {
                        FrameError::Engine(msg)
                    }
                });
        }

        let effective_timeout = resolve_eval_timeout(await_promise, timeout);
        let url_guard = DocUrlGuard::push(resolved.url());
        let t0 = Instant::now();
        let sync_guard = (!effective_timeout.is_zero())
            .then(|| V8ActionGuard::new(self.frame_isolate_handle(&resolved), effective_timeout));

        let ResolvedFrame::SameOrigin { iframe_chain, .. } = &resolved else {
            unreachable!("cross-origin branch returned early");
        };
        let initial = self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| {
                let main_global = scope.get_current_context().global(scope);
                frame_bridge::with_same_origin_chain(scope, iframe_chain, |cs| {
                    run_initial_eval_json(
                        cs,
                        main_global,
                        PENDING_FRAME_EVAL_PROMISE_KEY,
                        js,
                        await_promise,
                    )
                })
            })
            .ok_or_else(|| {
                FrameError::FrameNotFound(format!("same-origin frame {:?} detached", iframe_chain))
            })?;

        let _sync_fired = sync_guard.is_some_and(V8ActionGuard::finish);
        self.cancel_frame_terminate(&resolved);
        drop(url_guard);

        match initial {
            InitialEvalJsonOutcome::Settled(Ok(val)) => return Ok(val),
            InitialEvalJsonOutcome::Settled(Err(msg)) => return Err(FrameError::Engine(msg)),
            InitialEvalJsonOutcome::Terminated => {
                return Err(FrameError::EvaluateTimeout(format!(
                    "frame evaluate timed out after {}ms",
                    effective_timeout.as_millis()
                )));
            }
            InitialEvalJsonOutcome::Pending => {}
        }

        let rem0 = effective_timeout.saturating_sub(t0.elapsed());
        let mut async_guard = (!rem0.is_zero()).then(|| {
            V8ActionGuard::new(
                self.frame_isolate_handle(&resolved),
                rem0.saturating_add(ASYNC_POLL_WATCHER_GRACE),
            )
        });
        let mut settled: Option<Result<serde_json::Value, String>> = None;
        let mut terminated = false;

        loop {
            let rem = effective_timeout.saturating_sub(t0.elapsed());
            if rem.is_zero() || async_guard.as_ref().is_some_and(V8ActionGuard::was_fired) {
                break;
            }
            let tick_t0 = Instant::now();
            let step = Duration::from_millis(50).min(rem);
            self.pump_frame_event_loop(&resolved, step).await;

            match self.event_loop.runtime_mut().with_scope(|scope| {
                poll_stashed_promise_json(scope, PENDING_FRAME_EVAL_PROMISE_KEY)
            }) {
                PollPromiseJsonOutcome::Fulfilled(v) => {
                    settled = Some(Ok(v));
                    break;
                }
                PollPromiseJsonOutcome::Failed(r) => {
                    settled = Some(Err(r));
                    break;
                }
                PollPromiseJsonOutcome::Terminated => {
                    terminated = true;
                    break;
                }
                PollPromiseJsonOutcome::Pending => {}
            }

            let tick_elapsed = tick_t0.elapsed();
            let rem_after = effective_timeout.saturating_sub(t0.elapsed());
            if tick_elapsed < Duration::from_millis(15) && !rem_after.is_zero() {
                tokio::time::sleep(
                    Duration::from_millis(15)
                        .saturating_sub(tick_elapsed)
                        .min(rem_after),
                )
                .await;
            } else {
                tokio::task::yield_now().await;
            }
        }

        let async_fired = async_guard.take().is_some_and(V8ActionGuard::finish);
        self.cancel_frame_terminate(&resolved);

        let final_outcome = self.event_loop.runtime_mut().with_scope(|scope| {
            let res = if let Some(res) = settled {
                Some(res)
            } else if terminated || async_fired {
                None
            } else {
                match poll_stashed_promise_json(scope, PENDING_FRAME_EVAL_PROMISE_KEY) {
                    PollPromiseJsonOutcome::Fulfilled(v) => Some(Ok(v)),
                    PollPromiseJsonOutcome::Failed(r) => Some(Err(r)),
                    PollPromiseJsonOutcome::Terminated | PollPromiseJsonOutcome::Pending => None,
                }
            };
            clear_pending_frame_promise_on_global(scope);
            res
        });

        match final_outcome {
            Some(Ok(val)) => Ok(val),
            Some(Err(reason)) => Err(FrameError::Engine(reason)),
            None => Err(FrameError::EvaluateTimeout(format!(
                "frame evaluate timed out awaiting Promise after {}ms",
                effective_timeout.as_millis()
            ))),
        }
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
