//! Insertion-ordered execution queue for dynamic `<script async=false>` elements
//! (WHATWG HTML §4.12.1.1).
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

/// Pure-POD queue entry for a dynamically inserted `<script async=false>` element.
pub(super) struct OrderedScriptEntry {
    pub(super) slot_id: u64,
    pub(super) url: String,
    /// `None` while download is in flight; `Some(Ok(code))` when ready to execute;
    /// `Some(Err(()))` when blocked/failed (fires `error` and unblocks subsequent scripts).
    pub(super) outcome: Option<Result<String, ()>>,
}

/// Reserve an ordered execution slot for `script_el` BEFORE kicking off its
/// parallel `op_fetch_resource_async` fetch. Increments `__pendingScripts`.
pub(super) fn enqueue_ordered_script(
    scope: &mut v8::PinScope,
    script_el: v8::Local<v8::Object>,
    full_url: &str,
) -> Option<(u64, u64)> {
    let rc = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default)?;
    let (slot_id, generation) = {
        let mut st = rc.borrow_mut();
        st.next_ordered_slot = st.next_ordered_slot.wrapping_add(1).max(1);
        let id = st.next_ordered_slot;
        st.ordered_scripts.push_back(OrderedScriptEntry {
            slot_id: id,
            url: full_url.to_string(),
            outcome: None,
        });
        (id, st.generation)
    };
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_ORDERED_SCRIPT_ELS) {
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
/// entry from the front of the queue in exact insertion order.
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
    {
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
    }

    loop {
        if current_generation(scope) != captured_gen {
            return;
        }
        let next_ready = {
            let mut st = rc.borrow_mut();
            if st.generation != captured_gen {
                return;
            }
            if st
                .ordered_scripts
                .front()
                .is_some_and(|e| e.outcome.is_some())
            {
                st.ordered_scripts.pop_front()
            } else {
                None
            }
        };
        let Some(entry) = next_ready else {
            break;
        };
        let el_opt = take_script_element(scope, entry.slot_id);
        match entry.outcome {
            Some(Ok(code)) => {
                if let Some(el) = el_opt {
                    eval_classic_script(scope, el, &code, &entry.url);
                    if current_generation(scope) == captured_gen {
                        fire_script_event(scope, el, "load");
                    }
                }
            }
            Some(Err(())) | None => {
                if let Some(el) = el_opt {
                    fire_script_event(scope, el, "error");
                }
            }
        }
        if current_generation(scope) == captured_gen {
            adjust_pending_scripts(scope, -1);
        }
    }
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
