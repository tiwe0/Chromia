//! `NavigationHistoryEntry` and `NavigationCurrentEntryChangeEvent` callbacks
//! and wrapper caching for the WHATWG HTML Navigation API.

use super::navigation_api::{
    NavigationTemplates, PRIV_NAV_ENTRY_CACHE, PRIV_NAV_STATES_MAP, get_handler_slot,
    set_handler_slot, sync_initial_url,
};
use super::{HistoryEntry, clone_history_state, get_or_create_history_state};
use crate::js_runtime::webidl::builder::{
    get_or_create_global_private_map, get_private, get_prop, set_private, throw_type_error,
    to_rust_string, try_get_prop, v8_str,
};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::store::WebIdlStore;
use deno_core::v8;

const PRIV_NHE_ID: &str = "__chromia_nhe_id__";
const PRIV_NHE_KEY: &str = "__chromia_nhe_key__";
const PRIV_NHE_URL: &str = "__chromia_nhe_url__";
const PRIV_NHE_SAME_DOC: &str = "__chromia_nhe_same_doc__";
const PRIV_NHE_STATE_ID: &str = "__chromia_nhe_state_id__";
const PRIV_NHE_ONDISPOSE: &str = "__chromia_nhe_ondispose__";
const PRIV_NCECE_TYPE: &str = "__chromia_ncece_type__";
const PRIV_NCECE_FROM: &str = "__chromia_ncece_from__";

/// Build or retrieve the cached `NavigationHistoryEntry` wrapper for `entry`.
pub(super) fn get_or_create_entry_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entry: &HistoryEntry,
) -> Option<v8::Local<'s, v8::Object>> {
    let cache = get_or_create_global_private_map(scope, PRIV_NAV_ENTRY_CACHE)?;
    let key_v8 = v8_str(scope, &entry.nav_id)?;
    let obj = if let Some(existing) = cache.get(scope, key_v8.into())
        && let Ok(o) = v8::Local::<v8::Object>::try_from(existing)
    {
        o
    } else {
        let tmpl = {
            let g = &scope.get_slot::<NavigationTemplates>()?.entry;
            v8::Local::new(scope, g)
        };
        let ctor = tmpl.get_function(scope)?;
        let proto = get_prop(scope, ctor.into(), "prototype")?;
        let inst = tmpl.instance_template(scope).new_instance(scope)?;
        let _ = inst.set_prototype(scope, proto);
        WebIdlStore::mark_host_event_target(scope, inst);
        let _ = cache.set(scope, key_v8.into(), inst.into());
        inst
    };

    set_private(scope, obj, PRIV_NHE_ID, key_v8.into());
    if let Some(k) = v8_str(scope, &entry.nav_key) {
        set_private(scope, obj, PRIV_NHE_KEY, k.into());
    }
    if let Some(u) = v8_str(scope, &entry.url) {
        set_private(scope, obj, PRIV_NHE_URL, u.into());
    }
    let sd = v8::Boolean::new(scope, entry.same_document);
    set_private(scope, obj, PRIV_NHE_SAME_DOC, sd.into());
    let sid = v8::Integer::new_from_unsigned(scope, entry.nav_state_id);
    set_private(scope, obj, PRIV_NHE_STATE_ID, sid.into());
    Some(obj)
}

/// Snapshot the current `NavigationHistoryEntry` wrapper (if history exists).
pub(super) fn snapshot_current_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let rc = get_or_create_history_state(scope)?;
    let entry = {
        let mut st = rc.borrow_mut();
        sync_initial_url(scope, &mut st);
        st.entries.get(st.index)?.clone()
    };
    get_or_create_entry_wrapper(scope, &entry)
}

pub(super) fn new_current_entry_change_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    nav_type: Option<&str>,
    from_entry: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let tmpl = {
        let g = &scope.get_slot::<NavigationTemplates>()?.change_event;
        v8::Local::new(scope, g)
    };
    let ctor = tmpl.get_function(scope)?;
    let init = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "from") {
        let _ = init.create_data_property(scope, k.into(), from_entry.into());
    }
    if let Some(k) = v8_str(scope, "navigationType") {
        let v: v8::Local<v8::Value> = match nav_type {
            Some(t) => v8_str(scope, t)?.into(),
            None => v8::null(scope).into(),
        };
        let _ = init.create_data_property(scope, k.into(), v);
    }
    let ty = v8_str(scope, "currententrychange")?;
    v8::tc_scope!(let tc, scope);
    ctor.new_instance(tc, &[ty.into(), init.into()])
}

// ---------------------------------------------------------------------------
// `NavigationHistoryEntry` accessors & `getState()`
// ---------------------------------------------------------------------------

fn nhe_get_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    slot: &str,
) {
    if let Some(v) = get_private(scope, args.this(), slot)
        && v.is_string()
    {
        rv.set(v);
    } else if let Some(empty) = v8_str(scope, "") {
        rv.set(empty.into());
    }
}

pub(super) fn nhe_get_id<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    nhe_get_str(s, a, rv, PRIV_NHE_ID);
}

pub(super) fn nhe_get_key<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    nhe_get_str(s, a, rv, PRIV_NHE_KEY);
}

pub(super) fn nhe_get_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_NHE_URL)
        && v.is_string()
    {
        rv.set(v);
    } else {
        rv.set_null();
    }
}

pub(super) fn nhe_get_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let nav_id = get_private(scope, args.this(), PRIV_NHE_ID)
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(scope));
    let idx = nav_id
        .and_then(|id| {
            let rc = get_or_create_history_state(scope)?;
            let st = rc.borrow();
            st.entries
                .iter()
                .position(|e| e.nav_id == id)
                .map(|i| i as i32)
        })
        .unwrap_or(-1);
    rv.set_int32(idx);
}

pub(super) fn nhe_get_same_doc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let sd =
        get_private(scope, args.this(), PRIV_NHE_SAME_DOC).is_some_and(|v| v.boolean_value(scope));
    rv.set_bool(sd);
}

pub(super) fn nhe_get_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let state_id = get_private(scope, args.this(), PRIV_NHE_STATE_ID)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    if state_id == 0 {
        rv.set_undefined();
        return;
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_NAV_STATES_MAP) {
        let key = v8::Integer::new_from_unsigned(scope, state_id);
        if let Some(val) = map.get(scope, key.into())
            && !val.is_undefined()
        {
            if let Some(cloned) = clone_history_state(scope, val) {
                rv.set(cloned);
            }
            return;
        }
    }
    rv.set_undefined();
}

pub(super) fn nhe_get_ondispose<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_handler_slot(s, a.this(), PRIV_NHE_ONDISPOSE));
}

pub(super) fn nhe_set_ondispose<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(s, a.this(), PRIV_NHE_ONDISPOSE, a.get(0));
}

// ---------------------------------------------------------------------------
// `NavigationCurrentEntryChangeEvent` constructor & getters
// ---------------------------------------------------------------------------

pub(super) fn ncece_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'NavigationCurrentEntryChangeEvent': Please use the 'new' operator.",
        );
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to construct 'NavigationCurrentEntryChangeEvent': 2 arguments required.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Ok(init) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
        throw_type_error(
            scope,
            "Failed to construct 'NavigationCurrentEntryChangeEvent': parameter 2 is not of type 'NavigationCurrentEntryChangeEventInit'.",
        );
        return;
    };
    let Ok(from_val) = try_get_prop(scope, init, "from") else {
        return;
    };
    if !from_val.is_object() {
        throw_type_error(
            scope,
            "Failed to construct 'NavigationCurrentEntryChangeEvent': Failed to read the 'from' property: Required member is undefined.",
        );
        return;
    }
    let Ok(nav_type_val) = try_get_prop(scope, init, "navigationType") else {
        return;
    };
    let nav_type_stored: v8::Local<v8::Value> = if nav_type_val.is_null_or_undefined() {
        v8::null(scope).into()
    } else {
        let Some(s) = to_rust_string(scope, nav_type_val) else {
            return;
        };
        match v8_str(scope, &s) {
            Some(v) => v.into(),
            None => return,
        }
    };

    let Some(ev_obj) = events::new_event(scope, &ev_type, false, false) else {
        return;
    };
    if let Some(proto) = args.this().get_prototype(scope)
        && proto.is_object()
    {
        let _ = ev_obj.set_prototype(scope, proto);
    }
    set_private(scope, ev_obj, PRIV_NCECE_FROM, from_val);
    set_private(scope, ev_obj, PRIV_NCECE_TYPE, nav_type_stored);
    rv.set(ev_obj.into());
}

pub(super) fn ncece_get_nav_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if get_private(scope, args.this(), PRIV_NCECE_FROM).is_none() {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if let Some(v) = get_private(scope, args.this(), PRIV_NCECE_TYPE) {
        rv.set(v);
    } else {
        rv.set_null();
    }
}

pub(super) fn ncece_get_from<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_NCECE_FROM) {
        rv.set(v);
    } else {
        throw_type_error(scope, "Illegal invocation");
    }
}
