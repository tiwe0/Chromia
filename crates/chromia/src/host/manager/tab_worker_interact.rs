//! Cancellable high-level interaction execution helpers (`click`, `type_text`,
//! `scroll`, `wait_for`, `hover`, `press`, `select_option`) for
//! [`super::tab_worker`].
//!
//! Kept in a dedicated submodule so `tab_worker.rs` stays well below 800 lines
//! while ensuring every interaction races cleanly against tab `shutdown` and
//! caller `reply.closed()` without poisoning the V8 isolate or discarding the
//! live `Page` on error/timeout/cancel.

use std::future::Future;
use std::sync::RwLock;

use tokio::sync::oneshot;

use crate::host::HostError;
use crate::host::manager::tab_handle::{ShutdownChannel, TabCmd, TabMetaSnapshot};
use crate::host::manager::tab_worker::{
    CROSS_TAB_PUMP_BUDGET, pump_cross_tab_events, refresh_live_meta, sync_http_cookies,
};
use crate::net::HttpClient;
use crate::page_files::{SetInputFilesOptions, SetInputFilesResult};
use crate::page_interact::{
    ClickOptions, ClickResult, HoverOptions, HoverResult, InteractError, PressOptions, PressResult,
    ScrollOptions, ScrollResult, SelectOptionOptions, SelectOptionResult, TypeOptions, TypeResult,
    WaitForOptions, WaitForResult,
};
use crate::tab_context::{TabContextBinding, TabInbox};

/// Borrowed tab-worker context passed into interaction handlers.
pub(super) struct InteractCtx<'a> {
    pub(super) client: &'a HttpClient,
    pub(super) meta: &'a RwLock<TabMetaSnapshot>,
    pub(super) binding: &'a TabContextBinding,
    pub(super) inbox: &'a TabInbox,
    pub(super) shutdown: &'a ShutdownChannel,
}

impl<'a> InteractCtx<'a> {
    pub(super) fn new(
        client: &'a HttpClient,
        meta: &'a RwLock<TabMetaSnapshot>,
        binding: &'a TabContextBinding,
        inbox: &'a TabInbox,
        shutdown: &'a ShutdownChannel,
    ) -> Self {
        Self {
            client,
            meta,
            binding,
            inbox,
            shutdown,
        }
    }
}

enum InteractSelect<T> {
    Shutdown,
    CallerClosed,
    Done(Result<T, HostError>),
}

async fn prepare_interact(page: &mut crate::Page, ctx: &InteractCtx<'_>) -> bool {
    sync_http_cookies(page, ctx.client).await;
    pump_cross_tab_events(page, ctx.meta, ctx.binding).await;
    page.event_loop().runtime_mut().is_js_terminated()
}

async fn race_interact<T>(
    fut: impl Future<Output = Result<T, InteractError>>,
    shutdown: &ShutdownChannel,
    reply: &mut oneshot::Sender<Result<T, HostError>>,
) -> InteractSelect<T> {
    tokio::pin!(fut);
    tokio::select! {
        biased;
        _ = shutdown.wait() => InteractSelect::Shutdown,
        _ = reply.closed() => InteractSelect::CallerClosed,
        res = &mut fut => InteractSelect::Done(res.map_err(HostError::from)),
    }
}

async fn finish_interact<T>(
    page: &mut crate::Page,
    ctx: &InteractCtx<'_>,
    was_terminated: bool,
    outcome: InteractSelect<T>,
    reply: oneshot::Sender<Result<T, HostError>>,
) -> bool {
    match outcome {
        InteractSelect::Shutdown => {
            page.event_loop().runtime_mut().cancel_terminate_execution();
            if !was_terminated {
                page.event_loop().runtime_mut().set_js_terminated(false);
            }
            let _ = reply.send(Err(HostError::Cancelled));
            true
        }
        InteractSelect::CallerClosed => {
            // Interaction future was dropped (stopping & joining any active
            // `V8DeadlineWatcher` inside `wait_for_spa`); clear termination so
            // the preserved `Page` stays healthy for subsequent commands.
            page.event_loop().runtime_mut().cancel_terminate_execution();
            if !was_terminated {
                page.event_loop().runtime_mut().set_js_terminated(false);
            }
            refresh_live_meta(page, ctx.meta, ctx.binding);
            false
        }
        InteractSelect::Done(res) => {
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

pub(super) async fn handle_interact_cmd(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    cmd: TabCmd,
) -> bool {
    match cmd {
        TabCmd::Click { opts, reply } => handle_click(current, ctx, opts, reply).await,
        TabCmd::TypeText { opts, reply } => handle_type_text(current, ctx, opts, reply).await,
        TabCmd::Scroll { opts, reply } => handle_scroll(current, ctx, opts, reply).await,
        TabCmd::WaitFor { opts, reply } => handle_wait_for(current, ctx, opts, reply).await,
        TabCmd::Hover { opts, reply } => handle_hover(current, ctx, opts, reply).await,
        TabCmd::Press { opts, reply } => handle_press(current, ctx, opts, reply).await,
        TabCmd::SelectOption { opts, reply } => {
            handle_select_option(current, ctx, opts, reply).await
        }
        TabCmd::SetInputFiles { opts, reply } => {
            handle_set_input_files(current, ctx, opts, reply).await
        }
        _ => false,
    }
}

async fn handle_click(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    opts: ClickOptions,
    mut reply: oneshot::Sender<Result<ClickResult, HostError>>,
) -> bool {
    if reply.is_closed() {
        return false;
    }
    let Some(page) = current.as_mut() else {
        let _ = reply.send(Err(HostError::NoPage));
        return false;
    };
    let was_terminated = prepare_interact(page, ctx).await;
    let outcome = race_interact(page.click(&opts), ctx.shutdown, &mut reply).await;
    finish_interact(page, ctx, was_terminated, outcome, reply).await
}

async fn handle_type_text(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    opts: TypeOptions,
    mut reply: oneshot::Sender<Result<TypeResult, HostError>>,
) -> bool {
    if reply.is_closed() {
        return false;
    }
    let Some(page) = current.as_mut() else {
        let _ = reply.send(Err(HostError::NoPage));
        return false;
    };
    let was_terminated = prepare_interact(page, ctx).await;
    let outcome = race_interact(page.type_text(&opts), ctx.shutdown, &mut reply).await;
    finish_interact(page, ctx, was_terminated, outcome, reply).await
}

async fn handle_scroll(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    opts: ScrollOptions,
    mut reply: oneshot::Sender<Result<ScrollResult, HostError>>,
) -> bool {
    if reply.is_closed() {
        return false;
    }
    let Some(page) = current.as_mut() else {
        let _ = reply.send(Err(HostError::NoPage));
        return false;
    };
    let was_terminated = prepare_interact(page, ctx).await;
    let outcome = race_interact(page.scroll(&opts), ctx.shutdown, &mut reply).await;
    finish_interact(page, ctx, was_terminated, outcome, reply).await
}

async fn handle_wait_for(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    opts: WaitForOptions,
    mut reply: oneshot::Sender<Result<WaitForResult, HostError>>,
) -> bool {
    if reply.is_closed() {
        return false;
    }
    let Some(page) = current.as_mut() else {
        let _ = reply.send(Err(HostError::NoPage));
        return false;
    };
    let was_terminated = prepare_interact(page, ctx).await;
    let outcome = race_interact(page.wait_for(&opts), ctx.shutdown, &mut reply).await;
    finish_interact(page, ctx, was_terminated, outcome, reply).await
}

async fn handle_hover(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    opts: HoverOptions,
    mut reply: oneshot::Sender<Result<HoverResult, HostError>>,
) -> bool {
    if reply.is_closed() {
        return false;
    }
    let Some(page) = current.as_mut() else {
        let _ = reply.send(Err(HostError::NoPage));
        return false;
    };
    let was_terminated = prepare_interact(page, ctx).await;
    let outcome = race_interact(page.hover(&opts), ctx.shutdown, &mut reply).await;
    finish_interact(page, ctx, was_terminated, outcome, reply).await
}

async fn handle_press(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    opts: PressOptions,
    mut reply: oneshot::Sender<Result<PressResult, HostError>>,
) -> bool {
    if reply.is_closed() {
        return false;
    }
    let Some(page) = current.as_mut() else {
        let _ = reply.send(Err(HostError::NoPage));
        return false;
    };
    let was_terminated = prepare_interact(page, ctx).await;
    let outcome = race_interact(page.press(&opts), ctx.shutdown, &mut reply).await;
    finish_interact(page, ctx, was_terminated, outcome, reply).await
}

async fn handle_select_option(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    opts: SelectOptionOptions,
    mut reply: oneshot::Sender<Result<SelectOptionResult, HostError>>,
) -> bool {
    if reply.is_closed() {
        return false;
    }
    let Some(page) = current.as_mut() else {
        let _ = reply.send(Err(HostError::NoPage));
        return false;
    };
    let was_terminated = prepare_interact(page, ctx).await;
    let outcome = race_interact(page.select_option(&opts), ctx.shutdown, &mut reply).await;
    finish_interact(page, ctx, was_terminated, outcome, reply).await
}

async fn handle_set_input_files(
    current: &mut Option<crate::Page>,
    ctx: &InteractCtx<'_>,
    opts: SetInputFilesOptions,
    mut reply: oneshot::Sender<Result<SetInputFilesResult, HostError>>,
) -> bool {
    if reply.is_closed() {
        return false;
    }
    let Some(page) = current.as_mut() else {
        let _ = reply.send(Err(HostError::NoPage));
        return false;
    };
    let was_terminated = prepare_interact(page, ctx).await;
    let outcome = race_interact(page.set_input_files(&opts), ctx.shutdown, &mut reply).await;
    finish_interact(page, ctx, was_terminated, outcome, reply).await
}
