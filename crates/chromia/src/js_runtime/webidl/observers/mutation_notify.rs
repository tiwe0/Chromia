//! Direct Rust `MutationObserver` mutation dispatch (`notify_mutation_direct`).
//!
//! Uses direct Rust `DomState` ancestor traversal (`collect_dom_ancestors`)
//! for `subtree: true` matching, constructs native `MutationRecord`s, and
//! schedules microtask delivery without holding any `RefCell` borrow across
//! JS execution. Replaces the legacy Wave 2 JS `__bo_notify_mo` bridge now
//! that all Core DOM tree mutations live natively in `webidl::dom`.

use super::mutation::{mo_deliver_microtask_cb, MutationObserverData, PRIV_MO_RECORDS};
use super::mutation_record::{new_mutation_record, RecordParts};
use super::{collect_dom_ancestors, schedule_microtask, ObserverRegistry};
use crate::js_runtime::webidl::builder::{get_private, set_private};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

/// Direct Rust-to-`MutationObserver` notification payload (zero JS bridge
/// round-trip). Construct only when [`has_active_mutation_observers`] is `true`.
pub struct DirectMutation<'s> {
    /// `"childList"`, `"attributes"`, or `"characterData"`.
    pub record_type: &'static str,
    /// Stable arena `NodeId` of the target node (`-1` if detached/synthetic).
    pub target_node_id: i32,
    /// JS target wrapper (`Node`, `Element`, `CharacterData`, etc.).
    pub target: v8::Local<'s, v8::Value>,
    /// Added child wrappers (`"childList"` only).
    pub added_nodes: Vec<v8::Local<'s, v8::Value>>,
    /// Removed child wrappers (`"childList"` only).
    pub removed_nodes: Vec<v8::Local<'s, v8::Value>>,
    /// Previous sibling wrapper (`None` → JS `null`).
    pub previous_sibling: Option<v8::Local<'s, v8::Value>>,
    /// Next sibling wrapper (`None` → JS `null`).
    pub next_sibling: Option<v8::Local<'s, v8::Value>>,
    /// Mutated attribute local name (`"attributes"` only).
    pub attribute_name: Option<String>,
    /// Mutated attribute namespace URI (`"attributes"` only).
    pub attribute_namespace: Option<String>,
    /// Previous attribute or characterData value (delivered only when observer
    /// requested `attributeOldValue` / `characterDataOldValue`).
    pub old_value: Option<String>,
}

/// Returns `true` iff at least one `MutationObserver` is currently registered
/// in this isolate. Allows native DOM mutations to skip wrapper construction
/// completely on the common path when no observer is active.
#[inline]
pub fn has_active_mutation_observers(scope: &v8::PinScope) -> bool {
    scope
        .get_slot::<ObserverRegistry>()
        .is_some_and(|r| !r.mutation.is_empty())
}

/// Evaluate whether `st` matches the incoming mutation and whether `oldValue`
/// should be exposed per WHATWG DOM §4.3.2. Returns `(matched, include_old_value)`.
fn match_observer_registrations(
    st: &MutationObserverData,
    rec_type: &str,
    target_node_id: i32,
    target_hash: Option<i32>,
    ancestors: &[i32],
    attr_name: Option<&str>,
) -> (bool, bool) {
    if !st.active {
        return (false, false);
    }
    let mut matched = false;
    let mut want_old = false;

    for reg in &st.registrations {
        let is_direct = target_hash.is_some_and(|h| h == reg.target_hash)
            || (target_node_id >= 0 && reg.node_id == Some(target_node_id));
        let is_subtree_ancestor = !is_direct
            && reg.options.subtree
            && reg
                .node_id
                .is_some_and(|rid| ancestors.iter().skip(1).any(|&aid| aid == rid));

        if !is_direct && !is_subtree_ancestor {
            continue;
        }
        match rec_type {
            "childList" => {
                if reg.options.child_list {
                    matched = true;
                }
            }
            "attributes" => {
                if !reg.options.attributes {
                    continue;
                }
                if let Some(ref filter) = reg.options.attribute_filter {
                    let Some(name) = attr_name else {
                        continue;
                    };
                    if !filter.iter().any(|f| f == name) {
                        continue;
                    }
                }
                matched = true;
                if reg.options.attribute_old_value {
                    want_old = true;
                }
            }
            "characterData" => {
                if reg.options.character_data {
                    matched = true;
                    if reg.options.character_data_old_value {
                        want_old = true;
                    }
                }
            }
            _ => {}
        }
    }

    (matched, want_old)
}

struct DispatchPayload<'s> {
    rec_type: String,
    target_node_id: i32,
    target_val: v8::Local<'s, v8::Value>,
    added_nodes: v8::Local<'s, v8::Array>,
    removed_nodes: v8::Local<'s, v8::Array>,
    prev_sib: v8::Local<'s, v8::Value>,
    next_sib: v8::Local<'s, v8::Value>,
    attr_name: Option<String>,
    attr_ns: Option<String>,
    raw_old_val: Option<String>,
}

/// Dispatch a mutation record to all matching live observers. Holds ZERO
/// `RefCell` borrows across V8/JS execution.
fn dispatch_mutation_record<'s>(scope: &mut v8::PinScope<'s, '_>, p: DispatchPayload<'s>) {
    let target_hash = v8::Local::<v8::Object>::try_from(p.target_val)
        .ok()
        .map(|o| o.get_identity_hash().get());

    // Collect live `v8::Local` observers from the weak registry and prune dead weaks.
    let mut live_observers: Vec<v8::Local<v8::Object>> = Vec::new();
    let mut alive_indices: Vec<usize> = Vec::new();
    let total = scope
        .get_slot::<ObserverRegistry>()
        .map(|r| r.mutation.len())
        .unwrap_or(0);
    for idx in 0..total {
        let maybe_local = scope
            .get_slot::<ObserverRegistry>()
            .and_then(|r| r.mutation.get(idx))
            .and_then(|(_, w)| w.to_local(scope));
        if let Some(local) = maybe_local {
            live_observers.push(local);
            alive_indices.push(idx);
        }
    }
    if alive_indices.len() != total {
        if let Some(reg) = scope.get_slot_mut::<ObserverRegistry>() {
            let mut keep_iter = alive_indices.into_iter().peekable();
            let mut i = 0usize;
            reg.mutation.retain(|_| {
                let keep = keep_iter.peek().copied() == Some(i);
                if keep {
                    keep_iter.next();
                }
                i += 1;
                keep
            });
        }
    }
    if live_observers.is_empty() {
        return;
    }

    let ancestors = collect_dom_ancestors(scope, p.target_node_id);

    for obs in live_observers {
        let Some(rc) = WebIdlStore::clone_rc::<MutationObserverData>(
            scope,
            obs.into(),
            InterfaceId::MutationObserver,
        ) else {
            continue;
        };
        let (matched, want_old) = {
            let st = rc.borrow();
            match_observer_registrations(
                &st,
                &p.rec_type,
                p.target_node_id,
                target_hash,
                &ancestors,
                p.attr_name.as_deref(),
            )
        };
        if !matched {
            continue;
        }

        let record_parts = RecordParts {
            record_type: p.rec_type.clone(),
            target: p.target_val,
            added_nodes: p.added_nodes,
            removed_nodes: p.removed_nodes,
            previous_sibling: p.prev_sib,
            next_sibling: p.next_sib,
            attribute_name: p.attr_name.clone(),
            attribute_namespace: p.attr_ns.clone(),
            old_value: if want_old {
                p.raw_old_val.clone()
            } else {
                None
            },
        };
        let Some(rec_obj) = new_mutation_record(scope, record_parts) else {
            continue;
        };

        let records_arr = get_private(scope, obs, PRIV_MO_RECORDS)
            .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
            .unwrap_or_else(|| {
                let a = v8::Array::new(scope, 0);
                set_private(scope, obs, PRIV_MO_RECORDS, a.into());
                a
            });
        let idx = records_arr.length();
        let _ = records_arr.set_index(scope, idx, rec_obj.into());

        let should_schedule = {
            let mut st = rc.borrow_mut();
            if !st.scheduled {
                st.scheduled = true;
                true
            } else {
                false
            }
        };
        if should_schedule {
            schedule_microtask(scope, mo_deliver_microtask_cb, obs.into());
        }
    }
}

/// Notify all matching `MutationObserver`s directly from native Rust DOM
/// mutation code (zero JS `__bo_notify_mo` round-trip, zero `RefCell` borrows
/// held across V8 calls).
pub fn notify_mutation_direct<'s, 'm>(
    scope: &mut v8::PinScope<'s, '_>,
    mutation: DirectMutation<'m>,
) {
    if !has_active_mutation_observers(scope) {
        return;
    }
    // Re-bind incoming `'m` locals to the current scope lifetime `'s` via
    // V8 arrays (zero `unsafe`, zero `v8::Global`, zero caller lifetime noise).
    let added_nodes = v8::Array::new(scope, mutation.added_nodes.len() as i32);
    for (i, item) in mutation.added_nodes.iter().enumerate() {
        let _ = added_nodes.set_index(scope, i as u32, *item);
    }
    let removed_nodes = v8::Array::new(scope, mutation.removed_nodes.len() as i32);
    for (i, item) in mutation.removed_nodes.iter().enumerate() {
        let _ = removed_nodes.set_index(scope, i as u32, *item);
    }
    let scratch = v8::Array::new(scope, 3);
    let _ = scratch.set_index(scope, 0, mutation.target);
    if let Some(prev) = mutation.previous_sibling {
        let _ = scratch.set_index(scope, 1, prev);
    }
    if let Some(next) = mutation.next_sibling {
        let _ = scratch.set_index(scope, 2, next);
    }
    let target_val = scratch
        .get_index(scope, 0)
        .unwrap_or_else(|| v8::null(scope).into());
    let prev_sib = if mutation.previous_sibling.is_some() {
        scratch
            .get_index(scope, 1)
            .unwrap_or_else(|| v8::null(scope).into())
    } else {
        v8::null(scope).into()
    };
    let next_sib = if mutation.next_sibling.is_some() {
        scratch
            .get_index(scope, 2)
            .unwrap_or_else(|| v8::null(scope).into())
    } else {
        v8::null(scope).into()
    };
    dispatch_mutation_record(
        scope,
        DispatchPayload {
            rec_type: mutation.record_type.to_string(),
            target_node_id: mutation.target_node_id,
            target_val,
            added_nodes,
            removed_nodes,
            prev_sib,
            next_sib,
            attr_name: mutation.attribute_name,
            attr_ns: mutation.attribute_namespace,
            raw_old_val: mutation.old_value,
        },
    );
}

/// Legacy JS `__bo_notify_mo` hook installer — retired in Wave 3B now that all
/// DOM mutations invoke [`notify_mutation_direct`] directly in Rust.
pub(super) fn bind_mo_notify_hook(_scope: &mut v8::PinScope) {}
