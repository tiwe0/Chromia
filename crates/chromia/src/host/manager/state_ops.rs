//! Profile state export/import/save and active-page diagnostics methods on
//! [`InstanceManager`].
//!
//! Kept in a dedicated submodule so `host/manager/mod.rs` stays strictly below
//! the 800-line ceiling.

use crate::host::HostError;
use crate::host::manager::InstanceManager;
use crate::host::manager::types::map_store_err;
#[cfg(feature = "debug")]
use crate::page_diagnostics::DiagnosticsSnapshot;
use crate::profile_store::PersistedState;

impl InstanceManager {
    /// Export live cookies, `localStorage`, and `IndexedDB` from `instance_id`.
    pub async fn export_state(&self, instance_id: &str) -> Result<PersistedState, HostError> {
        self.require_instance(instance_id)?.export_state().await
    }

    /// Export live state from `instance_id` and persist it back to the bound
    /// [`crate::profile_store::ProfileStorageBackend`].
    pub async fn save_state(&self, instance_id: &str) -> Result<PersistedState, HostError> {
        let handle = self.require_instance(instance_id)?;
        let profile_id = handle
            .profile_id()
            .ok_or(HostError::NoProfileBound)?
            .to_string();
        let store = self
            .inner
            .profile_store
            .clone()
            .ok_or(HostError::NoProfileBound)?;
        let state = handle.export_state().await?;
        let state_to_save = state.clone();
        tokio::task::spawn_blocking(move || store.save_state(&profile_id, &state_to_save))
            .await
            .map_err(|e| HostError::ProfileStore(format!("store task join error: {e}")))?
            .map_err(map_store_err)?;
        Ok(state)
    }

    /// Import cookies, `localStorage`, and `IndexedDB` into `instance_id`.
    pub async fn import_state(
        &self,
        instance_id: &str,
        state: PersistedState,
    ) -> Result<(), HostError> {
        self.require_instance(instance_id)?
            .import_state(state)
            .await
    }

    /// Capture a live debug [`DiagnosticsSnapshot`] from `instance_id`'s
    /// active page. Returns [`HostError::NoPage`] if the instance has not yet
    /// navigated to a page.
    #[cfg(feature = "debug")]
    pub async fn diagnostics(
        &self,
        instance_id: &str,
        max_layout_boxes: usize,
    ) -> Result<DiagnosticsSnapshot, HostError> {
        self.require_instance(instance_id)?
            .diagnostics(max_layout_boxes)
            .await
    }
}
