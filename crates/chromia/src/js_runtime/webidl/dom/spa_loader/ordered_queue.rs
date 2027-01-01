//! Insertion-ordered execution of dynamic `<script async=false>` elements
//! (WHATWG HTML §4.12.1.1), and of the scripts of a document that
//! `document.close()` has completed.
//!
//! Fetches fly in parallel via `op_fetch_resource_async` over the shared HTTP/2
//! pool while execution drains strictly in DOM insertion order.
//!
//! GC & re-entrancy invariants:
//! - Pure-POD [`OrderedScriptEntry`] queue lives in [`SpaLoaderState`]; JS
//!   `HTMLScriptElement` wrappers live exclusively in a per-context
//!   `v8::Private` `v8::Map` (`PRIV_ORDERED_SCRIPT_ELS`) — **zero `v8::Global`
//!   cycles**.
//! - Every `RefCell` borrow on `SpaLoaderState` is dropped BEFORE invoking
//!   `eval_classic_script` or dispatching `load`/`error` events, so re-entrant
//!   script insertions or warm resets during execution never panic or deadlock.

use super::{
    SpaLoaderState, adjust_pending_scripts, async_loaders::fire_script_event, current_generation,
    eval_classic_script,
};
use crate::js_runtime::webidl::builder::{
    clear_global_private_map, get_or_create_global_private_map,
};
use crate::js_runtime::webidl::store::WebIdlStore;
use deno_core::v8;

const PRIV_ORDERED_SCRIPT_ELS: &str = "__bo_spa_ordered_script_els__";

/// The scripts that wait for each other.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Line {
    /// Those that scripts have put into the page with `async = false`.
    Added,
    /// Those of a document that `document.close()` has completed.
    Document,
}

/// What is at a place in a line.
#[derive(Clone, Copy)]
enum Step {
    /// A script with a source. It hears whether that could be loaded.
    Loaded,
    /// A script with its code in the element.
    Inline,
    /// The end of a document.
    End(fn(&mut v8::PinScope)),
}

/// Pure-POD entry of a line, which holds no V8 handle.
pub(super) struct OrderedScriptEntry {
    step: Step,
    line: Line,
    pub(super) slot_id: u64,
    pub(super) url: String,
    /// `None` while download is in flight; `Some(Ok(code))` when ready to execute;
    /// `Some(Err(()))` when download failed.
    pub(super) outcome: Option<Result<String, ()>>,
}

/// Put `script_el`, whose source is loaded from `full_url`, at the end of `line`
/// and return `(slot_id, generation)`.
pub(super) fn enqueue_ordered_script(
    scope: &mut v8::PinScope,
    line: Line,
    script_el: v8::Local<v8::Object>,
    full_url: &str,
) -> Option<(u64, u64)> {
    enqueue(scope, line, Step::Loaded, Some(script_el), full_url)
}

/// Run the `code` of a script of the document when all those before it have run.
pub(super) fn run_in_order(
    scope: &mut v8::PinScope,
    script_el: v8::Local<v8::Object>,
    code: String,
) {
    let place = enqueue(
        scope,
        Line::Document,
        Step::Inline,
        Some(script_el),
        "inline",
    );
    if let Some((slot, generation)) = place {
        complete_ordered_script(scope, slot, generation, Ok(code));
    }
}

/// Call `next` when all scripts of the document have run.
pub(super) fn after_scripts(scope: &mut v8::PinScope, next: fn(&mut v8::PinScope)) {
    if let Some((slot, generation)) = enqueue(scope, Line::Document, Step::End(next), None, "") {
        complete_ordered_script(scope, slot, generation, Ok(String::new()));
    }
}

fn enqueue(
    scope: &mut v8::PinScope,
    line: Line,
    step: Step,
    script_el: Option<v8::Local<v8::Object>>,
    full_url: &str,
) -> Option<(u64, u64)> {
    let rc = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default)?;
    let (slot_id, generation) = {
        let mut st = rc.borrow_mut();
        st.next_ordered_slot = st.next_ordered_slot.wrapping_add(1).max(1);
        let id = st.next_ordered_slot;
        st.ordered_scripts.push_back(OrderedScriptEntry {
            step,
            line,
            slot_id: id,
            url: full_url.to_string(),
            outcome: None,
        });
        (id, st.generation)
    };
    if let Some(script_el) = script_el
        && let Some(map) = get_or_create_global_private_map(scope, PRIV_ORDERED_SCRIPT_ELS)
    {
        let key = v8::Number::new(scope, slot_id as f64);
        let _ = map.set(scope, key.into(), script_el.into());
    }
    adjust_pending_scripts(scope, 1);
    Some((slot_id, generation))
}

fn take_script_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    slot_id: u64,
) -> Option<v8::Local<'s, v8::Object>> {
    let map = get_or_create_global_private_map(scope, PRIV_ORDERED_SCRIPT_ELS)?;
    let key = v8::Number::new(scope, slot_id as f64);
    let val = map.get(scope, key.into())?;
    let _ = map.delete(scope, key.into());
    v8::Local::<v8::Object>::try_from(val).ok()
}

/// Record the download outcome for `slot_id` and drain every contiguous ready
/// entry from the front of its line in exact insertion order.
pub(super) fn complete_ordered_script(
    scope: &mut v8::PinScope,
    slot_id: u64,
    captured_gen: u64,
    outcome: Result<String, ()>,
) {
    if current_generation(scope) != captured_gen {
        return;
    }
    let Some(rc) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) else {
        return;
    };
    let line = {
        let mut st = rc.borrow_mut();
        if st.generation != captured_gen {
            return;
        }
        let Some(entry) = st.ordered_scripts.iter_mut().find(|e| e.slot_id == slot_id) else {
            return;
        };
        if entry.outcome.is_some() {
            return;
        }
        entry.outcome = Some(outcome);
        entry.line
    };

    loop {
        if current_generation(scope) != captured_gen {
            return;
        }
        let next_ready = {
            let mut st = rc.borrow_mut();
            if st.generation != captured_gen {
                return;
            }
            let first = st.ordered_scripts.iter().position(|e| e.line == line);
            first
                .filter(|&first| st.ordered_scripts[first].outcome.is_some())
                .and_then(|first| st.ordered_scripts.remove(first))
        };
        let Some(entry) = next_ready else {
            break;
        };
        let el_opt = take_script_element(scope, entry.slot_id);
        match (entry.step, entry.outcome, el_opt) {
            (Step::End(next), ..) => next(scope),
            (step, Some(Ok(code)), Some(el)) => {
                eval_classic_script(scope, el, &code, &entry.url);
                let is_loaded = matches!(step, Step::Loaded);
                if is_loaded && current_generation(scope) == captured_gen {
                    fire_script_event(scope, el, "load");
                }
            }
            (_, _, Some(el)) => fire_script_event(scope, el, "error"),
            _ => {}
        }
        if current_generation(scope) == captured_gen {
            adjust_pending_scripts(scope, -1);
        }
    }
}

/// Forget the scripts of the document that have not run yet.
pub(super) fn forget_document(scope: &mut v8::PinScope) {
    let Some(rc) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) else {
        return;
    };
    let mut forgotten = Vec::new();
    rc.borrow_mut().ordered_scripts.retain(|entry| {
        if entry.line == Line::Document {
            forgotten.push(entry.slot_id);
        }
        entry.line != Line::Document
    });
    for &slot in &forgotten {
        let _ = take_script_element(scope, slot);
    }
    adjust_pending_scripts(scope, -(forgotten.len() as i32));
}

/// Clear all pending ordered script entries and drop their `v8::Private`
/// wrapper references on warm page reuse (`Page::reset_for_reuse`).
pub(super) fn reset_ordered_queue(scope: &mut v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<SpaLoaderState>(scope) {
        let mut st = rc.borrow_mut();
        st.ordered_scripts.clear();
    }
    clear_global_private_map(scope, PRIV_ORDERED_SCRIPT_ELS);
}
