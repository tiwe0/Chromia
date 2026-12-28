//! Native `_notifyMO(type, targetNodeId, init)` mutation dispatch bridge and
//! zero-leak bootstrap handoff for `MutationObserver`.
//!
//! Uses direct Rust `DomState` ancestor traversal (`collect_dom_ancestors`)
//! for `subtree: true` matching, constructs native `MutationRecord`s, and
//! schedules microtask delivery without holding any `RefCell` borrow across
//! JS execution.

use super::mutation::{mo_deliver_microtask_cb, MutationObserverData, PRIV_MO_RECORDS};
use super::mutation_record::{new_mutation_record, RecordParts};
use super::{collect_dom_ancestors, schedule_microtask, ObserverRegistry};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const HOOK_NOTIFY_MO: &str = "__bo_notify_mo";
const HOOK_BIND_MO_NOTIFY: &str = "__bo_bind_mo_notify";

fn clone_node_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    init: v8::Local<v8::Object>,
    key: &str,
) -> v8::Local<'s, v8::Array> {
    if let Some(val) = get_prop(scope, init, key) {
        if let Ok(src) = v8::Local::<v8::Array>::try_from(val) {
            let len = src.length();
            let mut items = Vec::with_capacity(len as usize);
            for i in 0..len {
                if let Some(elem) = src.get_index(scope, i) {
                    items.push(elem);
                }
            }
            return v8::Array::new_with_elements(scope, &items);
        }
    }
    v8::Array::new(scope, 0)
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
        // Match either by stable arena `NodeId` (survives wrapper recreation)
        // or by V8 object identity hash (survives in-place leaf-node swaps
        // such as `spa_dom_extras_bootstrap.js::_swapLeafNode` on `characterData`).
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

fn opt_nullable_string(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Option<String> {
    let val = get_prop(scope, obj, key)?;
    if val.is_null() || val.is_undefined() {
        None
    } else {
        to_rust_string(scope, val)
    }
}

/// Native notification entry point captured privately by `dom_bootstrap.js`:
/// `_notifyMO(type, targetNodeId, init)`.
fn mo_notify_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let has_any = scope
        .get_slot::<ObserverRegistry>()
        .is_some_and(|r| !r.mutation.is_empty());
    if !has_any || args.length() < 3 {
        return;
    }

    let Some(rec_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let target_node_id = args.get(1).int32_value(scope).unwrap_or(-1);
    let Ok(init) = v8::Local::<v8::Object>::try_from(args.get(2)) else {
        return;
    };

    // Read all JS properties from `init` BEFORE borrowing any RefCell.
    // Guard `null`/`undefined` on nullable string fields so `{ attributeNamespace: null }`
    // stays JS `null` rather than coercing to `"null"`.
    let target_val = get_prop(scope, init, "target").unwrap_or_else(|| v8::null(scope).into());
    let target_hash = v8::Local::<v8::Object>::try_from(target_val)
        .ok()
        .map(|o| o.get_identity_hash().get());
    let added_nodes = clone_node_array(scope, init, "addedNodes");
    let removed_nodes = clone_node_array(scope, init, "removedNodes");
    let prev_sib =
        get_prop(scope, init, "previousSibling").unwrap_or_else(|| v8::null(scope).into());
    let next_sib = get_prop(scope, init, "nextSibling").unwrap_or_else(|| v8::null(scope).into());
    let attr_name = opt_nullable_string(scope, init, "attributeName");
    let attr_ns = opt_nullable_string(scope, init, "attributeNamespace");
    let raw_old_val = opt_nullable_string(scope, init, "oldValue");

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

    // Collect ancestor chain directly from Rust `DomState` (zero JS op calls).
    let ancestors = collect_dom_ancestors(scope, target_node_id);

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
                &rec_type,
                target_node_id,
                target_hash,
                &ancestors,
                attr_name.as_deref(),
            )
        };
        if !matched {
            continue;
        }

        let record_parts = RecordParts {
            record_type: rec_type.clone(),
            target: target_val,
            added_nodes,
            removed_nodes,
            previous_sibling: prev_sib,
            next_sibling: next_sib,
            attribute_name: attr_name.clone(),
            attribute_namespace: attr_ns.clone(),
            old_value: if want_old { raw_old_val.clone() } else { None },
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

/// Bind `mo_notify_cb` into `dom_bootstrap.js`'s private closure with ZERO
/// permanent globals on `window` or child realms:
/// - **Snapshot-restore mode**: `dom_bootstrap.js` exposed a configurable
///   one-shot `globalThis.__bo_bind_mo_notify(fn)`; invoke and delete it.
/// - **Non-snapshot mode**: expose configurable, non-enumerable
///   `globalThis.__bo_notify_mo` that `dom_bootstrap.js` captures and deletes
///   immediately (plus `cleanup_bootstrap.js` strips it as defense-in-depth).
pub(super) fn bind_mo_notify_hook(scope: &mut v8::PinScope) {
    let Some(notify_fn) = v8::Function::builder(mo_notify_cb)
        .length(3)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let global = scope.get_current_context().global(scope);

    if let Some(binder_val) = get_prop(scope, global, HOOK_BIND_MO_NOTIFY) {
        if let Ok(binder_fn) = v8::Local::<v8::Function>::try_from(binder_val) {
            let _ = binder_fn.call(scope, global.into(), &[notify_fn.into()]);
            if let Some(k) = v8_str(scope, HOOK_BIND_MO_NOTIFY) {
                let _ = global.delete(scope, k.into());
            }
            return;
        }
    }

    if let Some(k) = v8_str(scope, HOOK_NOTIFY_MO) {
        let _ = global.define_own_property(
            scope,
            k.into(),
            notify_fn.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
}
