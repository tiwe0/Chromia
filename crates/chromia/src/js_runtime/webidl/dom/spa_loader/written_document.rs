//! The end of a document that `document.close()` has completed.

use deno_core::v8;

use super::{SpaLoaderState, ordered_queue};
use crate::js_runtime::internal_state::pending_scripts;
use crate::js_runtime::webidl::dom::node_mutations;
use crate::js_runtime::webidl::store::WebIdlStore;

/// How far a document is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Progress {
    /// Its scripts have run, except for the `async` ones.
    Parsed,
    /// Its scripts and style sheets are loaded.
    Loaded,
}

/// A document that is not loaded yet.
pub(super) struct Loading {
    tell: fn(&mut v8::PinScope, Progress),
    /// How much the page was waiting for already when this document came.
    others: usize,
    is_parsed: bool,
}

/// The document of the page is complete: start what is in it, and `tell` how far
/// it is. This does not wait for anything. Without scripts from elsewhere the
/// document is loaded when it returns.
pub(crate) fn start(scope: &mut v8::PinScope, tell: fn(&mut v8::PinScope, Progress)) {
    let Some(state) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) else {
        return;
    };
    let others = pending_scripts(scope);
    state.borrow_mut().loading = Some(Loading {
        tell,
        others,
        is_parsed: false,
    });
    node_mutations::start_page(scope);
    ordered_queue::after_scripts(scope, has_parsed);
}

/// Another document comes: what the one in the page still waits for does not
/// matter any more.
pub(crate) fn forget(scope: &mut v8::PinScope) {
    if let Some(state) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) {
        state.borrow_mut().loading = None;
    }
    ordered_queue::forget_document(scope);
}

/// Whether the page shows a document that is not loaded yet.
pub(crate) fn is_loading(scope: &v8::PinScope) -> bool {
    WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope)
        .is_some_and(|state| state.borrow().loading.is_some())
}

fn has_parsed(scope: &mut v8::PinScope) {
    let tell = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope).and_then(|state| {
        let mut state = state.borrow_mut();
        let loading = state.loading.as_mut()?;
        loading.is_parsed = true;
        Some(loading.tell)
    });
    if let Some(tell) = tell {
        tell(scope, Progress::Parsed);
    }
}

/// The page waits for one thing less.
pub(super) fn look(scope: &mut v8::PinScope) {
    let missing = pending_scripts(scope);
    let tell = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope).and_then(|state| {
        let mut state = state.borrow_mut();
        let has_loaded = |loading: &mut Loading| loading.is_parsed && missing <= loading.others;
        Some(state.loading.take_if(has_loaded)?.tell)
    });
    if let Some(tell) = tell {
        tell(scope, Progress::Loaded);
    }
}
