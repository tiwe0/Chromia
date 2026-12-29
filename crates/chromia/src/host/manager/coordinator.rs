//! Non-blocking [`TabHostCallbacks`] bridge (`InstanceCoordinator`) connecting
//! JS `window.open()`, `window.close()`, and `popup.focus()` in
//! [`SharedBrowserContext`] to per-tab [`TabHandle`] OS threads.
//!
//! Holds `Weak<InstanceInner>` so teardown never forms an `Arc` cycle.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use url::Url;

use crate::host::manager::handle::InstanceInner;
use crate::tab_context::{TabHostCallbacks, WindowOpenRequest};

/// Non-blocking host callback bridge registered on [`crate::tab_context::SharedBrowserContext`].
pub(super) struct InstanceCoordinator {
    inner: Weak<InstanceInner>,
}

impl InstanceCoordinator {
    pub(super) fn new(inner: Weak<InstanceInner>) -> Arc<Self> {
        Arc::new(Self { inner })
    }
}

impl std::fmt::Debug for InstanceCoordinator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstanceCoordinator")
            .field("alive", &self.inner.strong_count().gt(&0))
            .finish()
    }
}

impl TabHostCallbacks for InstanceCoordinator {
    fn on_window_open(&self, req: WindowOpenRequest) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        if inner.shutting_down.load(Ordering::SeqCst) {
            return;
        }

        let resolved_http = resolve_popup_url(&inner, &req);

        if req.reused_existing {
            let existing = {
                let state = inner.state.read().unwrap_or_else(|e| e.into_inner());
                state.tabs.get(&req.target_tab_id).cloned()
            };
            if let (Some(tab), Some(url)) = (existing, resolved_http) {
                tab.enqueue_background_navigate(url, 3);
            }
            return;
        }

        let Some(inbox) = inner.context.get_inbox(&req.target_tab_id) else {
            return;
        };
        let initial_name = if req.target_name == "_blank" || req.target_name.is_empty() {
            None
        } else {
            Some(req.target_name.clone())
        };
        let Ok(tab) = inner.spawn_tab_from_inbox(inbox, initial_name) else {
            inner.context.mark_tab_closed(&req.target_tab_id);
            return;
        };

        {
            let mut state = inner.state.write().unwrap_or_else(|e| e.into_inner());
            if inner.shutting_down.load(Ordering::SeqCst) {
                drop(state);
                inner.context.mark_tab_closed(tab.id());
                tab.signal_shutdown();
                inner.tokio_handle.spawn(async move {
                    tab.shutdown_and_join().await;
                });
                return;
            }
            state
                .tabs
                .insert(req.target_tab_id.clone(), Arc::clone(&tab));
            if state.active_tab_id.is_none() {
                state.active_tab_id = Some(req.target_tab_id.clone());
            }
        }

        // Enqueue non-blocking load immediately so buffered `postMessage`s
        // deliver as soon as the popup V8 isolate initializes.
        if let Some(url) = resolved_http {
            tab.enqueue_background_navigate(url, 3);
        } else {
            tab.enqueue_background_blank("about:blank".to_string());
        }
    }

    fn on_tab_close(&self, tab_id: &str) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let removed = {
            let mut state = inner.state.write().unwrap_or_else(|e| e.into_inner());
            let removed = state.tabs.remove(tab_id);
            if state.active_tab_id.as_deref() == Some(tab_id) {
                state.active_tab_id = InstanceInner::pick_next_active_tab(&state.tabs);
            }
            removed
        };
        if let Some(tab) = removed {
            tab.signal_shutdown();
            // Join the closed tab thread asynchronously on the instance's Tokio
            // runtime so `window.close()` running on that very OS thread never
            // blocks or deadlocks trying to join itself.
            inner.tokio_handle.spawn(async move {
                tab.shutdown_and_join().await;
            });
        }
    }

    fn on_tab_focus(&self, tab_id: &str) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        if inner.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let mut state = inner.state.write().unwrap_or_else(|e| e.into_inner());
        if state.tabs.contains_key(tab_id) {
            state.active_tab_id = Some(tab_id.to_string());
        }
    }
}

fn resolve_popup_url(inner: &InstanceInner, req: &WindowOpenRequest) -> Option<String> {
    let raw = req.url.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("about:blank") {
        return None;
    }
    if let Ok(parsed) = Url::parse(raw) {
        return matches!(parsed.scheme(), "http" | "https").then(|| parsed.into());
    }
    let base_str = inner
        .context
        .get_inbox(&req.opener_tab_id)
        .map(|i| i.url())
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        .unwrap_or_else(|| req.opener_origin.clone());
    let base = Url::parse(&base_str).ok()?;
    let joined = base.join(raw).ok()?;
    matches!(joined.scheme(), "http" | "https").then(|| joined.into())
}
