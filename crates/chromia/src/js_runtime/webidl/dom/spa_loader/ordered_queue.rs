//! The order in which the scripts run that scripts have put into the page, and
//! those of a document that `document.close()` has completed.
//!
//! Everything is loaded at once, side by side. What runs in order stands in a
//! [`Line`], and an `async` script has a line of its own. Scripts for which the
//! page had to wait run in tasks of their own, as in a browser: the promises of
//! the one before have gone on then.
//!
//! A script that runs may put others into the page or write a new document. No
//! borrow of [`SpaLoaderState`] is held meanwhile.

use deno_core::{JsRuntime, V8TaskSpawner, v8};

use super::async_loaders::{fire_script_event, use_stylesheet};
use super::{SpaLoaderState, Writes, current_generation, eval_classic_script, modules, set_writes};
use super::{written_document as document, written_document::Wait};
use crate::js_runtime::webidl::builder::v8_str;
use crate::js_runtime::webidl::store::WebIdlStore;

/// The scripts that wait for each other.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Line {
    /// Those that scripts have put into the page with `async = false`.
    Added,
    /// Those of a document that `document.close()` has completed.
    Document,
    /// The one at this place alone, as it is `async`.
    Alone(u64),
}

/// What is at a place in a line.
#[derive(Clone, Copy)]
pub(super) enum Step {
    /// A classic script with its code in the element.
    Inline,
    /// A classic script with a source. It hears whether that could be loaded.
    External(Writes),
    /// A module, which is loaded when its turn has come.
    Module { is_external: bool },
    /// A module that is loaded or runs. The next one comes when it has run as far
    /// as it comes by itself.
    Running { is_external: bool },
    /// A style sheet, for which the scripts behind it wait.
    Sheet,
    /// The end of the document.
    End(fn(&mut v8::PinScope)),
}

/// Where something stands that will be loaded.
#[derive(Clone, Copy)]
pub(super) struct Place {
    slot: u64,
    /// Which page it belongs to, as a page can be used again.
    generation: u64,
}

impl Place {
    /// A function that hears of this place and of the `address` that is loaded for
    /// it, see [`Self::of`].
    pub(super) fn callback<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        address: &str,
        callback: impl v8::MapFnTo<v8::FunctionCallback>,
    ) -> Option<v8::Local<'s, v8::Function>> {
        let address = v8_str(scope, address)?;
        let numbers = [self.slot, self.generation];
        let [slot, generation] = numbers.map(|number| v8::Number::new(scope, number as f64));
        let data = [slot.into(), generation.into(), address.into()];
        let data = v8::Array::new_with_elements(scope, &data);
        v8::Function::builder(callback)
            .length(1)
            .data(data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
    }

    /// The place and the address that a [`Self::callback`] hears of.
    pub(super) fn of<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: &v8::FunctionCallbackArguments<'s>,
    ) -> Option<(Self, String)> {
        let data = v8::Local::<v8::Array>::try_from(args.data()).ok()?;
        let number = |index| data.get_index(scope, index)?.number_value(scope);
        let place = Self {
            slot: number(0)? as u64,
            generation: number(1)? as u64,
        };
        let address = data.get_index(scope, 2)?.to_rust_string_lossy(scope);
        Some((place, address))
    }
}

/// Something that stands in a line.
pub(super) struct Entry {
    line: Line,
    slot: u64,
    step: Step,
    /// `None` at the end of a document.
    element: Option<v8::Global<v8::Object>>,
    /// Where the code is, for messages.
    address: String,
    /// The code, or the address of a module, as soon as it is there. An `Err` if
    /// it does not come.
    outcome: Option<Result<String, ()>>,
    wait: Wait,
}

/// Put a script or a sheet at the end of `line`, or into a line of its own.
pub(super) fn enqueue(
    scope: &mut v8::PinScope,
    line: Option<Line>,
    step: Step,
    element: Option<v8::Local<v8::Object>>,
    address: &str,
) -> Option<Place> {
    let state = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default)?;
    let element = element.map(|element| v8::Global::new(scope, element));
    let wait = document::wait(scope);
    let mut state = state.borrow_mut();
    state.last_slot += 1;
    let slot = state.last_slot;
    state.scripts.push_back(Entry {
        line: line.unwrap_or(Line::Alone(slot)),
        slot,
        step,
        element,
        address: address.to_string(),
        outcome: None,
        wait,
    });
    Some(Place {
        slot,
        generation: state.generation,
    })
}

/// Who runs what stands in a line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Runner {
    /// A script of the page, which has called `document.close()`. Promises go on
    /// only after it.
    Script,
    /// A task. The promises of each script have gone on before anything else
    /// happens.
    Task,
}

impl Runner {
    fn let_promises_go_on(self, scope: &mut v8::PinScope) {
        if self == Self::Task {
            scope.perform_microtask_checkpoint();
        }
    }
}

/// Call `next` when all scripts of the document have run.
pub(super) fn after_scripts(scope: &mut v8::PinScope, next: fn(&mut v8::PinScope)) {
    let line = Some(Line::Document);
    if let Some(place) = enqueue(scope, line, Step::End(next), None, "") {
        run_now(scope, place, String::new());
    }
}

/// `code` is what stands at `place`. Run it if nothing is before it, and then what
/// has waited for it.
pub(super) fn run_now(scope: &mut v8::PinScope, place: Place, code: String) {
    if let Some(line) = arrived(scope, place, Ok(code)) {
        while current_generation(scope) == place.generation && run_next(scope, line, Runner::Script)
        {
        }
    }
}

/// What stands at `place` has been loaded, or has failed. Go on with its line in
/// tasks.
pub(super) fn run_later(scope: &mut v8::PinScope, place: Place, outcome: Result<String, ()>) {
    if let Some(line) = arrived(scope, place, outcome) {
        schedule(scope, line, place.generation);
    }
}

/// Note the `outcome` of `place` and tell its line.
fn arrived(scope: &mut v8::PinScope, place: Place, outcome: Result<String, ()>) -> Option<Line> {
    let state = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope)?;
    let mut state = state.borrow_mut();
    if state.generation != place.generation {
        return None;
    }
    let mut entries = state.scripts.iter_mut();
    let entry = entries.find(|entry| entry.slot == place.slot)?;
    if entry.outcome.is_some() {
        return None;
    }
    entry.outcome = Some(outcome);
    Some(entry.line)
}

fn schedule(scope: &mut v8::PinScope, line: Line, generation: u64) {
    let tasks = {
        let op_state = JsRuntime::op_state_from(scope);
        let op_state = op_state.borrow();
        op_state.borrow::<V8TaskSpawner>().clone()
    };
    tasks.spawn(move |scope| {
        // No script runs now, also if the last one was ended in the middle.
        set_writes(scope, Writes::IntoPage);
        if current_generation(scope) == generation && run_next(scope, line, Runner::Task) {
            Runner::Task.let_promises_go_on(scope);
            schedule(scope, line, generation);
        }
    });
}

/// Run what comes next in `line`. Returns `false` if nothing is ready.
fn run_next(scope: &mut v8::PinScope, line: Line, runner: Runner) -> bool {
    let Some(state) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) else {
        return false;
    };
    let entry = {
        let mut state = state.borrow_mut();
        let Some(index) = next_of(&state, line) else {
            return false;
        };
        if let Step::Module { is_external } = state.scripts[index].step {
            let entry = &mut state.scripts[index];
            entry.step = Step::Running { is_external };
            let address = entry.outcome.take().and_then(Result::ok);
            let place = Place {
                slot: entry.slot,
                generation: state.generation,
            };
            drop(state);
            modules::start(scope, place, &address.unwrap_or_default());
            return true;
        }
        state.scripts.remove(index)
    };
    let Some(entry) = entry else {
        return false;
    };
    let element = entry.element.map(|element| v8::Local::new(scope, element));
    match (entry.step, entry.outcome, element) {
        (Step::End(next), ..) => next(scope),
        (Step::Inline, Some(Ok(code)), Some(element)) => {
            eval_classic_script(scope, element, &code, "inline", Writes::IntoPage);
        }
        (Step::External(writes), Some(Ok(code)), Some(element)) => {
            let generation = current_generation(scope);
            eval_classic_script(scope, element, &code, &entry.address, writes);
            runner.let_promises_go_on(scope);
            if current_generation(scope) == generation {
                fire_script_event(scope, element, "load");
            }
        }
        (Step::Running { is_external: true }, Some(Ok(_)), Some(element)) => {
            fire_script_event(scope, element, "load");
        }
        (Step::Sheet, Some(Ok(css)), Some(element)) => {
            use_stylesheet(scope, element, &css);
            fire_script_event(scope, element, "load");
        }
        (Step::Inline | Step::Running { is_external: false }, ..) => {}
        (_, _, Some(element)) => fire_script_event(scope, element, "error"),
        _ => {}
    }
    document::has_come(scope, entry.wait);
    true
}

/// The index of what can run next in `line`.
fn next_of(state: &SpaLoaderState, line: Line) -> Option<usize> {
    let mut sheets_are_missing = false;
    for (index, entry) in state.scripts.iter().enumerate() {
        if entry.line != line {
            continue;
        }
        let is_ready = entry.outcome.is_some();
        match entry.step {
            // They count in the order of the document.
            Step::Sheet if is_ready && !sheets_are_missing => return Some(index),
            Step::Sheet => sheets_are_missing = true,
            Step::End(_) => return is_ready.then_some(index),
            _ => return (is_ready && !sheets_are_missing).then_some(index),
        }
    }
    None
}

/// Forget what the document still waits for, as another one comes.
pub(super) fn forget_document(scope: &mut v8::PinScope) {
    let Some(state) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) else {
        return;
    };
    let mut forgotten = Vec::new();
    state.borrow_mut().scripts.retain(|entry| {
        if entry.line == Line::Document {
            forgotten.push(entry.wait);
        }
        entry.line != Line::Document
    });
    for wait in forgotten {
        document::has_come(scope, wait);
    }
}
