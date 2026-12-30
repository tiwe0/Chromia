//! Cancellable iframe command handlers (`ListFrames`, `FrameEvaluate`,
//! `FrameQueryText`, `FrameClick`, `FrameTypeText`, `FrameScroll`,
//! `FrameWaitFor`) for [`super::tab_worker`].
//!
//! Races every frame operation cleanly against `shutdown.wait()` and
//! `reply.closed()`, preserving the live `Page` and all child iframe realms on
//! error, timeout, or caller cancellation.

use std::future::Future;
use std::time::Duration;

use tokio::sync::oneshot;

use crate::host::HostError;
use crate::host::manager::tab_handle::{ShutdownChannel, TabCmd};
use crate::host::manager::tab_worker::{
    CROSS_TAB_PUMP_BUDGET, pump_cross_tab_events, refresh_live_meta, sync_http_cookies,
};
use crate::host::manager::tab_worker_interact::InteractCtx;
use crate::page_frames::FrameError;

enum FrameSelect<T> {
    Shutdown,
    CallerClosed,
    Done(Result<T, HostError>),
}

async fn prepare_frame_op(page: &mut crate::Page, ctx: &InteractCtx<'_>) -> bool {
    sync_http_cookies(page, ctx.client).await;
    pump_cross_tab_events(page, ctx.meta, ctx.binding).await;
    page.event_loop().runtime_mut().is_js_terminated()
}

async fn race_frame_op<T>(
    fut: impl Future<Output = Result<T, FrameError>>,
    shutdown: &ShutdownChannel,
    reply: &mut oneshot::Sender<Result<T, HostError>>,
) -> FrameSelect<T> {
    tokio::pin!(fut);
    tokio::select! {
        biased;
        _ = shutdown.wait() => FrameSelect::Shutdown,
        _ = reply.closed() => FrameSelect::CallerClosed,
        res = &mut fut => FrameSelect::Done(res.map_err(HostError::from)),
    }
}

async fn finish_frame_op<T>(
    page: &mut crate::Page,
    ctx: &InteractCtx<'_>,
    was_terminated: bool,
    outcome: FrameSelect<T>,
    reply: oneshot::Sender<Result<T, HostError>>,
) -> bool {
    match outcome {
        FrameSelect::Shutdown => {
            page.cancel_all_frame_terminations();
            page.clear_pending_frame_eval_promise();
            if !was_terminated {
                page.event_loop().runtime_mut().set_js_terminated(false);
            }
            let _ = reply.send(Err(HostError::Cancelled));
            true
        }
        FrameSelect::CallerClosed => {
            page.cancel_all_frame_terminations();
            page.clear_pending_frame_eval_promise();
            if !was_terminated {
                page.event_loop().runtime_mut().set_js_terminated(false);
            }
            refresh_live_meta(page, ctx.meta, ctx.binding);
            false
        }
        FrameSelect::Done(res) => {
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

/// Handle any iframe-scoped [`TabCmd`] on the tab worker thread.
/// Returns `true` iff the tab worker loop should exit (shutdown signaled).
pub(super) async fn handle_frame_cmd(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    cmd: TabCmd,
) -> bool {
    match cmd {
        TabCmd::ListFrames { mut reply } => {
            if reply.is_closed() {
                return false;
            }
            let Some(page) = current.as_mut() else {
                let _ = reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_frame_op(page, ctx).await;
            let outcome = race_frame_op(
                async { Ok::<_, FrameError>(page.list_frames_async().await) },
                ctx.shutdown,
                &mut reply,
            )
            .await;
            finish_frame_op(page, ctx, was_term, outcome, reply).await
        }
        TabCmd::FrameEvaluate {
            target,
            js,
            await_promise,
            timeout,
            mut reply,
        } => {
            if reply.is_closed() {
                return false;
            }
            let Some(page) = current.as_mut() else {
                let _ = reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_frame_op(page, ctx).await;
            let eval_timeout = timeout.unwrap_or(if await_promise {
                crate::DEFAULT_EVAL_TIMEOUT
            } else {
                Duration::ZERO
            });
            let outcome = race_frame_op(
                page.frame_evaluate(&target, &js, await_promise, eval_timeout),
                ctx.shutdown,
                &mut reply,
            )
            .await;
            finish_frame_op(page, ctx, was_term, outcome, reply).await
        }
        TabCmd::FrameQueryText {
            target,
            selector,
            mut reply,
        } => {
            if reply.is_closed() {
                return false;
            }
            let Some(page) = current.as_mut() else {
                let _ = reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_frame_op(page, ctx).await;
            let outcome = race_frame_op(
                page.frame_query_text(&target, &selector),
                ctx.shutdown,
                &mut reply,
            )
            .await;
            finish_frame_op(page, ctx, was_term, outcome, reply).await
        }
        TabCmd::FrameClick {
            target,
            opts,
            mut reply,
        } => {
            if reply.is_closed() {
                return false;
            }
            let Some(page) = current.as_mut() else {
                let _ = reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_frame_op(page, ctx).await;
            let outcome =
                race_frame_op(page.frame_click(&target, &opts), ctx.shutdown, &mut reply).await;
            finish_frame_op(page, ctx, was_term, outcome, reply).await
        }
        TabCmd::FrameTypeText {
            target,
            opts,
            mut reply,
        } => {
            if reply.is_closed() {
                return false;
            }
            let Some(page) = current.as_mut() else {
                let _ = reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_frame_op(page, ctx).await;
            let outcome = race_frame_op(
                page.frame_type_text(&target, &opts),
                ctx.shutdown,
                &mut reply,
            )
            .await;
            finish_frame_op(page, ctx, was_term, outcome, reply).await
        }
        TabCmd::FrameScroll {
            target,
            opts,
            mut reply,
        } => {
            if reply.is_closed() {
                return false;
            }
            let Some(page) = current.as_mut() else {
                let _ = reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_frame_op(page, ctx).await;
            let outcome =
                race_frame_op(page.frame_scroll(&target, &opts), ctx.shutdown, &mut reply).await;
            finish_frame_op(page, ctx, was_term, outcome, reply).await
        }
        TabCmd::FrameWaitFor {
            target,
            opts,
            mut reply,
        } => {
            if reply.is_closed() {
                return false;
            }
            let Some(page) = current.as_mut() else {
                let _ = reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_frame_op(page, ctx).await;
            let outcome = race_frame_op(
                page.frame_wait_for(&target, &opts),
                ctx.shutdown,
                &mut reply,
            )
            .await;
            finish_frame_op(page, ctx, was_term, outcome, reply).await
        }
        TabCmd::FrameHover {
            target,
            opts,
            mut reply,
        } => {
            if reply.is_closed() {
                return false;
            }
            let Some(page) = current.as_mut() else {
                let _ = reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_frame_op(page, ctx).await;
            let outcome =
                race_frame_op(page.frame_hover(&target, &opts), ctx.shutdown, &mut reply).await;
            finish_frame_op(page, ctx, was_term, outcome, reply).await
        }
        TabCmd::FramePress {
            target,
            opts,
            mut reply,
        } => {
            if reply.is_closed() {
                return false;
            }
            let Some(page) = current.as_mut() else {
                let _ = reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_frame_op(page, ctx).await;
            let outcome =
                race_frame_op(page.frame_press(&target, &opts), ctx.shutdown, &mut reply).await;
            finish_frame_op(page, ctx, was_term, outcome, reply).await
        }
        TabCmd::FrameSelectOption {
            target,
            opts,
            mut reply,
        } => {
            if reply.is_closed() {
                return false;
            }
            let Some(page) = current.as_mut() else {
                let _ = reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_frame_op(page, ctx).await;
            let outcome = race_frame_op(
                page.frame_select_option(&target, &opts),
                ctx.shutdown,
                &mut reply,
            )
            .await;
            finish_frame_op(page, ctx, was_term, outcome, reply).await
        }
        TabCmd::FrameSetInputFiles {
            target,
            opts,
            mut reply,
        } => {
            if reply.is_closed() {
                return false;
            }
            let Some(page) = current.as_mut() else {
                let _ = reply.send(Err(HostError::NoPage));
                return false;
            };
            let was_term = prepare_frame_op(page, ctx).await;
            let outcome = race_frame_op(
                page.frame_set_input_files(&target, &opts),
                ctx.shutdown,
                &mut reply,
            )
            .await;
            finish_frame_op(page, ctx, was_term, outcome, reply).await
        }
        _ => false,
    }
}
