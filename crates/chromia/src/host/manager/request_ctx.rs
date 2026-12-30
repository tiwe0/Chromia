//! Wave A host integration: per-instance network capture/policy rules,
//! race-free `wait_for_response`, direct `APIRequestContext` (`api_request`),
//! and lock-free `BandwidthMeter` snapshots on [`InstanceHandle`] and
//! [`InstanceManager`].
//!
//! Kept in a dedicated submodule so `handle.rs` and `mod.rs` stay comfortably
//! below the 800-line ceiling.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::host::HostError;
use crate::host::manager::tab_handle::TabHandle;
use crate::host::manager::{InstanceHandle, InstanceManager};
use crate::net::{
    ApiRequestOptions, ApiResponse, BandwidthMeter, BandwidthSnapshot, CaptureQuery,
    CapturedExchange, NetworkInterceptor, NetworkRulesConfig, ResourceType, WaitForResponseOptions,
};

/// Merge optional `network_rules` and shorthand `block_resource_types` into a
/// validated [`NetworkInterceptor`] paired with a fresh [`BandwidthMeter`].
pub(super) fn build_initial_network_state(
    network_rules: Option<NetworkRulesConfig>,
    block_resource_types: Vec<ResourceType>,
) -> Result<(Arc<NetworkInterceptor>, Arc<BandwidthMeter>), HostError> {
    let mut cfg = network_rules.unwrap_or_default();
    for rt in block_resource_types {
        if !cfg.policy.block_resource_types.contains(&rt) {
            cfg.policy.block_resource_types.push(rt);
        }
    }
    let interceptor = NetworkInterceptor::from_config(cfg).map_err(HostError::from)?;
    Ok((Arc::new(interceptor), Arc::new(BandwidthMeter::new())))
}

impl InstanceHandle {
    /// Borrow the [`NetworkInterceptor`] shared across this instance's HTTP
    /// client and all open tabs.
    pub fn network_interceptor(&self) -> &Arc<NetworkInterceptor> {
        self.inner.context.network_interceptor()
    }

    /// Borrow the [`BandwidthMeter`] shared across this instance's HTTP client
    /// and all open tabs.
    pub fn bandwidth_meter(&self) -> &Arc<BandwidthMeter> {
        self.inner.context.bandwidth_meter()
    }

    /// Snapshot cumulative network bandwidth and request counters for this
    /// instance.
    pub fn bandwidth_stats(&self) -> BandwidthSnapshot {
        self.inner.context.bandwidth_meter().snapshot()
    }

    /// Return the currently active [`NetworkRulesConfig`] installed on this
    /// instance.
    pub fn network_rules(&self) -> NetworkRulesConfig {
        self.inner.context.network_interceptor().rules_config()
    }

    /// Atomically validate and replace this instance's network capture and
    /// policy rules (blocking + mock responses).
    pub fn set_network_rules(&self, config: NetworkRulesConfig) -> Result<(), HostError> {
        self.inner
            .context
            .network_interceptor()
            .set_rules(config)
            .map_err(HostError::from)
    }

    /// Query (and optionally drain) captured HTTP exchanges from this
    /// instance's bounded capture ring.
    pub fn get_captured_responses(&self, query: &CaptureQuery) -> Vec<CapturedExchange> {
        self.inner.context.network_interceptor().query(query)
    }

    /// Await the next captured HTTP response matching `opts` on this instance,
    /// cancelling promptly with [`HostError::Cancelled`] if the instance is
    /// destroyed while waiting.
    pub async fn wait_for_response(
        &self,
        opts: WaitForResponseOptions,
    ) -> Result<CapturedExchange, HostError> {
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(HostError::Cancelled);
        }
        let interceptor = Arc::clone(self.inner.context.network_interceptor());
        let shutdown_notified = self.inner.shutdown_notify.notified();
        tokio::pin!(shutdown_notified);
        shutdown_notified.as_mut().enable();
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(HostError::Cancelled);
        }

        tokio::select! {
            biased;
            _ = &mut shutdown_notified => Err(HostError::Cancelled),
            res = interceptor.wait_for_response(&opts) => res.map_err(HostError::from),
        }
    }

    /// Execute a direct HTTP(S) request reusing this instance's BoringSSL
    /// TLS/H2 fingerprint, proxy + bypass rules, shared `CookieJar`,
    /// `BandwidthMeter`, and `NetworkInterceptor` without spinning up V8.
    ///
    /// Response `Set-Cookie` headers persisted into the shared jar are
    /// synchronized into all open tabs' JS-visible (`!http_only`) cookie mirrors
    /// upon completion.
    pub async fn api_request(&self, opts: ApiRequestOptions) -> Result<ApiResponse, HostError> {
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(HostError::Cancelled);
        }
        let shutdown_notified = self.inner.shutdown_notify.notified();
        tokio::pin!(shutdown_notified);
        shutdown_notified.as_mut().enable();
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(HostError::Cancelled);
        }

        let resp = tokio::select! {
            biased;
            _ = &mut shutdown_notified => return Err(HostError::Cancelled),
            res = self.inner.client.send_api_request(&opts) => res.map_err(HostError::from)?,
        };

        if !self.inner.shutting_down.load(Ordering::SeqCst) {
            self.sync_js_cookies_all_tabs().await;
        }
        Ok(resp)
    }

    /// Synchronize JS-visible (`!http_only`) cookies from the shared HTTP
    /// client into every currently open tab's live `document.cookie` mirror.
    pub(super) async fn sync_js_cookies_all_tabs(&self) {
        let tabs: Vec<Arc<TabHandle>> = self
            .inner
            .state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tabs
            .values()
            .cloned()
            .collect();
        for tab in tabs {
            tab.sync_js_cookies().await;
        }
    }
}

impl InstanceManager {
    /// Atomically validate and replace `instance_id`'s network capture and
    /// policy rules.
    pub async fn set_network_rules(
        &self,
        instance_id: &str,
        config: NetworkRulesConfig,
    ) -> Result<(), HostError> {
        self.require_instance(instance_id)?
            .set_network_rules(config)
    }

    /// Return the currently active [`NetworkRulesConfig`] for `instance_id`.
    pub async fn network_rules(&self, instance_id: &str) -> Result<NetworkRulesConfig, HostError> {
        Ok(self.require_instance(instance_id)?.network_rules())
    }

    /// Query (and optionally drain) captured HTTP exchanges for `instance_id`.
    pub async fn get_captured_responses(
        &self,
        instance_id: &str,
        query: &CaptureQuery,
    ) -> Result<Vec<CapturedExchange>, HostError> {
        Ok(self
            .require_instance(instance_id)?
            .get_captured_responses(query))
    }

    /// Await the next captured HTTP response matching `opts` on `instance_id`.
    pub async fn wait_for_response(
        &self,
        instance_id: &str,
        opts: WaitForResponseOptions,
    ) -> Result<CapturedExchange, HostError> {
        self.require_instance(instance_id)?
            .wait_for_response(opts)
            .await
    }

    /// Execute a direct HTTP(S) request through `instance_id`'s TLS/H2, proxy,
    /// cookie jar, meter, and interceptor stack.
    pub async fn api_request(
        &self,
        instance_id: &str,
        opts: ApiRequestOptions,
    ) -> Result<ApiResponse, HostError> {
        self.require_instance(instance_id)?.api_request(opts).await
    }

    /// Snapshot cumulative network bandwidth and request counters for
    /// `instance_id`.
    pub async fn bandwidth_stats(&self, instance_id: &str) -> Result<BandwidthSnapshot, HostError> {
        Ok(self.require_instance(instance_id)?.bandwidth_stats())
    }
}
