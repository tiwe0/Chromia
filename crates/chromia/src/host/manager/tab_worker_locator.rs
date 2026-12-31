//! Cancellable tab-worker dispatch for native V8 `evaluate_json`, batch
//! structured `extract`, and all 19 `locator_*` / `handle_*` commands.
//!
//! Keeps `tab_worker.rs` strictly below 800 lines while racing every operation
//! cleanly against tab shutdown and caller cancellation without leaking
//! pending `v8::Promise` slots or poisoning `js_terminated`.

use std::future::Future;
use std::time::Duration;

use tokio::sync::oneshot;

use crate::host::HostError;
use crate::host::manager::tab_handle::{ShutdownChannel, TabCmd};
use crate::host::manager::tab_worker::{
    CROSS_TAB_PUMP_BUDGET, pump_cross_tab_events, refresh_live_meta, sync_http_cookies,
};
use crate::host::manager::tab_worker_interact::InteractCtx;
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

pub(super) enum TabLocatorCmd {
    Count {
        query: LocatorQuery,
        reply: oneshot::Sender<Result<usize, HostError>>,
    },
    Inspect {
        query: LocatorQuery,
        reply: oneshot::Sender<Result<ElementInfo, HostError>>,
    },
    Text {
        query: LocatorQuery,
        reply: oneshot::Sender<Result<String, HostError>>,
    },
    GetAttribute {
        query: LocatorQuery,
        name: String,
        reply: oneshot::Sender<Result<Option<String>, HostError>>,
    },
    BoundingBox {
        query: LocatorQuery,
        reply: oneshot::Sender<Result<Option<BoundingBox>, HostError>>,
    },
    IsVisible {
        query: LocatorQuery,
        reply: oneshot::Sender<Result<bool, HostError>>,
    },
    ScrollIntoView {
        query: LocatorQuery,
        reply: oneshot::Sender<Result<ScrollIntoViewResult, HostError>>,
    },
    Click {
        query: LocatorQuery,
        opts: LocatorClickOptions,
        reply: oneshot::Sender<Result<ClickResult, HostError>>,
    },
    Hover {
        query: LocatorQuery,
        opts: LocatorHoverOptions,
        reply: oneshot::Sender<Result<HoverResult, HostError>>,
    },
    Type {
        query: LocatorQuery,
        opts: LocatorTypeOptions,
        reply: oneshot::Sender<Result<TypeResult, HostError>>,
    },
    Press {
        query: LocatorQuery,
        opts: LocatorPressOptions,
        reply: oneshot::Sender<Result<PressResult, HostError>>,
    },
    SelectOption {
        query: LocatorQuery,
        opts: LocatorSelectOptions,
        reply: oneshot::Sender<Result<SelectOptionResult, HostError>>,
    },
    WaitFor {
        query: LocatorQuery,
        opts: LocatorWaitOptions,
        reply: oneshot::Sender<Result<WaitForResult, HostError>>,
    },
    ResolveHandle {
        query: LocatorQuery,
        reply: oneshot::Sender<Result<ElementHandle, HostError>>,
    },
    HandleIsValid {
        handle: ElementHandle,
        reply: oneshot::Sender<Result<bool, HostError>>,
    },
    HandleInspect {
        handle: ElementHandle,
        reply: oneshot::Sender<Result<ElementInfo, HostError>>,
    },
    HandleScrollIntoView {
        handle: ElementHandle,
        reply: oneshot::Sender<Result<ScrollIntoViewResult, HostError>>,
    },
    HandleClick {
        handle: ElementHandle,
        opts: LocatorClickOptions,
        reply: oneshot::Sender<Result<ClickResult, HostError>>,
    },
    HandleHover {
        handle: ElementHandle,
        opts: LocatorHoverOptions,
        reply: oneshot::Sender<Result<HoverResult, HostError>>,
    },
}

enum WorkerSelect<T> {
    Shutdown,
    CallerClosed,
    Done(Result<T, HostError>),
}

async fn prepare_op(page: &mut crate::Page, ctx: &InteractCtx<'_>) -> bool {
    sync_http_cookies(page, ctx.client).await;
    pump_cross_tab_events(page, ctx.meta, ctx.binding).await;
    page.event_loop().runtime_mut().is_js_terminated()
}

async fn race_op<T, E: Into<HostError>>(
    fut: impl Future<Output = Result<T, E>>,
    shutdown: &ShutdownChannel,
    reply: &mut oneshot::Sender<Result<T, HostError>>,
) -> WorkerSelect<T> {
    tokio::pin!(fut);
    tokio::select! {
        biased;
        _ = shutdown.wait() => WorkerSelect::Shutdown,
        _ = reply.closed() => WorkerSelect::CallerClosed,
        res = &mut fut => WorkerSelect::Done(res.map_err(Into::into)),
    }
}

async fn finish_op<T>(
    page: &mut crate::Page,
    ctx: &InteractCtx<'_>,
    was_terminated: bool,
    clear_eval_slots: bool,
    outcome: WorkerSelect<T>,
    reply: oneshot::Sender<Result<T, HostError>>,
) -> bool {
    match outcome {
        WorkerSelect::Shutdown => {
            page.cancel_all_frame_terminations();
            if clear_eval_slots {
                page.clear_pending_eval_promise();
                page.clear_pending_frame_eval_promise();
            }
            if !was_terminated {
                page.event_loop().runtime_mut().set_js_terminated(false);
            }
            let _ = reply.send(Err(HostError::Cancelled));
            true
        }
        WorkerSelect::CallerClosed => {
            page.cancel_all_frame_terminations();
            if clear_eval_slots {
                page.clear_pending_eval_promise();
                page.clear_pending_frame_eval_promise();
            }
            if !was_terminated {
                page.event_loop().runtime_mut().set_js_terminated(false);
            }
            refresh_live_meta(page, ctx.meta, ctx.binding);
            false
        }
        WorkerSelect::Done(res) => {
            if res.is_ok() && !ctx.shutdown.is_signaled() && !ctx.inbox.is_closed() {
                let _ = page
                    .event_loop()
                    .run_until_idle(CROSS_TAB_PUMP_BUDGET)
                    .await;
                pump_cross_tab_events(page, ctx.meta, ctx.binding).await;
            }
            refresh_live_meta(page, ctx.meta, ctx.binding);
            let _ = reply.send(res);
            false
        }
    }
}

/// Top-level dispatcher for `TabCmd::EvaluateJson`, `TabCmd::Extract`, and
/// `TabCmd::Locator`. Returns `true` iff the worker loop should exit.
pub(super) async fn handle_tab_locator_or_extract_cmd(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    cmd: TabCmd,
) -> bool {
    match cmd {
        TabCmd::EvaluateJson {
            frame,
            js,
            await_promise,
            timeout,
            reply,
        } => handle_tab_eval_json(current, ctx, frame, js, await_promise, timeout, reply).await,
        TabCmd::Extract { spec, reply } => handle_tab_extract(current, ctx, spec, reply).await,
        TabCmd::Locator(lcmd) => handle_tab_locator_cmd(current, ctx, lcmd).await,
        _ => false,
    }
}

pub(super) async fn handle_tab_eval_json(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    frame: Option<FrameTarget>,
    js: String,
    await_promise: bool,
    timeout: Option<Duration>,
    mut reply: oneshot::Sender<Result<serde_json::Value, HostError>>,
) -> bool {
    if reply.is_closed() {
        return false;
    }
    let Some(page) = current.as_mut() else {
        let _ = reply.send(Err(HostError::NoPage));
        return false;
    };
    let was_term = prepare_op(page, ctx).await;

    if let Some(target) = frame {
        let outcome = race_op(
            page.evaluate_json_in_frame(&target, &js, await_promise, timeout),
            ctx.shutdown,
            &mut reply,
        )
        .await;
        return finish_op(page, ctx, was_term, true, outcome, reply).await;
    }

    if !await_promise && timeout.is_none() {
        let res = page.evaluate_json(&js).map_err(HostError::Engine);
        return finish_op(page, ctx, was_term, false, WorkerSelect::Done(res), reply).await;
    }

    let outcome = {
        let fut = page.evaluate_json_with_options(&js, await_promise, timeout);
        tokio::pin!(fut);
        tokio::select! {
            biased;
            _ = ctx.shutdown.wait() => WorkerSelect::Shutdown,
            _ = reply.closed() => WorkerSelect::CallerClosed,
            res = &mut fut => WorkerSelect::Done(res.map_err(|msg| {
                if crate::is_eval_timeout_error(&msg) {
                    HostError::EvaluateTimeout(msg)
                } else {
                    HostError::Engine(msg)
                }
            })),
        }
    };
    finish_op(page, ctx, was_term, true, outcome, reply).await
}

pub(super) async fn handle_tab_extract(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    spec: ExtractSpec,
    mut reply: oneshot::Sender<Result<ExtractResult, HostError>>,
) -> bool {
    if reply.is_closed() {
        return false;
    }
    let Some(page) = current.as_mut() else {
        let _ = reply.send(Err(HostError::NoPage));
        return false;
    };
    let was_term = prepare_op(page, ctx).await;
    let outcome = race_op(page.extract(&spec), ctx.shutdown, &mut reply).await;
    finish_op(page, ctx, was_term, false, outcome, reply).await
}

pub(super) async fn handle_tab_locator_cmd(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    cmd: TabLocatorCmd,
) -> bool {
    macro_rules! run_locator_arm {
        ($reply:ident, $page:ident => $expr:expr) => {{
            if $reply.is_closed() {
                return false;
            }
            let Some($page) = current.as_mut() else {
                let _ = $reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_op($page, ctx).await;
            let outcome = race_op($expr, ctx.shutdown, &mut $reply).await;
            finish_op($page, ctx, was_term, false, outcome, $reply).await
        }};
    }

    match cmd {
        TabLocatorCmd::Count { query, mut reply } => {
            run_locator_arm!(reply, page => page.locator_count(&query))
        }
        TabLocatorCmd::Inspect { query, mut reply } => {
            run_locator_arm!(reply, page => page.locator_inspect(&query))
        }
        TabLocatorCmd::Text { query, mut reply } => {
            run_locator_arm!(reply, page => page.locator_text(&query))
        }
        TabLocatorCmd::GetAttribute {
            query,
            name,
            mut reply,
        } => {
            run_locator_arm!(reply, page => page.locator_get_attribute(&query, &name))
        }
        TabLocatorCmd::BoundingBox { query, mut reply } => {
            run_locator_arm!(reply, page => page.locator_bounding_box(&query))
        }
        TabLocatorCmd::IsVisible { query, mut reply } => {
            run_locator_arm!(reply, page => page.locator_is_visible(&query))
        }
        TabLocatorCmd::ScrollIntoView { query, mut reply } => {
            run_locator_arm!(reply, page => page.locator_scroll_into_view(&query))
        }
        TabLocatorCmd::Click {
            query,
            opts,
            mut reply,
        } => {
            run_locator_arm!(reply, page => page.locator_click(&query, &opts))
        }
        TabLocatorCmd::Hover {
            query,
            opts,
            mut reply,
        } => {
            run_locator_arm!(reply, page => page.locator_hover(&query, &opts))
        }
        TabLocatorCmd::Type {
            query,
            opts,
            mut reply,
        } => {
            run_locator_arm!(reply, page => page.locator_type(&query, &opts))
        }
        TabLocatorCmd::Press {
            query,
            opts,
            mut reply,
        } => {
            run_locator_arm!(reply, page => page.locator_press(&query, &opts))
        }
        TabLocatorCmd::SelectOption {
            query,
            opts,
            mut reply,
        } => {
            run_locator_arm!(reply, page => page.locator_select_option(&query, &opts))
        }
        TabLocatorCmd::WaitFor {
            query,
            opts,
            mut reply,
        } => {
            run_locator_arm!(reply, page => page.locator_wait_for(&query, &opts))
        }
        TabLocatorCmd::ResolveHandle { query, mut reply } => {
            run_locator_arm!(reply, page => page.locator_resolve_handle(&query))
        }
        TabLocatorCmd::HandleIsValid { handle, mut reply } => {
            run_locator_arm!(reply, page => page.handle_is_valid(&handle))
        }
        TabLocatorCmd::HandleInspect { handle, mut reply } => {
            run_locator_arm!(reply, page => page.handle_inspect(&handle))
        }
        TabLocatorCmd::HandleScrollIntoView { handle, mut reply } => {
            run_locator_arm!(reply, page => page.handle_scroll_into_view(&handle))
        }
        TabLocatorCmd::HandleClick {
            handle,
            opts,
            mut reply,
        } => {
            run_locator_arm!(reply, page => page.handle_click(&handle, &opts))
        }
        TabLocatorCmd::HandleHover {
            handle,
            opts,
            mut reply,
        } => {
            run_locator_arm!(reply, page => page.handle_hover(&handle, &opts))
        }
    }
}
