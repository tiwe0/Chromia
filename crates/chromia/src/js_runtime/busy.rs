//! Work that the event loop waits for, although no op knows of it.

use deno_core::{ExternalOpsTracker, OpState};

/// As long as there is one, the event loop is not idle.
pub(super) struct Busy(ExternalOpsTracker);

impl Busy {
    pub(super) fn new(state: &OpState) -> Self {
        let work = state.external_ops_tracker.clone();
        work.ref_op();
        Self(work)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.unref_op();
    }
}
