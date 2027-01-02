//! The order in which the scripts run that scripts have put into the page, and
//! those of a document that `document.close()` has completed.
//!
//! Everything is loaded at once, side by side. What runs in order stands in a
//! [`Line`]. Scripts for which the page had to wait run in tasks of their own, as
//! in a browser: the promises of the one before have gone on then.
//!
//! A script that runs may put others into the page or write a new document. No
//! borrow of [`SpaLoaderState`] is held meanwhile. If it takes too long, the
//! watchdog ends it, and then every other script until this turn of the event
//! loop is over. So the rest of its line waits for the next turn.

use std::mem::{replace, take};

use deno_core::{unsync, v8};
use tokio::sync::oneshot;

use super::async_loaders::{fire_script_event, use_stylesheet};
use super::progress::{self, Wait};
use super::{SpaLoaderState, Writes, eval_classic_script};
use crate::js_runtime::deliveries::tasks_of;
use crate::js_runtime::webidl::builder::v8_str;
use crate::js_runtime::webidl::store::WebIdlStore;
use crate::v8_deadline;

/// The scripts that wait for each other.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Line {
    /// Those that scripts have put into the page with `async = false`.
    Added,
    /// Those of a document that `document.close()` has completed.
    Document,
    /// The one at this place alone.
    Alone(u64),
}

/// When something may run.
#[derive(Clone, Copy)]
pub(super) struct Order {
    /// `None` for a line of its own.
    pub(super) line: Option<Line>,
    /// Nothing waits for it. It waits for the scripts before it in its line, as
    /// the parser gets to it only then, but not for style sheets. Scripts that are
    /// there go first, as the parser goes on until it has to wait.
    pub(super) is_async: bool,
}

/// What is at a place in a line.
pub(super) enum Step {
    /// A classic script with its code in the element, which hears nothing of it.
    Inline(Writes),
    /// A classic script with a source. It hears whether that could be loaded.
    External(Writes),
    /// A module that waits until this tells it that its turn has come.
    Module(oneshot::Sender<()>),
    /// A module that has been told. It begins in the next turn of the event loop,
    /// unless something has to be loaded for it.
    Called,
    /// A module that has been told, but for which something is not there yet.
    Loading,
    /// A module that runs, or a script that has run. What is left is to tell of it.
    Begun,
    /// A style sheet, for which the scripts behind it wait.
    Sheet,
    /// The end of the document.
    End(fn(&mut v8::PinScope)),
}

/// Where something stands that will be loaded.
#[derive(Clone, Copy)]
pub(super) struct Place {
    slot: u64,
    /// The document that it belongs to.
    document: u64,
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
        let numbers = [self.slot, self.document];
        let [slot, document] = numbers.map(|number| v8::Number::new(scope, number as f64));
        let data = [slot.into(), document.into(), address.into()];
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
            document: number(1)? as u64,
        };
        let address = data.get_index(scope, 2)?.to_rust_string_lossy(scope);
        Some((place, address))
    }
}

/// Something that stands in a line.
pub(super) struct Entry {
    line: Line,
    is_async: bool,
    slot: u64,
    step: Step,
    /// Who hears of it, if anybody does, and what an inline script stands in.
    element: Option<v8::Global<v8::Object>>,
    /// Where the code is, for messages.
    address: String,
    /// The code as soon as it is there. An `Err` if it does not come.
    outcome: Option<Result<String, ()>>,
    /// `None` once the document does not wait for it any more.
    wait: Option<Wait>,
}

impl Entry {
    fn is_ready(&self) -> bool {
        self.outcome.is_some() || matches!(self.step, Step::Module(_))
    }

    /// The element and the text of a style sheet that counts from now on. Its
    /// element hears of it when the scripts have run that have waited for it.
    fn take_sheet(&mut self) -> Option<(v8::Global<v8::Object>, String)> {
        self.step = Step::Begun;
        self.is_async = true;
        let css = self.outcome.as_mut()?.as_mut().ok()?;
        Some((self.element.clone()?, take(css)))
    }
}

fn entry_at(state: &mut SpaLoaderState, place: Place) -> Option<&mut Entry> {
    let mut entries = state.scripts.iter_mut();
    entries.find(|entry| entry.slot == place.slot)
}

/// Put a script or a sheet at the end of its line. `element` hears of it.
pub(super) fn enqueue(
    scope: &mut v8::PinScope,
    order: Order,
    step: Step,
    element: Option<v8::Local<v8::Object>>,
    address: &str,
) -> Option<Place> {
    let state = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default)?;
    let element = element.map(|element| v8::Global::new(scope, element));
    let is_end = matches!(step, Step::End(_));
    let wait = (!is_end).then(|| progress::wait(scope));
    let mut state = state.borrow_mut();
    state.last_slot += 1;
    let slot = state.last_slot;
    state.scripts.push_back(Entry {
        line: order.line.unwrap_or(Line::Alone(slot)),
        is_async: order.is_async,
        slot,
        step,
        element,
        address: address.to_string(),
        outcome: None,
        wait,
    });
    Some(Place {
        slot,
        document: state.document,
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

/// Call `next` when all scripts of the document have run.
pub(super) fn after_scripts(scope: &mut v8::PinScope, next: fn(&mut v8::PinScope)) {
    let order = Order {
        line: Some(Line::Document),
        is_async: false,
    };
    if let Some(place) = enqueue(scope, order, Step::End(next), None, "") {
        run_now(scope, place, String::new());
    }
}

/// `code` is what stands at `place`. Run it if nothing is before it, and then what
/// has waited for it.
pub(super) fn run_now(scope: &mut v8::PinScope, place: Place, code: String) {
    if let Some(line) = arrived(scope, place, Ok(code)) {
        while run_next(scope, line, Runner::Script) {}
    }
}

/// What stands at `place` has been loaded, or has failed. Go on with its line in
/// tasks.
pub(super) fn run_later(scope: &mut v8::PinScope, place: Place, outcome: Result<String, ()>) {
    if let Some(line) = arrived(scope, place, outcome) {
        schedule(scope, line);
    }
}

/// Note the `outcome` of `place` and tell its line.
fn arrived(scope: &mut v8::PinScope, place: Place, outcome: Result<String, ()>) -> Option<Line> {
    let state = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope)?;
    let mut state = state.borrow_mut();
    let entry = entry_at(&mut state, place)?;
    if entry.outcome.is_some() {
        return None;
    }
    entry.outcome = Some(outcome);
    Some(entry.line)
}

/// What stands at `place` takes long. The document waits for it no more.
pub(super) fn takes_long(scope: &mut v8::PinScope, place: Place) {
    let wait = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope).and_then(|state| {
        let mut state = state.borrow_mut();
        entry_at(&mut state, place)?.wait.take()
    });
    if let Some(wait) = wait {
        progress::has_come(scope, wait);
    }
}

/// How far a module is.
pub(super) enum Progress {
    Waits,
    Begun,
    /// Another document has come before it has begun, or while it went on.
    Forgotten,
}

pub(super) fn progress_of_module(scope: &mut v8::PinScope, place: Place) -> Progress {
    let state = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope);
    let Some(state) = state else {
        return Progress::Forgotten;
    };
    let mut state = state.borrow_mut();
    let document = state.document;
    match entry_at(&mut state, place).map(|entry| &entry.step) {
        Some(Step::Module(_) | Step::Called | Step::Loading) => Progress::Waits,
        None if document != place.document => Progress::Forgotten,
        _ => Progress::Begun,
    }
}

/// The module at `place` runs from now on.
pub(super) fn module_begins(state: &mut SpaLoaderState, place: Place) {
    if let Some(entry) = entry_at(state, place) {
        entry.step = Step::Begun;
    }
}

/// Look in a task what can run in the line of `place`.
pub(super) fn look_later(scope: &mut v8::PinScope, place: Place) {
    let line = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope).and_then(|state| {
        let mut state = state.borrow_mut();
        Some(entry_at(&mut state, place)?.line)
    });
    if let Some(line) = line {
        schedule(scope, line);
    }
}

fn schedule(scope: &mut v8::PinScope, line: Line) {
    tasks_of(scope).spawn(move |scope| {
        if v8_deadline::must_stop() {
            schedule(scope, line);
        } else if run_next(scope, line, Runner::Task) {
            scope.perform_microtask_checkpoint();
            schedule(scope, line);
        }
    });
}

/// The module `slot` in `line` has been called. If it has not begun after one turn
/// of the event loop, the `async` scripts need not wait for it.
fn look_whether_it_begins(scope: &mut v8::PinScope, line: Line, slot: u64) {
    tasks_of(scope).spawn(move |scope| {
        let after_this_turn = tasks_of(scope);
        unsync::spawn(async move {
            after_this_turn.spawn(move |scope| {
                let state = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope);
                let is_loading = state.is_some_and(|state| {
                    let scripts = &mut state.borrow_mut().scripts;
                    let entry = scripts.iter_mut().find(|entry| entry.slot == slot);
                    let called = entry.filter(|entry| matches!(entry.step, Step::Called));
                    called.map(|entry| entry.step = Step::Loading).is_some()
                });
                if is_loading {
                    schedule(scope, line);
                }
            });
        });
    });
}

/// Do what comes next in `line`. Returns `false` if nothing is ready.
fn run_next(scope: &mut v8::PinScope, line: Line, runner: Runner) -> bool {
    let Some(state) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) else {
        return false;
    };
    let entry = {
        let mut state = state.borrow_mut();
        let Some(index) = next_of(&state, line, runner) else {
            return false;
        };
        let entry = &mut state.scripts[index];
        if entry.outcome.is_none() {
            let slot = entry.slot;
            if let Step::Module(turn) = replace(&mut entry.step, Step::Called) {
                let _ = turn.send(());
            }
            drop(state);
            look_whether_it_begins(scope, line, slot);
            return true;
        }
        if matches!(entry.step, Step::Sheet) {
            let sheet = entry.take_sheet();
            drop(state);
            if let Some((element, css)) = sheet {
                let element = v8::Local::new(scope, element);
                use_stylesheet(scope, element, &css);
            }
            return true;
        }
        state.scripts.remove(index)
    };
    let rest = entry.and_then(|entry| run(scope, entry, runner));
    let Some(rest) = rest else {
        return true;
    };
    // The watchdog ends every script now.
    if runner == Runner::Task {
        // But not for the sake of one that has called this one: there is none.
        v8_deadline::let_go_on(&scope.thread_safe_handle());
    }
    state.borrow_mut().scripts.push_front(rest);
    schedule(scope, line);
    false
}

/// Do what `entry` is there for, and tell of it. Returns what is left of it if the
/// watchdog has ended that.
fn run(scope: &mut v8::PinScope, mut entry: Entry, runner: Runner) -> Option<Entry> {
    let element = entry.element.as_ref();
    let element = element.map(|element| v8::Local::new(scope, element));
    match (&entry.step, &entry.outcome, element) {
        (Step::End(next), ..) => next(scope),
        (Step::Inline(writes), Some(Ok(code)), Some(element)) => {
            eval_classic_script(scope, element, code, &entry.address, Some(*writes));
            entry.element = None;
        }
        (Step::External(writes), Some(Ok(code)), Some(element)) => {
            eval_classic_script(scope, element, code, &entry.address, Some(*writes));
        }
        _ => {}
    }
    entry.step = Step::Begun;
    if v8_deadline::must_stop() {
        return Some(entry);
    }
    if let Some(element) = entry.element.take() {
        if runner == Runner::Task {
            scope.perform_microtask_checkpoint();
        }
        let is_there = matches!(entry.outcome, Some(Ok(_)));
        let element = v8::Local::new(scope, element);
        fire_script_event(scope, element, if is_there { "load" } else { "error" });
        if v8_deadline::must_stop() {
            return Some(entry);
        }
    }
    if let Some(wait) = entry.wait {
        progress::has_come(scope, wait);
    }
    None
}

/// The index of what comes next in `line`, if that is ready. Only a task runs
/// `async` scripts.
fn next_of(state: &SpaLoaderState, line: Line, runner: Runner) -> Option<usize> {
    let mut sheets_are_missing = false;
    let mut first_async = None;
    for (index, entry) in state.scripts.iter().enumerate() {
        if entry.line != line {
            continue;
        }
        let is_ready = entry.is_ready();
        match entry.step {
            _ if entry.is_async => {
                let is_next = is_ready && first_async.is_none() && runner == Runner::Task;
                first_async = is_next.then_some(index).or(first_async);
            }
            // They count in the order of the document.
            Step::Sheet if is_ready && !sheets_are_missing => return Some(index),
            Step::Sheet => sheets_are_missing = true,
            Step::End(_) | Step::Begun if is_ready => return Some(index),
            _ if is_ready && !sheets_are_missing => return Some(index),
            // It is about to run.
            Step::Called | Step::Begun => return None,
            _ => break,
        }
    }
    first_async
}

/// Forget what the document still waits for, as another one comes. The `async`
/// scripts that the parser has got to run nevertheless.
pub(super) fn forget_document(scope: &mut v8::PinScope) {
    let Some(state) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) else {
        return;
    };
    let mut forgotten = Vec::new();
    let mut is_reached = true;
    state.borrow_mut().scripts.retain_mut(|entry| {
        if entry.line != Line::Document {
            return true;
        }
        is_reached &= entry.is_async || matches!(entry.step, Step::Sheet);
        let stays = is_reached && entry.is_async;
        if !stays {
            forgotten.extend(entry.wait.take());
        }
        stays
    });
    for wait in forgotten {
        progress::has_come(scope, wait);
    }
}
