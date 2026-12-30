//! Wave III host integration: `<input type="file">` native `FileList`
//! injection (`set_input_files`, `tab_set_input_files`) and bounded download
//! stream capture (`get_downloads`, `clear_downloads`, `wait_for_download`) on
//! [`InstanceHandle`] and [`InstanceManager`].
//!
//! Kept in a dedicated submodule so `handle.rs` and `mod.rs` stay strictly
//! below the 800-line ceiling.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::host::HostError;
use crate::host::manager::{InstanceHandle, InstanceManager};
use crate::net::{CapturedDownload, DownloadInterceptor, DownloadQuery, WaitForDownloadOptions};
use crate::page_files::{SetInputFilesOptions, SetInputFilesResult};

impl InstanceHandle {
    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` matching `opts.selector` on this instance's
    /// active tab (or clear it when `opts.files` is empty).
    pub async fn set_input_files(
        &self,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        let tab = self.active_tab().ok_or(HostError::NoPage)?;
        tab.set_input_files(opts).await
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` matching `opts.selector` inside `tab_id`.
    pub async fn tab_set_input_files(
        &self,
        tab_id: &str,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        self.require_tab(tab_id)?.set_input_files(opts).await
    }

    /// Borrow the per-instance [`DownloadInterceptor`] shared across all tabs.
    pub fn download_interceptor(&self) -> &Arc<DownloadInterceptor> {
        self.inner.context.download_interceptor()
    }

    /// Query (and optionally drain) captured downloads from this instance's
    /// bounded FIFO download ring.
    pub fn get_downloads(&self, query: &DownloadQuery) -> Result<Vec<CapturedDownload>, HostError> {
        self.inner
            .context
            .download_interceptor()
            .query(query)
            .map_err(HostError::from)
    }

    /// Clear all retained downloads on this instance (preserving monotonic
    /// sequence numbers) and return the number of cleared entries.
    pub fn clear_downloads(&self) -> usize {
        self.inner.context.download_interceptor().clear()
    }

    /// Await the next captured download matching `opts` on this instance,
    /// cancelling promptly with [`HostError::Cancelled`] if the instance is
    /// destroyed while waiting.
    pub async fn wait_for_download(
        &self,
        opts: WaitForDownloadOptions,
    ) -> Result<CapturedDownload, HostError> {
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(HostError::Cancelled);
        }
        let interceptor = Arc::clone(self.inner.context.download_interceptor());
        let shutdown_notified = self.inner.shutdown_notify.notified();
        tokio::pin!(shutdown_notified);
        shutdown_notified.as_mut().enable();
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(HostError::Cancelled);
        }

        tokio::select! {
            biased;
            _ = &mut shutdown_notified => Err(HostError::Cancelled),
            res = interceptor.wait_for_download(&opts) => res.map_err(HostError::from),
        }
    }
}

impl InstanceManager {
    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` on `instance_id`'s active tab.
    pub async fn set_input_files(
        &self,
        instance_id: &str,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        self.require_instance(instance_id)?
            .set_input_files(opts)
            .await
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` inside `tab_id` on `instance_id`.
    pub async fn tab_set_input_files(
        &self,
        instance_id: &str,
        tab_id: &str,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        self.require_instance(instance_id)?
            .tab_set_input_files(tab_id, opts)
            .await
    }

    /// Query (and optionally drain) captured downloads for `instance_id`.
    pub async fn get_downloads(
        &self,
        instance_id: &str,
        query: &DownloadQuery,
    ) -> Result<Vec<CapturedDownload>, HostError> {
        self.require_instance(instance_id)?.get_downloads(query)
    }

    /// Clear all retained downloads for `instance_id`, returning the count
    /// cleared.
    pub async fn clear_downloads(&self, instance_id: &str) -> Result<usize, HostError> {
        Ok(self.require_instance(instance_id)?.clear_downloads())
    }

    /// Await the next captured download matching `opts` on `instance_id`.
    pub async fn wait_for_download(
        &self,
        instance_id: &str,
        opts: WaitForDownloadOptions,
    ) -> Result<CapturedDownload, HostError> {
        self.require_instance(instance_id)?
            .wait_for_download(opts)
            .await
    }
}
