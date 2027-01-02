//! Work that the event loop waits for, although no op knows of it.

use std::cell::Cell;
use std::rc::Rc;

use deno_core::{ExternalOpsTracker, OpState};

/// How many [`Busy`] there are. deno_core counts them as well, but does not tell.
#[derive(Clone, Default)]
struct Count(Rc<Cell<usize>>);

/// As long as there is one, the event loop is not idle.
pub(super) struct Busy {
    work: ExternalOpsTracker,
    count: Count,
}

impl Busy {
    pub(super) fn new(state: &mut OpState) -> Self {
        if !state.has::<Count>() {
            state.put(Count::default());
        }
        let count = state.borrow::<Count>().clone();
        count.0.update(|count| count + 1);
        let work = state.external_ops_tracker.clone();
        work.ref_op();
        Self { work, count }
    }

    /// Whether there is one.
    pub(super) fn is_any(state: &OpState) -> bool {
        let count = state.try_borrow::<Count>();
        count.is_some_and(|count| count.0.get() > 0)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.work.unref_op();
        self.count.0.update(|count| count - 1);
    }
}
