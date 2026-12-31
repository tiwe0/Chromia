//! Unified main-document and same-origin/cross-origin iframe realm dispatch
//! helpers for [`crate::page_locator`].
//!
//! Bridges `Page` locator & `ElementHandle` execution seamlessly across the
//! top-level document and any [`FrameTarget`] (same-origin native `v8::Context`
//! or isolated cross-origin [`crate::iframe::ChildIframe`]) while keeping
//! `page.rs` strictly untouched (net Δ = 0).

use std::time::Duration;

use deno_core::v8;

use crate::js_runtime::internal_state::PendingNavigation;
use crate::page::Page;
use crate::page_frames::{FrameTarget, ResolvedFrame};
use crate::page_locator::LocatorError;

/// Resolved execution realm for a locator or [`crate::ElementHandle`] call.
#[derive(Debug, Clone)]
pub(crate) enum LocatorRealm {
    Main,
    Frame(ResolvedFrame),
}

impl LocatorRealm {
    pub(crate) fn viewport_offset(&self) -> (f64, f64) {
        match self {
            Self::Main => (0.0, 0.0),
            Self::Frame(resolved) => resolved.viewport_offset(),
        }
    }
}

impl Page {
    /// Resolve an optional [`FrameTarget`] into a concrete [`LocatorRealm`].
    pub(crate) async fn resolve_locator_realm(
        &mut self,
        frame: Option<&FrameTarget>,
    ) -> Result<LocatorRealm, LocatorError> {
        match frame {
            None => {
                crate::js_runtime::module_loader::set_document_url(&self.url);
                self.event_loop.runtime_mut().drain_cross_tab_events();
                Ok(LocatorRealm::Main)
            }
            Some(target) => Ok(LocatorRealm::Frame(self.resolve_frame_async(target).await?)),
        }
    }

    /// Execute closure `f` inside `realm`'s active V8 scope.
    pub(crate) fn with_locator_scope<R>(
        &mut self,
        realm: &LocatorRealm,
        f: impl FnOnce(&mut v8::PinScope<'_, '_>) -> R,
    ) -> Result<R, LocatorError> {
        match realm {
            LocatorRealm::Main => {
                crate::js_runtime::module_loader::set_document_url(&self.url);
                Ok(self.event_loop.runtime_mut().with_scope(f))
            }
            LocatorRealm::Frame(resolved) => Ok(self.with_frame_scope(resolved, f)?),
        }
    }

    /// Execute a fallible closure `f` inside `realm`'s active V8 scope and
    /// flatten its [`LocatorError`].
    pub(crate) fn try_in_locator_scope<R>(
        &mut self,
        realm: &LocatorRealm,
        f: impl FnOnce(&mut v8::PinScope<'_, '_>) -> Result<R, LocatorError>,
    ) -> Result<R, LocatorError> {
        self.with_locator_scope(realm, f)?
    }

    /// Pause the background ambient humanize loop inside `realm`.
    pub(crate) fn pause_locator_ambient_humanize(&mut self, realm: &LocatorRealm) {
        let _ = self.with_locator_scope(realm, crate::stealth::humanize::pause_ambient_cycle);
    }

    /// Return the `v8::IsolateHandle` backing `realm` for `V8ActionGuard`.
    pub(crate) fn locator_isolate_handle(&mut self, realm: &LocatorRealm) -> v8::IsolateHandle {
        match realm {
            LocatorRealm::Main => self.event_loop.runtime_mut().isolate_handle(),
            LocatorRealm::Frame(resolved) => self.frame_isolate_handle(resolved),
        }
    }

    /// Cancel any active V8 termination flag on `realm`'s isolate.
    pub(crate) fn cancel_locator_terminate(&mut self, realm: &LocatorRealm) {
        match realm {
            LocatorRealm::Main => self.event_loop.runtime_mut().cancel_terminate_execution(),
            LocatorRealm::Frame(resolved) => self.cancel_frame_terminate(resolved),
        }
    }

    /// Pump `realm`'s event loop for up to `step`.
    pub(crate) async fn pump_locator_event_loop(&mut self, realm: &LocatorRealm, step: Duration) {
        match realm {
            LocatorRealm::Main => {
                let _ = self.event_loop.run_until_idle(step).await;
                self.event_loop.runtime_mut().drain_cross_tab_events();
            }
            LocatorRealm::Frame(resolved) => self.pump_frame_event_loop(resolved, step).await,
        }
    }

    pub(crate) fn take_locator_pending_nav(
        &mut self,
        realm: &LocatorRealm,
    ) -> Option<PendingNavigation> {
        match realm {
            LocatorRealm::Main => self.event_loop.runtime_mut().take_pending_navigation(),
            LocatorRealm::Frame(resolved) => self.take_frame_pending_nav(resolved),
        }
    }

    pub(crate) fn locator_nav_pending(&mut self, realm: &LocatorRealm) -> bool {
        match realm {
            LocatorRealm::Main => self.event_loop.runtime_mut().nav_pending(),
            LocatorRealm::Frame(resolved) => self.frame_nav_pending(resolved),
        }
    }

    pub(crate) fn set_locator_pending_nav(&mut self, realm: &LocatorRealm, nav: PendingNavigation) {
        match realm {
            LocatorRealm::Main => self.event_loop.runtime_mut().set_pending_navigation(nav),
            LocatorRealm::Frame(resolved) => self.set_frame_pending_nav(resolved, nav),
        }
    }

    /// Run a humanized Sigma-Lognormal pointer trajectory inside `realm`.
    pub(crate) async fn run_locator_mouse_stroke(
        &mut self,
        realm: &LocatorRealm,
        x: f64,
        y: f64,
        width: f64,
    ) -> Result<usize, LocatorError> {
        let steps = self.with_locator_scope(realm, |scope| {
            crate::stealth::humanize::actions::plan_mouse_stroke(scope, x, y, width)
        })?;
        let count = steps.len();
        for (px, py, mx, my, delay_ms) in steps {
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            self.with_locator_scope(realm, |scope| {
                crate::stealth::humanize::actions::dispatch_move_step(scope, px, py, mx, my);
            })?;
        }
        Ok(count)
    }
}
