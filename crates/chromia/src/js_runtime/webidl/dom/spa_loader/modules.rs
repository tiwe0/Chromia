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

use deno_core::{JsRuntime, V8TaskSpawner, v8};

use super::async_loaders::record_script_error;
use super::ordered_queue::{self, Line, Place, Step};
use super::{SpaLoaderState, Writes, set_writes, writes};
use crate::js_runtime::module_document::ModuleDocument;
use crate::js_runtime::webidl::builder::{get_private, get_prop, set_private, v8_str};
use crate::js_runtime::webidl::store::WebIdlStore;

const PRIV_IMPORT: &str = "__chromia_import__";

/// Load the module of `element` and run it when its turn in `line` has come. It is
/// at `address`, or else its `code` is in the element.
pub(super) fn load(
    scope: &mut v8::PinScope,
    element: v8::Local<v8::Object>,
    address: Option<String>,
    code: String,
    line: Option<Line>,
) {
    let is_external = address.is_some();
    let Some(address) = address.or_else(|| Some(document_of(scope)?.add(code))) else {
        return;
    };
    let step = Step::Module { is_external };
    if let Some(place) = ordered_queue::enqueue(scope, line, step, Some(element), &address) {
        ordered_queue::run_later(scope, place, Ok(address));
    }
}

/// Import the module at `address`, whose turn has come.
pub(super) fn start(scope: &mut v8::PinScope, place: Place, address: &str) {
    let tasks = {
        let op_state = JsRuntime::op_state_from(scope);
        let op_state = op_state.borrow();
        op_state.borrow::<V8TaskSpawner>().clone()
    };
    let state = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default);
    let starter = document_of(scope).zip(state).map(|(document, state)| {
        let of_module = Rc::clone(&state);
        document.starter(
            address,
            move || of_module.borrow_mut().silent_scripts = 1,
            move || {
                state.borrow_mut().silent_scripts = 0;
                tasks.spawn(move |scope| {
                    ordered_queue::run_later(scope, place, Ok(String::new()));
                });
            },
        )
    });
    let starter = starter.and_then(|starter| v8_str(scope, &starter));
    let (Some(starter), Some(import), Some(has_failed)) = (
        starter,
        import_function(scope),
        place.callback(scope, address, has_failed),
    ) else {
        ordered_queue::run_later(scope, place, Err(()));
        return;
    };
    let receiver = v8::undefined(scope).into();
    v8::tc_scope!(let tc, scope);
    let promise = import.call(tc, receiver, &[starter.into()]);
    if let Some(promise) = promise.and_then(|promise| promise.try_cast::<v8::Promise>().ok()) {
        let _ = promise.catch(tc, has_failed);
    }
}

/// The module was not loaded, or has thrown, maybe long after it has begun.
fn has_failed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let error = args.get(0);
    // It has begun and has not come as far as it should.
    let has_thrown = writes(scope) == Writes::Nowhere;
    set_writes(scope, Writes::IntoPage);
    let Some((place, address)) = Place::of(scope, &args) else {
        return;
    };
    record_script_error(scope, error, &address);
    // The element only hears whether there was a module to run.
    let is_there = has_thrown || is_syntax_error(scope, error);
    let outcome = is_there.then(String::new).ok_or(());
    ordered_queue::run_later(scope, place, outcome);
}

fn is_syntax_error(scope: &mut v8::PinScope, error: v8::Local<v8::Value>) -> bool {
    let error = error.try_cast::<v8::Object>().ok();
    let name = error.and_then(|error| get_prop(scope, error, "name"));
    name.is_some_and(|name| name.to_rust_string_lossy(scope) == "SyntaxError")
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
