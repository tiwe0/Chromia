//! How far a document is that `document.close()` has completed, and what it still
//! waits for.

use deno_core::v8;

use super::{SpaLoaderState, modules, ordered_queue};
use crate::js_runtime::internal_state::adjust_pending_scripts;
use crate::js_runtime::webidl::dom::arena_ops::with_dom;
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
    is_parsed: bool,
}

/// Something that a document waits for: the number of that document.
#[derive(Clone, Copy)]
pub(super) struct Wait(u64);

/// The document of the page is complete: start what is in it, and `tell` how far
/// it is. This does not wait for anything. Without modules and without scripts
/// from elsewhere the document is loaded when it returns.
pub(crate) fn start(scope: &mut v8::PinScope, tell: fn(&mut v8::PinScope, Progress)) {
    let Some(state) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) else {
        return;
    };
    state.borrow_mut().loading = Some(Loading {
        tell,
        is_parsed: false,
    });
    if let Some(document) = modules::document_of(scope) {
        with_dom(scope, |dom| document.has_new_content(dom));
    }
    node_mutations::start_page(scope);
    ordered_queue::after_scripts(scope, has_parsed);
}

/// Another document comes: what the one in the page still waits for does not
/// matter any more.
pub(crate) fn forget(scope: &mut v8::PinScope) {
    if let Some(state) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) {
        let mut state = state.borrow_mut();
        state.document += 1;
        state.missing = 0;
        state.loading = None;
    }
    ordered_queue::forget_document(scope);
}

/// Whether the page shows a document that is not loaded yet.
pub(crate) fn is_loading(scope: &v8::PinScope) -> bool {
    WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope)
        .is_some_and(|state| state.borrow().loading.is_some())
}

/// The document waits for one thing more, until [`has_come`].
pub(super) fn wait(scope: &mut v8::PinScope) -> Wait {
    adjust_pending_scripts(scope, 1);
    let state = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default);
    Wait(state.map_or(0, |state| {
        let mut state = state.borrow_mut();
        state.missing += 1;
        state.document
    }))
}

/// What a document has waited for is there, or will not come.
pub(super) fn has_come(scope: &mut v8::PinScope, wait: Wait) {
    adjust_pending_scripts(scope, -1);
    let tell = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope).and_then(|state| {
        let mut state = state.borrow_mut();
        if state.document != wait.0 {
            return None;
        }
        state.missing = state.missing.saturating_sub(1);
        let is_loaded = state.missing == 0;
        let loading = &mut state.loading;
        Some(
            loading
                .take_if(|loading| loading.is_parsed && is_loaded)?
                .tell,
        )
    });
    if let Some(tell) = tell {
        tell(scope, Progress::Loaded);
    }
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
