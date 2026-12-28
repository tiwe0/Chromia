//! Native V8 WHATWG DOM §4.3 `MutationObserver` (+ Window alias
//! `WebKitMutationObserver === MutationObserver`).
//!
//! - Zero `v8::Global` GC-cycle roots: callbacks, record queues, and observed
//!   targets live in `v8::Private` slots on the JS wrappers, and each observed
//!   target node carries a `v8::Private` `v8::Set` referencing its active
//!   observers (the spec-exact `target -> observer` GC edge). The isolate
//!   registry holds ONLY `v8::Weak<v8::Object>` handles.
//! - Zero `RefCell` borrows held across V8/JS execution: every `borrow()` /
//!   `borrow_mut()` finishes inside a tight block before any JS call or
//!   callback invocation.

use super::mutation_notify::bind_mo_notify_hook;
use super::mutation_record::install_mutation_record;
use super::{
    dict_get, dict_opt_bool, get_or_create_private_set, get_private_set, is_dom_node, set_objects,
    try_dom_node_id, ObserverRegistry,
};
use crate::js_runtime::webidl::builder::{
    define_on_global, get_private, require_construct_call, set_private, throw_type_error,
    to_rust_string, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_MO_CALLBACK: &str = "__bo_mo_callback__";
pub(super) const PRIV_MO_RECORDS: &str = "__bo_mo_records__";
const PRIV_MO_TARGETS: &str = "__bo_mo_targets__";
const PRIV_NODE_MOS: &str = "__bo_node_mos__";

#[derive(Clone)]
pub(super) struct MoOptions {
    pub child_list: bool,
    pub attributes: bool,
    pub character_data: bool,
    pub subtree: bool,
    pub attribute_old_value: bool,
    pub character_data_old_value: bool,
    pub attribute_filter: Option<Vec<String>>,
}

#[derive(Clone)]
pub(super) struct MoRegistration {
    /// Arena `NodeId` when observing a DOM node (`>= 0`).
    pub node_id: Option<i32>,
    /// V8 identity hash of the target JS wrapper (fallback for detached /
    /// non-arena nodes).
    pub target_hash: i32,
    pub options: MoOptions,
}

/// Pure POD backing state for a native `MutationObserver`.
pub(super) struct MutationObserverData {
    pub active: bool,
    pub scheduled: bool,
    pub registrations: Vec<MoRegistration>,
}

impl MutationObserverData {
    fn new() -> Self {
        Self {
            active: false,
            scheduled: false,
            registrations: Vec::new(),
        }
    }
}

fn mo_require_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<(u32, Rc<RefCell<MutationObserverData>>)> {
    let Some((_, handle_id)) =
        WebIdlStore::unwrap_handle(scope, this.into(), InterfaceId::MutationObserver)
    else {
        throw_type_error(scope, "Illegal invocation");
        return None;
    };
    let Some(rc) = WebIdlStore::clone_rc::<MutationObserverData>(
        scope,
        this.into(),
        InterfaceId::MutationObserver,
    ) else {
        throw_type_error(scope, "Illegal invocation");
        return None;
    };
    Some((handle_id, rc))
}

fn mo_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "MutationObserver") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'MutationObserver': 1 argument required, but only 0 present.",
        );
        return;
    }
    let cb_val = args.get(0);
    if !cb_val.is_function() {
        throw_type_error(
            scope,
            "Failed to construct 'MutationObserver': parameter 1 is not of type 'Function'.",
        );
        return;
    }
    let this = args.this();
    let records = v8::Array::new(scope, 0);
    set_private(scope, this, PRIV_MO_CALLBACK, cb_val);
    set_private(scope, this, PRIV_MO_RECORDS, records.into());
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::MutationObserver,
        Rc::new(RefCell::new(MutationObserverData::new())),
    );
}

/// Parse & validate `MutationObserverInit` per WHATWG DOM §4.3.1 BEFORE
/// borrowing any `RefCell` (safe against re-entrant getters / `toString()`).
fn parse_mo_options(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Option<MoOptions> {
    let mut child_list = false;
    let mut attributes: Option<bool> = None;
    let mut character_data: Option<bool> = None;
    let mut subtree = false;
    let mut attribute_old_value: Option<bool> = None;
    let mut character_data_old_value: Option<bool> = None;
    let mut attribute_filter: Option<Vec<String>> = None;

    if !val.is_undefined() && !val.is_null() {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
            throw_type_error(
                scope,
                "Failed to execute 'observe' on 'MutationObserver': The provided value is not of type 'MutationObserverInit'.",
            );
            return None;
        };
        if let Some(b) = dict_opt_bool(scope, obj, "childList").ok()? {
            child_list = b;
        }
        attributes = dict_opt_bool(scope, obj, "attributes").ok()?;
        character_data = dict_opt_bool(scope, obj, "characterData").ok()?;
        if let Some(b) = dict_opt_bool(scope, obj, "subtree").ok()? {
            subtree = b;
        }
        attribute_old_value = dict_opt_bool(scope, obj, "attributeOldValue").ok()?;
        character_data_old_value = dict_opt_bool(scope, obj, "characterDataOldValue").ok()?;

        if let Some(filter_val) = dict_get(scope, obj, "attributeFilter").ok()? {
            attribute_filter = Some(parse_attribute_filter(scope, filter_val)?);
        }
    }

    // WHATWG DOM §4.3.1 defaulting & cross-field validation.
    if attributes.is_none() && (attribute_old_value.is_some() || attribute_filter.is_some()) {
        attributes = Some(true);
    }
    if character_data.is_none() && character_data_old_value.is_some() {
        character_data = Some(true);
    }
    let attributes_b = attributes.unwrap_or(false);
    let character_data_b = character_data.unwrap_or(false);

    if !child_list && !attributes_b && !character_data_b {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': The options object must set 'childList', 'attributes', or 'characterData' to 'true'.",
        );
        return None;
    }
    if attribute_old_value == Some(true) && !attributes_b {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': The options object may only set 'attributeOldValue' to 'true' when 'attributes' is true or not present.",
        );
        return None;
    }
    if attribute_filter.is_some() && !attributes_b {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': The options object may only set 'attributeFilter' when 'attributes' is true or not present.",
        );
        return None;
    }
    if character_data_old_value == Some(true) && !character_data_b {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': The options object may only set 'characterDataOldValue' to 'true' when 'characterData' is true or not present.",
        );
        return None;
    }

    Some(MoOptions {
        child_list,
        attributes: attributes_b,
        character_data: character_data_b,
        subtree,
        attribute_old_value: attribute_old_value.unwrap_or(false),
        character_data_old_value: character_data_old_value.unwrap_or(false),
        attribute_filter,
    })
}

fn parse_attribute_filter(
    scope: &mut v8::PinScope,
    filter_val: v8::Local<v8::Value>,
) -> Option<Vec<String>> {
    let mut names = Vec::new();
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(filter_val) {
        for i in 0..arr.length() {
            let item = arr.get_index(scope, i)?;
            names.push(to_rust_string(scope, item)?);
        }
        return Some(names);
    }
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(filter_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': Failed to read the 'attributeFilter' property from 'MutationObserverInit': The provided value cannot be converted to a sequence.",
        );
        return None;
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    let iter_fn_val = iter_obj.get(scope, sym_iter.into())?;
    let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_fn_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': Failed to read the 'attributeFilter' property from 'MutationObserverInit': The object must have a callable @@iterator property.",
        );
        return None;
    };
    let iter = iter_fn.call(scope, iter_obj.into(), &[])?;
    let Ok(iter_o) = v8::Local::<v8::Object>::try_from(iter) else {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': Result of the Symbol.iterator method is not an object.",
        );
        return None;
    };
    let next_val = dict_get(scope, iter_o, "next").ok()?;
    let Some(Ok(next_fn)) = next_val.map(v8::Local::<v8::Function>::try_from) else {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': Iterator 'next' property is not callable.",
        );
        return None;
    };
    for _ in 0..4096 {
        let step = next_fn.call(scope, iter_o.into(), &[])?;
        let Ok(step_o) = v8::Local::<v8::Object>::try_from(step) else {
            throw_type_error(
                scope,
                "Failed to execute 'observe' on 'MutationObserver': Iterator result is not an object.",
            );
            return None;
        };
        if dict_opt_bool(scope, step_o, "done").ok()?.unwrap_or(false) {
            break;
        }
        let v = dict_get(scope, step_o, "value")
            .ok()?
            .unwrap_or_else(|| v8::undefined(scope).into());
        names.push(to_rust_string(scope, v)?);
    }
    Some(names)
}

fn mo_observe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some((handle_id, rc)) = mo_require_rc(scope, this) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(target_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'.",
        );
        return;
    };
    if !is_dom_node(scope, target_obj) {
        throw_type_error(
            scope,
            "Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'.",
        );
        return;
    }
    let opts_val = if args.length() >= 2 {
        args.get(1)
    } else {
        v8::undefined(scope).into()
    };
    let Some(options) = parse_mo_options(scope, opts_val) else {
        return;
    };
    let node_id = try_dom_node_id(scope, target_obj);
    let target_hash = target_obj.get_identity_hash().get();

    // Update Rust registrations in a tight RefCell borrow (ZERO JS calls).
    // Match by either V8 object identity hash (survives in-place leaf-node
    // swaps such as `_swapLeafNode`) or arena `NodeId` so re-observing the
    // same target replaces options in place per WHATWG DOM §4.3.1.
    {
        let mut st = rc.borrow_mut();
        let existing = st
            .registrations
            .iter_mut()
            .find(|r| r.target_hash == target_hash || (node_id.is_some() && r.node_id == node_id));
        if let Some(reg) = existing {
            reg.node_id = node_id;
            reg.target_hash = target_hash;
            reg.options = options;
        } else {
            st.registrations.push(MoRegistration {
                node_id,
                target_hash,
                options,
            });
        }
        st.active = true;
    }

    // Wire spec-exact V8-heap edges via `v8::Private` sets (zero `v8::Global`s):
    // `target -> observer` keeps observer alive while target is reachable;
    // `observer -> target` lets `disconnect()` unlink cleanly.
    if let Some(obs_targets) = get_or_create_private_set(scope, this, PRIV_MO_TARGETS) {
        let _ = obs_targets.add(scope, target_obj.into());
    }
    if let Some(node_mos) = get_or_create_private_set(scope, target_obj, PRIV_NODE_MOS) {
        let _ = node_mos.add(scope, this.into());
    }

    ObserverRegistry::ensure(scope);
    let weak = v8::Weak::new(scope, this);
    if let Some(reg) = scope.get_slot_mut::<ObserverRegistry>() {
        if !reg.mutation.iter().any(|(id, _)| *id == handle_id) {
            reg.mutation.push((handle_id, weak));
        }
    }
}

fn disconnect_observer_inner(
    scope: &mut v8::PinScope,
    obs: v8::Local<v8::Object>,
    handle_id: u32,
    rc: &Rc<RefCell<MutationObserverData>>,
) {
    {
        let mut st = rc.borrow_mut();
        st.active = false;
        st.scheduled = false;
        st.registrations.clear();
    }
    if let Some(obs_targets) = get_private_set(scope, obs, PRIV_MO_TARGETS) {
        for target_obj in set_objects(scope, obs_targets) {
            if let Some(node_mos) = get_private_set(scope, target_obj, PRIV_NODE_MOS) {
                let _ = node_mos.delete(scope, obs.into());
            }
        }
        obs_targets.clear();
    }
    let empty = v8::Array::new(scope, 0);
    set_private(scope, obs, PRIV_MO_RECORDS, empty.into());
    if let Some(reg) = scope.get_slot_mut::<ObserverRegistry>() {
        reg.mutation.retain(|(id, _)| *id != handle_id);
    }
}

fn mo_disconnect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some((handle_id, rc)) = mo_require_rc(scope, this) else {
        return;
    };
    disconnect_observer_inner(scope, this, handle_id, &rc);
}

fn swap_records<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obs: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Array> {
    let current = get_private(scope, obs, PRIV_MO_RECORDS)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
        .unwrap_or_else(|| v8::Array::new(scope, 0));
    let fresh = v8::Array::new(scope, 0);
    set_private(scope, obs, PRIV_MO_RECORDS, fresh.into());
    current
}

fn mo_take_records<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if mo_require_rc(scope, this).is_none() {
        return;
    }
    let batch = swap_records(scope, this);
    rv.set(batch.into());
}

pub(super) fn mo_deliver_microtask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(obs) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) = WebIdlStore::clone_rc::<MutationObserverData>(
        scope,
        obs.into(),
        InterfaceId::MutationObserver,
    ) else {
        return;
    };
    let is_active = {
        let mut st = rc.borrow_mut();
        st.scheduled = false;
        st.active
    };
    if !is_active {
        return;
    }
    let batch = swap_records(scope, obs);
    if batch.length() == 0 {
        return;
    }
    if let Some(cb_val) = get_private(scope, obs, PRIV_MO_CALLBACK) {
        if let Ok(cb) = v8::Local::<v8::Function>::try_from(cb_val) {
            let _ = cb.call(scope, obs.into(), &[batch.into(), obs.into()]);
        }
    }
}

/// Expose `globalThis.WebKitMutationObserver === globalThis.MutationObserver`
/// non-enumerably (matching Chrome 148 in main window & child iframe realms).
fn alias_webkit_mutation_observer(scope: &mut v8::PinScope) {
    if let Some(mo_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::MutationObserver) {
        define_on_global(scope, "WebKitMutationObserver", mo_ctor.into());
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    install_mutation_record(scope);

    InterfaceBuilder::new(scope, InterfaceId::MutationObserver, mo_ctor, 1)
        .method("disconnect", mo_disconnect, 0)
        .method("observe", mo_observe, 1)
        .method("takeRecords", mo_take_records, 0)
        .finish();

    alias_webkit_mutation_observer(scope);
    WebIdlStore::register_context_hook(scope, alias_webkit_mutation_observer);
    bind_mo_notify_hook(scope);
}

pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let entries = scope
        .get_slot_mut::<ObserverRegistry>()
        .map(|r| std::mem::take(&mut r.mutation))
        .unwrap_or_default();
    for (handle_id, weak) in entries {
        let Some(obs) = weak.to_local(scope) else {
            continue;
        };
        if let Some(rc) = WebIdlStore::clone_rc::<MutationObserverData>(
            scope,
            obs.into(),
            InterfaceId::MutationObserver,
        ) {
            disconnect_observer_inner(scope, obs, handle_id, &rc);
        }
    }
}
