//! Modules that scripts put into the page, and those of a document that
//! `document.close()` has completed.
//!
//! As in a browser a module is done when it has run as far as it comes by itself:
//! neither the scripts behind it nor the `load` event wait for what it awaits at
//! its top level. The promise of `import()` does, so the module is imported by a
//! small one that tells when it begins and when it has come so far, see
//! [`ModuleDocument::starter`]. What it writes with `document.write()` meanwhile
//! goes nowhere.

use std::rc::Rc;

use deno_core::{JsRuntime, v8};
use tokio::sync::oneshot;

use super::async_loaders::record_script_error;
use super::ordered_queue::{self, Order, Place, Progress, Step};
use super::{SpaLoaderState, Writes, set_writes};
use crate::js_runtime::deliveries::tasks_of;
use crate::js_runtime::module_document::ModuleDocument;
use crate::js_runtime::module_loader::NOT_LOADED;
use crate::js_runtime::webidl::builder::{get_private, get_prop, set_private, v8_str};
use crate::js_runtime::webidl::store::WebIdlStore;

const PRIV_IMPORT: &str = "__chromia_import__";

/// Load the module of `element` with everything that it imports, and run it when
/// its turn has come. It is at `address`, or else its `code` is in the element.
pub(super) fn load(
    scope: &mut v8::PinScope,
    element: v8::Local<v8::Object>,
    address: Option<String>,
    code: String,
    order: Order,
) {
    // Nobody hears of an inline module.
    let element = address.is_some().then_some(element);
    let Some(address) = address.or_else(|| Some(document_of(scope)?.add(code))) else {
        return;
    };
    let (turn, has_turn) = oneshot::channel();
    let step = Step::Module(turn);
    let Some(place) = ordered_queue::enqueue(scope, order, step, element, &address) else {
        return;
    };
    if import(scope, place, &address, has_turn).is_some() {
        ordered_queue::look_later(scope, place);
    } else {
        ordered_queue::run_later(scope, place, Err(()));
    }
}

/// Import the module at `address`, which stands at `place`. It runs once it
/// `has_turn`.
fn import(
    scope: &mut v8::PinScope,
    place: Place,
    address: &str,
    has_turn: oneshot::Receiver<()>,
) -> Option<()> {
    let tasks = tasks_of(scope);
    let state = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default)?;
    let begins = {
        let state = Rc::clone(&state);
        move || {
            let mut state = state.borrow_mut();
            state.writes = Writes::Nowhere;
            ordered_queue::module_begins(&mut state, place);
            // This runs when the module has come as far as it comes by itself, has
            // thrown or was ended.
            tasks.spawn(move |scope| {
                set_writes(scope, Writes::AtTheEnd);
                ordered_queue::run_later(scope, place, Ok(String::new()));
            });
        }
    };
    let waits = move || state.borrow_mut().writes = Writes::AtTheEnd;
    let starter = document_of(scope)?.starter(address, has_turn, begins, waits);
    let starter = v8_str(scope, &starter)?;
    let import = import_function(scope)?;
    let has_ended = v8::Function::new(scope, has_ended)?;
    let has_failed = place.callback(scope, address, has_failed)?;
    let receiver = v8::undefined(scope).into();
    v8::tc_scope!(let tc, scope);
    let promise = import.call(tc, receiver, &[starter.into()])?;
    let promise = promise.try_cast::<v8::Promise>().ok()?;
    promise.then2(tc, has_ended, has_failed).map(drop)
}

fn has_ended<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

/// The module was not loaded, or has thrown, maybe long after it has begun.
fn has_failed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let error = args.get(0);
    let Some((place, address)) = Place::of(scope, &args) else {
        return;
    };
    match ordered_queue::progress_of_module(scope, place) {
        Progress::Forgotten => {}
        Progress::Begun => record_script_error(scope, error, &address),
        Progress::Waits => {
            record_script_error(scope, error, &address);
            // The element only hears whether there was a module, not what is wrong
            // with its code.
            let is_there = !says_not_loaded(scope, error);
            let outcome = is_there.then(String::new).ok_or(());
            ordered_queue::run_later(scope, place, outcome);
        }
    }
}

/// Whether the `error` of a module that has not begun is that it, or one that it
/// imports, was not loaded.
fn says_not_loaded(scope: &mut v8::PinScope, error: v8::Local<v8::Value>) -> bool {
    let error = error.try_cast::<v8::Object>().ok();
    let message = error.and_then(|error| get_prop(scope, error, "message"));
    message.is_some_and(|message| message.to_rust_string_lossy(scope).starts_with(NOT_LOADED))
}

pub(super) fn document_of(scope: &v8::PinScope) -> Option<ModuleDocument> {
    let op_state = JsRuntime::op_state_from(scope);
    let op_state = op_state.borrow();
    op_state.try_borrow::<ModuleDocument>().cloned()
}

/// `import()` can only be called by a script.
fn import_function<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Function>> {
    let global = scope.get_current_context().global(scope);
    let known = get_private(scope, global, PRIV_IMPORT);
    if let Some(known) = known.and_then(|known| known.try_cast::<v8::Function>().ok()) {
        return Some(known);
    }
    let source = v8_str(scope, "(s) => import(s)")?;
    v8::tc_scope!(let tc, scope);
    let function = v8::Script::compile(tc, source, None)?.run(tc)?;
    let function = function.try_cast::<v8::Function>().ok()?;
    set_private(tc, global, PRIV_IMPORT, function.into());
    Some(function)
}
