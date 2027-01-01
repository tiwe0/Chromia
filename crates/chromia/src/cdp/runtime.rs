//! Native V8 CDP Runtime evaluation (`Runtime.evaluate`, `Runtime.callFunctionOn`),
//! re-entrant Promise settlement, isolated world execution, viewport/UA overrides,
//! and minimal valid PNG screenshot synthesis.

use std::time::{Duration, Instant};

use deno_core::v8;
use tokio::sync::mpsc;

use crate::cdp::runtime_hooks::ensure_cdp_hooks_installed;
pub(crate) use crate::cdp::runtime_page::{
    apply_user_agent_override, apply_viewport_override, capture_screenshot_base64,
};
use crate::cdp::runtime_props::{get_properties_in_scope, resolve_call_argument};
use crate::cdp::runtime_state::{
    build_exception_details, delete_pending_promise, get_pending_promise, lookup_handle,
    make_context_desc, origin_from_url, release_handle, release_handle_group, reset_for_reuse,
    serialize_remote_object, stash_pending_promise, with_cdp_state, with_cdp_state_mut,
};
use crate::cdp::runtime_worlds::{
    ensure_isolated_world_in_scope, install_binding_in_scope, lookup_isolated_world,
    remove_binding_in_scope,
};
use crate::cdp::types::{
    CallFunctionOnParams, CdpEventOut, EvaluateParams, EvaluateResult, ExecutionContextDesc,
    GetPropertiesParams, GetPropertiesResult, RemoteObject,
};
use crate::host::HostError;
use crate::js_runtime::webidl::builder::v8_str;
use crate::js_runtime::webidl::dom::spa_loader::written_document;
use crate::page::Page;
use crate::page_eval::DEFAULT_EVAL_TIMEOUT;
use crate::page_persistence::V8DeadlineWatcher;

/// Outcome of the synchronous launch phase of `Runtime.evaluate` /
/// `Runtime.callFunctionOn`. Pending Promises return [`StartEvalOutcome::Pending`]
/// so `tab_worker_cdp` can poll them re-entrantly alongside concurrent CDP commands
/// (e.g. Playwright `page.exposeFunction` binding callbacks!).
pub(crate) enum StartEvalOutcome {
    Settled(Box<Result<EvaluateResult, HostError>>),
    Pending(PendingEvalHandle),
}

impl StartEvalOutcome {
    #[inline]
    fn settled(res: Result<EvaluateResult, HostError>) -> Self {
        Self::Settled(Box::new(res))
    }

    /// This, or the error if it was the end of `page`.
    fn unless_crashed(self, page: &mut Page) -> Self {
        match crash_of(page) {
            Some(error) => Self::settled(Err(error)),
            None => self,
        }
    }
}

/// The error for clients whose page is of no use any more, as its scripts were
/// stopped for good.
pub(crate) fn crash_of(page: &mut Page) -> Option<HostError> {
    let reason = page.memory_error()?;
    Some(HostError::Engine(format!("Target crashed: {reason}")))
}

/// Whether the page shows a document written by a script that is not loaded yet.
pub(crate) fn is_loading(page: &mut Page) -> bool {
    page.event_loop
        .runtime_mut()
        .with_scope(|scope| written_document::is_loading(scope))
}

type V8EvalErr<'s> = (
    Option<v8::Local<'s, v8::Value>>,
    Option<v8::Local<'s, v8::Message>>,
    bool,
);

/// Handle to a stashed pending `v8::Promise` inside `PRIV_CDP_PENDING`.
#[derive(Debug, Clone)]
pub(crate) struct PendingEvalHandle {
    pub(crate) eval_id: u64,
    pub(crate) context_id: i64,
    pub(crate) return_by_value: bool,
    pub(crate) object_group: Option<String>,
    pub(crate) deadline: Instant,
}

/// Attach or detach the page's asynchronous CDP event sink.
pub(crate) fn set_page_event_sink(
    page: &mut Page,
    sink: Option<mpsc::UnboundedSender<CdpEventOut>>,
) {
    let attach = sink.is_some();
    page.event_loop.runtime_mut().with_scope(|scope| {
        with_cdp_state_mut(scope, |st| {
            st.event_sink = sink;
        });
        if attach {
            ensure_cdp_hooks_installed(scope);
        }
    });
}

/// Another document comes into the page: forget the objects of this one that
/// clients know, its isolated worlds and the promises that they wait for.
pub(crate) fn forget_document(page: &mut Page) {
    page.event_loop.runtime_mut().with_scope(reset_for_reuse);
}

/// Initialize this page's default execution context ID (allocated monotonically
/// across navigations by `tab_worker_cdp`).
pub(crate) fn init_page_default_context(page: &mut Page, default_context_id: i64) {
    page.event_loop.runtime_mut().with_scope(|scope| {
        with_cdp_state_mut(scope, |st| {
            st.default_context_id = default_context_id;
            st.active_context_id = default_context_id;
            if st.next_context_id <= default_context_id {
                st.next_context_id = default_context_id + 1;
            }
        });
    });
}

/// Return the next unused execution context ID after any worlds created on `page`.
pub(crate) fn next_context_id_on_page(page: &mut Page) -> i64 {
    page.event_loop
        .runtime_mut()
        .with_scope(|scope| with_cdp_state(scope, |st| st.next_context_id))
}

/// List all live execution contexts (default main world + all isolated worlds).
pub(crate) fn list_execution_contexts(page: &mut Page) -> Vec<ExecutionContextDesc> {
    let origin = origin_from_url(&page.url());
    page.event_loop.runtime_mut().with_scope(|scope| {
        with_cdp_state(scope, |st| {
            let mut out = Vec::with_capacity(1 + st.isolated_worlds.len());
            out.push(make_context_desc(
                st.default_context_id,
                origin,
                String::new(),
                true,
            ));
            let mut worlds: Vec<_> = st.isolated_worlds.values().cloned().collect();
            worlds.sort_by_key(|w| w.id);
            for w in worlds {
                out.push(make_context_desc(w.id, w.origin, w.name, false));
            }
            out
        })
    })
}

/// Create (or return existing) isolated world on `page`.
pub(crate) fn create_isolated_world(
    page: &mut Page,
    world_name: Option<&str>,
    explicit_id: Option<i64>,
) -> Result<(i64, ExecutionContextDesc, bool), HostError> {
    let url = page.url();
    page.event_loop
        .runtime_mut()
        .with_scope(|scope| ensure_isolated_world_in_scope(scope, &url, world_name, explicit_id))
}

/// Install a native V8 binding function (`Runtime.addBinding`).
pub(crate) fn add_binding(
    page: &mut Page,
    name: &str,
    execution_context_id: Option<i64>,
    execution_context_name: Option<&str>,
) -> Result<(), HostError> {
    page.event_loop.runtime_mut().with_scope(|scope| {
        install_binding_in_scope(scope, name, execution_context_id, execution_context_name)
    })
}

/// Remove a binding from main and isolated worlds (`Runtime.removeBinding`).
pub(crate) fn remove_binding(page: &mut Page, name: &str) {
    page.event_loop
        .runtime_mut()
        .with_scope(|scope| remove_binding_in_scope(scope, name));
}

/// Execute an init script inside a named isolated world (creating the world if needed).
pub(crate) fn run_script_in_isolated_world(
    page: &mut Page,
    source: &str,
    world_name: &str,
    explicit_id: Option<i64>,
) -> Result<i64, HostError> {
    let (ctx_id, _, _) = create_isolated_world(page, Some(world_name), explicit_id)?;
    if !source.trim().is_empty() {
        let params = EvaluateParams {
            expression: source.to_string(),
            context_id: Some(ctx_id),
            ..Default::default()
        };
        let _ = start_evaluate(page, &params);
    }
    Ok(ctx_id)
}

/// Read object properties (`Runtime.getProperties`).
pub(crate) fn get_properties(
    page: &mut Page,
    params: &GetPropertiesParams,
) -> Result<GetPropertiesResult, HostError> {
    page.event_loop
        .runtime_mut()
        .with_scope(|scope| get_properties_in_scope(scope, params))
}

/// Release a single `RemoteObject` handle (`Runtime.releaseObject`).
pub(crate) fn release_object(page: &mut Page, object_id: &str) {
    page.event_loop
        .runtime_mut()
        .with_scope(|scope| release_handle(scope, object_id));
}

/// Release all `RemoteObject` handles in `object_group` (`Runtime.releaseObjectGroup`).
pub(crate) fn release_object_group(page: &mut Page, object_group: &str) {
    page.event_loop
        .runtime_mut()
        .with_scope(|scope| release_handle_group(scope, object_group));
}

fn compile_and_run_in_isolated_world<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    world_proxy: v8::Local<'s, v8::Object>,
    scope_ext: v8::Local<'s, v8::Object>,
    expr: &str,
) -> Result<v8::Local<'s, v8::Value>, V8EvalErr<'s>> {
    // Fast path: compile single expression directly via `compile_function` with
    // `context_extensions = [scope_ext]` (zero `eval`, works even under strict CSP).
    let trimmed = expr.trim();
    let expr_no_semi = trimmed.strip_suffix(';').unwrap_or(trimmed);
    let wrapped_expr = format!("return (\n{expr_no_semi}\n);");
    if let Some(src_str) = v8_str(scope, &wrapped_expr) {
        let mut source = v8::script_compiler::Source::new(src_str, None);
        v8::tc_scope!(let tc, scope);
        if let Some(func) = v8::script_compiler::compile_function(
            tc,
            &mut source,
            &[],
            &[scope_ext],
            v8::script_compiler::CompileOptions::NoCompileOptions,
            v8::script_compiler::NoCacheReason::NoReason,
        ) {
            return match func.call(tc, world_proxy.into(), &[]) {
                Some(v) => Ok(v),
                None => Err((tc.exception(), tc.message(), tc.has_terminated())),
            };
        }
    }

    // Multi-statement fallback (e.g. `const a = 1; a + 2;`): run direct `eval`
    // inside a compiled wrapper whose lexical scope is `[scope_ext]`.
    let arg_name = match v8_str(scope, "__cdp_src__") {
        Some(s) => s,
        None => return Err((None, None, false)),
    };
    let eval_body = match v8_str(scope, "return eval(__cdp_src__);") {
        Some(s) => s,
        None => return Err((None, None, false)),
    };
    let expr_v8 = match v8_str(scope, expr) {
        Some(s) => s,
        None => return Err((None, None, false)),
    };
    let mut source = v8::script_compiler::Source::new(eval_body, None);
    v8::tc_scope!(let tc, scope);
    let Some(runner) = v8::script_compiler::compile_function(
        tc,
        &mut source,
        &[arg_name],
        &[scope_ext],
        v8::script_compiler::CompileOptions::NoCompileOptions,
        v8::script_compiler::NoCacheReason::NoReason,
    ) else {
        return Err((tc.exception(), tc.message(), tc.has_terminated()));
    };
    match runner.call(tc, world_proxy.into(), &[expr_v8.into()]) {
        Some(v) => Ok(v),
        None => Err((tc.exception(), tc.message(), tc.has_terminated())),
    }
}

fn compile_and_run_in_main_world<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    expr: &str,
) -> Result<v8::Local<'s, v8::Value>, V8EvalErr<'s>> {
    let Some(src_str) = v8_str(scope, expr) else {
        return Err((None, None, false));
    };
    v8::tc_scope!(let tc, scope);
    let Some(script) = v8::Script::compile(tc, src_str, None) else {
        return Err((tc.exception(), tc.message(), tc.has_terminated()));
    };
    match script.run(tc) {
        Some(v) => Ok(v),
        None => Err((tc.exception(), tc.message(), tc.has_terminated())),
    }
}

fn finalize_value_or_promise(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    await_promise: bool,
    return_by_value: bool,
    object_group: Option<&str>,
    context_id: i64,
    deadline: Instant,
) -> StartEvalOutcome {
    if await_promise && let Ok(promise) = v8::Local::<v8::Promise>::try_from(val) {
        match promise.state() {
            v8::PromiseState::Fulfilled => {
                let res = promise.result(scope);
                let ro =
                    serialize_remote_object(scope, res, return_by_value, object_group, context_id);
                return StartEvalOutcome::settled(ro.map(|result| EvaluateResult {
                    result,
                    exception_details: None,
                }));
            }
            v8::PromiseState::Rejected => {
                promise.mark_as_handled();
                let reason = promise.result(scope);
                let details = build_exception_details(
                    scope,
                    reason,
                    None,
                    "Uncaught (in promise)",
                    context_id,
                );
                let ro = serialize_remote_object(scope, reason, false, object_group, context_id)
                    .unwrap_or_else(|_| RemoteObject::undefined());
                return StartEvalOutcome::settled(Ok(EvaluateResult {
                    result: ro,
                    exception_details: Some(details),
                }));
            }
            v8::PromiseState::Pending => {
                promise.mark_as_handled();
                match stash_pending_promise(scope, promise) {
                    Ok(eval_id) => {
                        return StartEvalOutcome::Pending(PendingEvalHandle {
                            eval_id,
                            context_id,
                            return_by_value,
                            object_group: object_group.map(str::to_string),
                            deadline,
                        });
                    }
                    Err(e) => return StartEvalOutcome::settled(Err(e)),
                }
            }
        }
    }

    let ro = serialize_remote_object(scope, val, return_by_value, object_group, context_id);
    StartEvalOutcome::settled(ro.map(|result| EvaluateResult {
        result,
        exception_details: None,
    }))
}

fn resolve_timeout(await_promise: bool, timeout_ms: Option<u64>) -> Duration {
    match timeout_ms {
        Some(ms) if ms > 0 => Duration::from_millis(ms),
        _ if await_promise => DEFAULT_EVAL_TIMEOUT,
        _ => Duration::from_secs(10),
    }
}

/// Start `Runtime.evaluate` synchronously. Returns [`StartEvalOutcome::Pending`]
/// if `await_promise` is true and the returned Promise has not yet settled.
pub(crate) fn start_evaluate(page: &mut Page, params: &EvaluateParams) -> StartEvalOutcome {
    page.event_loop.runtime_mut().drain_cross_tab_events();

    let timeout = resolve_timeout(params.await_promise, params.timeout_ms);
    let deadline = Instant::now() + timeout;
    let watcher = V8DeadlineWatcher::new(page.event_loop.runtime_mut().isolate_handle(), timeout);

    let outcome = page.event_loop.runtime_mut().with_scope(|scope| {
        let default_ctx_id = with_cdp_state(scope, |st| st.default_context_id);
        let target_ctx_id = params.context_id.unwrap_or(default_ctx_id);
        let iso_world = if target_ctx_id == default_ctx_id {
            None
        } else {
            match lookup_isolated_world(scope, target_ctx_id) {
                Some((_, proxy, scope_ext)) => Some((proxy, scope_ext)),
                None => {
                    return StartEvalOutcome::settled(Err(HostError::InvalidConfig(format!(
                        "Cannot find context with specified id {target_ctx_id}"
                    ))));
                }
            }
        };

        let prev_active = with_cdp_state_mut(scope, |st| {
            let old = st.active_context_id;
            st.active_context_id = target_ctx_id;
            old
        });

        let eval_res = match iso_world {
            Some((proxy, scope_ext)) => {
                compile_and_run_in_isolated_world(scope, proxy, scope_ext, &params.expression)
            }
            None => compile_and_run_in_main_world(scope, &params.expression),
        };

        with_cdp_state_mut(scope, |st| st.active_context_id = prev_active);

        match eval_res {
            Ok(val) => finalize_value_or_promise(
                scope,
                val,
                params.await_promise,
                params.return_by_value,
                params.object_group.as_deref(),
                target_ctx_id,
                deadline,
            ),
            Err((exc_opt, msg_opt, terminated)) => {
                if terminated {
                    return StartEvalOutcome::settled(Err(HostError::EvaluateTimeout(format!(
                        "evaluate timed out after {}ms",
                        timeout.as_millis()
                    ))));
                }
                let exc = exc_opt.unwrap_or_else(|| {
                    v8_str(scope, "Script evaluation failed")
                        .map(|s| v8::Exception::error(scope, s))
                        .unwrap_or_else(|| v8::undefined(scope).into())
                });
                let details =
                    build_exception_details(scope, exc, msg_opt, "Uncaught", target_ctx_id);
                let ro = serialize_remote_object(
                    scope,
                    exc,
                    false,
                    params.object_group.as_deref(),
                    target_ctx_id,
                )
                .unwrap_or_else(|_| RemoteObject::undefined());
                StartEvalOutcome::settled(Ok(EvaluateResult {
                    result: ro,
                    exception_details: Some(details),
                }))
            }
        }
    });

    let _ = watcher.stop_and_was_fired();
    page.event_loop.runtime_mut().cancel_terminate_execution();
    outcome.unless_crashed(page)
}

/// Start `Runtime.callFunctionOn` synchronously.
pub(crate) fn start_call_function_on(
    page: &mut Page,
    params: &CallFunctionOnParams,
) -> StartEvalOutcome {
    page.event_loop.runtime_mut().drain_cross_tab_events();

    let timeout = resolve_timeout(params.await_promise, params.timeout_ms);
    let deadline = Instant::now() + timeout;
    let watcher = V8DeadlineWatcher::new(page.event_loop.runtime_mut().isolate_handle(), timeout);

    let outcome = page.event_loop.runtime_mut().with_scope(|scope| {
        let default_ctx_id = with_cdp_state(scope, |st| st.default_context_id);
        let (receiver, target_ctx_id) = if let Some(ref oid) = params.object_id {
            match lookup_handle(scope, oid) {
                Some((val, meta)) => {
                    let cid = params.execution_context_id.unwrap_or(meta.context_id);
                    (val, cid)
                }
                None => {
                    return StartEvalOutcome::settled(Err(HostError::ElementNotFound(format!(
                        "Could not find object with given id '{oid}'"
                    ))));
                }
            }
        } else {
            let cid = params.execution_context_id.unwrap_or(default_ctx_id);
            if cid == default_ctx_id {
                (scope.get_current_context().global(scope).into(), cid)
            } else if let Some((_, proxy, _)) = lookup_isolated_world(scope, cid) {
                (proxy.into(), cid)
            } else {
                return StartEvalOutcome::settled(Err(HostError::InvalidConfig(format!(
                    "Cannot find context with specified id {cid}"
                ))));
            }
        };

        let iso_world = if target_ctx_id == default_ctx_id {
            None
        } else {
            match lookup_isolated_world(scope, target_ctx_id) {
                Some((_, proxy, scope_ext)) => Some((proxy, scope_ext)),
                None => {
                    return StartEvalOutcome::settled(Err(HostError::InvalidConfig(format!(
                        "Cannot find context with specified id {target_ctx_id}"
                    ))));
                }
            }
        };

        let mut call_args = Vec::with_capacity(params.arguments.len());
        for arg in &params.arguments {
            match resolve_call_argument(scope, arg) {
                Ok(v) => call_args.push(v),
                Err(e) => return StartEvalOutcome::settled(Err(e)),
            }
        }

        let prev_active = with_cdp_state_mut(scope, |st| {
            let old = st.active_context_id;
            st.active_context_id = target_ctx_id;
            old
        });

        let trimmed_fn = params.function_declaration.trim();
        let fn_no_semi = trimmed_fn.strip_suffix(';').unwrap_or(trimmed_fn);
        let fn_expr = format!("(\n{fn_no_semi}\n)");
        let compiled_fn = match iso_world {
            Some((proxy, scope_ext)) => {
                compile_and_run_in_isolated_world(scope, proxy, scope_ext, &fn_expr)
            }
            None => compile_and_run_in_main_world(scope, &fn_expr),
        };

        let invoke_res = match compiled_fn {
            Ok(fn_val) => match v8::Local::<v8::Function>::try_from(fn_val) {
                Ok(func) => {
                    v8::tc_scope!(let tc, scope);
                    match func.call(tc, receiver, &call_args) {
                        Some(v) => Ok(v),
                        None => Err((tc.exception(), tc.message(), tc.has_terminated())),
                    }
                }
                Err(_) => {
                    with_cdp_state_mut(scope, |st| st.active_context_id = prev_active);
                    return StartEvalOutcome::settled(Err(HostError::InvalidConfig(
                        "functionDeclaration did not evaluate to a function".into(),
                    )));
                }
            },
            Err(e) => Err(e),
        };

        with_cdp_state_mut(scope, |st| st.active_context_id = prev_active);

        match invoke_res {
            Ok(val) => finalize_value_or_promise(
                scope,
                val,
                params.await_promise,
                params.return_by_value,
                params.object_group.as_deref(),
                target_ctx_id,
                deadline,
            ),
            Err((exc_opt, msg_opt, terminated)) => {
                if terminated {
                    return StartEvalOutcome::settled(Err(HostError::EvaluateTimeout(format!(
                        "callFunctionOn timed out after {}ms",
                        timeout.as_millis()
                    ))));
                }
                let exc = exc_opt.unwrap_or_else(|| {
                    v8_str(scope, "Function call failed")
                        .map(|s| v8::Exception::error(scope, s))
                        .unwrap_or_else(|| v8::undefined(scope).into())
                });
                let details =
                    build_exception_details(scope, exc, msg_opt, "Uncaught", target_ctx_id);
                let ro = serialize_remote_object(
                    scope,
                    exc,
                    false,
                    params.object_group.as_deref(),
                    target_ctx_id,
                )
                .unwrap_or_else(|_| RemoteObject::undefined());
                StartEvalOutcome::settled(Ok(EvaluateResult {
                    result: ro,
                    exception_details: Some(details),
                }))
            }
        }
    });

    let _ = watcher.stop_and_was_fired();
    page.event_loop.runtime_mut().cancel_terminate_execution();
    outcome.unless_crashed(page)
}

/// Poll one stashed pending Promise handle. Returns `Some(res)` and deletes the
/// stashed Promise once settled, or `None` while still pending.
pub(crate) fn poll_pending_eval(
    page: &mut Page,
    handle: &PendingEvalHandle,
) -> Option<Result<EvaluateResult, HostError>> {
    if let Some(error) = crash_of(page) {
        return Some(Err(error));
    }
    page.event_loop.runtime_mut().with_scope(|scope| {
        let Some(promise) = get_pending_promise(scope, handle.eval_id) else {
            return Some(Err(HostError::Engine("pending CDP promise missing".into())));
        };
        match promise.state() {
            v8::PromiseState::Pending => None,
            v8::PromiseState::Fulfilled => {
                let res = promise.result(scope);
                delete_pending_promise(scope, handle.eval_id);
                let ro = serialize_remote_object(
                    scope,
                    res,
                    handle.return_by_value,
                    handle.object_group.as_deref(),
                    handle.context_id,
                );
                Some(ro.map(|result| EvaluateResult {
                    result,
                    exception_details: None,
                }))
            }
            v8::PromiseState::Rejected => {
                promise.mark_as_handled();
                let reason = promise.result(scope);
                delete_pending_promise(scope, handle.eval_id);
                let details = build_exception_details(
                    scope,
                    reason,
                    None,
                    "Uncaught (in promise)",
                    handle.context_id,
                );
                let ro = serialize_remote_object(
                    scope,
                    reason,
                    false,
                    handle.object_group.as_deref(),
                    handle.context_id,
                )
                .unwrap_or_else(|_| RemoteObject::undefined());
                Some(Ok(EvaluateResult {
                    result: ro,
                    exception_details: Some(details),
                }))
            }
        }
    })
}

/// Remove a stashed pending Promise handle on timeout or caller drop.
pub(crate) fn cancel_pending_eval(page: &mut Page, eval_id: u64) {
    page.event_loop
        .runtime_mut()
        .with_scope(|scope| delete_pending_promise(scope, eval_id));
}

async fn await_pending_locally(
    page: &mut Page,
    handle: PendingEvalHandle,
) -> Result<EvaluateResult, HostError> {
    loop {
        if let Some(res) = poll_pending_eval(page, &handle) {
            return res;
        }
        let rem = handle.deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            cancel_pending_eval(page, handle.eval_id);
            return Err(HostError::EvaluateTimeout(
                "evaluate timed out awaiting Promise".into(),
            ));
        }
        let step = Duration::from_millis(25).min(rem);
        let _ = page.event_loop.run_until_idle(step).await;
        page.event_loop.runtime_mut().drain_cross_tab_events();
        if let Some(res) = poll_pending_eval(page, &handle) {
            return res;
        }
        let rem_after = handle.deadline.saturating_duration_since(Instant::now());
        if !rem_after.is_zero() {
            tokio::time::sleep(Duration::from_millis(10).min(rem_after)).await;
        }
    }
}

/// Full async `Runtime.evaluate` helper for direct [`Page`] callers.
pub async fn evaluate(
    page: &mut Page,
    params: &EvaluateParams,
) -> Result<EvaluateResult, HostError> {
    match start_evaluate(page, params) {
        StartEvalOutcome::Settled(res) => *res,
        StartEvalOutcome::Pending(handle) => await_pending_locally(page, handle).await,
    }
}

/// Full async `Runtime.callFunctionOn` helper for direct [`Page`] callers.
pub async fn call_function_on(
    page: &mut Page,
    params: &CallFunctionOnParams,
) -> Result<EvaluateResult, HostError> {
    match start_call_function_on(page, params) {
        StartEvalOutcome::Settled(res) => *res,
        StartEvalOutcome::Pending(handle) => await_pending_locally(page, handle).await,
    }
}
