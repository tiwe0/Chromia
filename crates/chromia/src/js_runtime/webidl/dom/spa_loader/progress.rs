//! How far the document in the page is, the one that came with it or one that
//! `document.close()` has completed, and what it still waits for.

use deno_core::v8;

use super::{SpaLoaderState, modules, ordered_queue};
use crate::js_runtime::internal_state::adjust_pending_scripts;
use crate::js_runtime::webidl::dom::arena_ops::with_dom;
use crate::js_runtime::webidl::dom::document::lifecycle::{self, Progress};
use crate::js_runtime::webidl::dom::node_mutations;
use crate::js_runtime::webidl::store::WebIdlStore;
use crate::js_runtime::webidl::timers;
use crate::v8_deadline;

/// Who hears how far a document is.
type Tell = fn(&mut v8::PinScope, Progress);

/// A document that is not loaded yet.
pub(super) struct Loading {
    tell: Tell,
    is_parsed: bool,
}

/// Something that a document waits for: the number of that document.
#[derive(Clone, Copy)]
pub(super) struct Wait(u64);

/// The document of the page is complete: start what is in it, and `tell` how far
/// it is. This does not wait for anything. Without modules and without scripts
/// from elsewhere the document is loaded when it returns.
pub(crate) fn start(scope: &mut v8::PinScope, tell: Tell) {
    begin(scope, tell);
    if let Some(document) = modules::document_of(scope) {
        with_dom(scope, |dom| document.has_new_content(dom));
    }
    node_mutations::start_page(scope);
    ordered_queue::after_scripts(scope, has_parsed);
}

/// The scripts in the document that came with the page have run. It is loaded as
/// soon as those are there that they have added.
pub(crate) fn scripts_have_run(scope: &mut v8::PinScope) {
    begin(scope, lifecycle::tell);
    ordered_queue::after_scripts(scope, has_parsed);
}

fn begin(scope: &mut v8::PinScope, tell: Tell) {
    if let Some(state) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) {
        state.borrow_mut().loading = Some(Loading {
            tell,
            is_parsed: false,
        });
    }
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

/// Whether the page shows a document whose scripts have not all run.
pub(crate) fn is_parsing(scope: &v8::PinScope) -> bool {
    let state = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope);
    state.is_some_and(|state| {
        let state = state.borrow();
        let loading = state.loading.as_ref();
        loading.is_some_and(|loading| !loading.is_parsed)
    })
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
    if let Some(state) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) {
        let mut state = state.borrow_mut();
        if state.document == wait.0 {
            state.missing = state.missing.saturating_sub(1);
        }
    }
    if is_complete(scope) {
        look_later(scope);
    }
}

/// Whether everything is there that the document waits for, but nobody has heard of
/// it yet.
fn is_complete(scope: &v8::PinScope) -> bool {
    let state = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope);
    state.is_some_and(|state| {
        let state = state.borrow();
        let loading = state.loading.as_ref();
        state.missing == 0 && loading.is_some_and(|loading| loading.is_parsed)
    })
}

/// Look again when everything has happened that is due now. Whoever has just heard
/// of a script may put the next one into the page, also in a promise or a timer.
fn look_later(scope: &mut v8::PinScope) {
    let look = v8::Function::builder(look)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(look) = look {
        timers::schedule_timeout(scope, look, 0);
    }
}

fn look<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if is_complete(scope) {
        wait_no_longer(scope);
    }
}

/// The document counts as loaded, whatever is still missing. Returns `false` if it
/// did so before, or if its scripts have not all run.
pub(crate) fn wait_no_longer(scope: &mut v8::PinScope) -> bool {
    let loading = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope).and_then(|state| {
        let loading = &mut state.borrow_mut().loading;
        loading.take_if(|loading| loading.is_parsed)
    });
    let Some(Loading { tell, .. }) = loading else {
        return false;
    };
    tell(scope, Progress::Loaded);
    true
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
    if is_complete(scope) {
        // The watchdog may have ended those who have heard of this.
        if v8_deadline::must_stop() {
            look_later(scope);
        } else {
            wait_no_longer(scope);
        }
    }
}
