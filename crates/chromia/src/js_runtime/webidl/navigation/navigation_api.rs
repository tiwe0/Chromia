//! Native V8 implementation of the WHATWG HTML Navigation API
//! (`window.navigation`, `Navigation`, `NavigationHistoryEntry`,
//! `NavigationCurrentEntryChangeEvent`, `NavigationTransition`,
//! `NavigationDestination`).
//!
//! Architecture & GC safety:
//! - Zero `unsafe`, zero `#[allow(`, zero `v8::Global` GC-cycle roots.
//! - All `v8::FunctionTemplate`s live once per isolate in [`NavigationTemplates`].
//! - Session history entries are shared directly with [`super::HistoryState`] so
//!   `window.navigation`, `window.history`, and `window.location` stay 100%
//!   synchronized automatically.

use super::location;
use super::navigation_api_entry::{
    get_or_create_entry_wrapper, ncece_ctor, ncece_get_from, ncece_get_nav_type,
    new_current_entry_change_event, nhe_get_id, nhe_get_index, nhe_get_key, nhe_get_ondispose,
    nhe_get_same_doc, nhe_get_state, nhe_get_url, nhe_set_ondispose,
};
use super::navigation_api_ops::{
    nav_back, nav_forward, nav_navigate, nav_reload, nav_traverse_to, nav_update_current_entry,
};
use super::{HistoryEntry, HistoryState, get_or_create_history_state};
use crate::js_runtime::webidl::builder::{
    clear_global_private_map, define_on_global, delete_private, get_or_create_global_private_map,
    get_private, get_prop, set_private, throw_type_error, v8_str,
};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

pub(super) use super::navigation_api_entry::snapshot_current_entry;

const PRIV_WIN_NAVIGATION: &str = "__chromia_win_navigation__";
pub(super) const PRIV_NAV_STATES_MAP: &str = "__chromia_nav_states__";
pub(super) const PRIV_NAV_ENTRY_CACHE: &str = "__chromia_nav_entry_cache__";
const PRIV_NAV_ONNAVIGATE: &str = "__chromia_nav_onnavigate__";
const PRIV_NAV_ONSUCCESS: &str = "__chromia_nav_onsuccess__";
const PRIV_NAV_ONERROR: &str = "__chromia_nav_onerror__";
const PRIV_NAV_ONCHANGE: &str = "__chromia_nav_onchange__";

pub(super) struct NavigationTemplates {
    pub(super) navigation: v8::Global<v8::FunctionTemplate>,
    pub(super) entry: v8::Global<v8::FunctionTemplate>,
    pub(super) change_event: v8::Global<v8::FunctionTemplate>,
    pub(super) transition: v8::Global<v8::FunctionTemplate>,
    pub(super) destination: v8::Global<v8::FunctionTemplate>,
}

fn illegal_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let name = args
        .data()
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "Navigation".to_string());
    throw_type_error(
        scope,
        &format!("Failed to construct '{name}': Illegal constructor"),
    );
}

pub(super) fn store_nav_state_value(
    scope: &mut v8::PinScope,
    nav_state_id: u32,
    val: v8::Local<v8::Value>,
) {
    if nav_state_id == 0 {
        return;
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_NAV_STATES_MAP) {
        let key = v8::Integer::new_from_unsigned(scope, nav_state_id);
        let _ = map.set(scope, key.into(), val);
    }
}

pub(super) fn delete_nav_state_values(scope: &mut v8::PinScope, ids: &[u32]) {
    if ids.is_empty() {
        return;
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_NAV_STATES_MAP) {
        for &id in ids {
            if id != 0 {
                let key = v8::Integer::new_from_unsigned(scope, id);
                let _ = map.delete(scope, key.into());
            }
        }
    }
}

pub(super) fn sync_initial_url(scope: &mut v8::PinScope, st: &mut HistoryState) {
    let cur_href = location::current_href(scope);
    if cur_href != "about:blank"
        && st.entries.len() == 1
        && st.index == 0
        && st.entries[0].url == "about:blank"
    {
        st.entries[0].url = cur_href;
    }
}

pub(super) fn get_handler_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    slot: &str,
) -> v8::Local<'s, v8::Value> {
    if let Some(v) = get_private(scope, this, slot)
        && v.is_function()
    {
        return v;
    }
    v8::null(scope).into()
}

pub(super) fn set_handler_slot(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    slot: &str,
    val: v8::Local<v8::Value>,
) {
    if val.is_function() {
        set_private(scope, this, slot, val);
    } else {
        delete_private(scope, this, slot);
    }
}

fn dispatch_nav_event(
    scope: &mut v8::PinScope,
    nav_obj: v8::Local<v8::Object>,
    handler_slot: &str,
    ev_obj: v8::Local<v8::Object>,
) {
    if let Some(cb_val) = get_private(scope, nav_obj, handler_slot)
        && let Ok(cb) = v8::Local::<v8::Function>::try_from(cb_val)
    {
        v8::tc_scope!(let tc, scope);
        let _ = cb.call(tc, nav_obj.into(), &[ev_obj.into()]);
    }
    v8::tc_scope!(let tc, scope);
    let _ = events::dispatch_event_on(tc, nav_obj, ev_obj);
}

/// Fire `currententrychange` on `window.navigation`.
pub(super) fn notify_entry_change<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    nav_type: Option<&str>,
    from_entry: Option<v8::Local<'s, v8::Object>>,
) {
    let global = scope.get_current_context().global(scope);
    let Some(nav_obj) = get_private(scope, global, PRIV_WIN_NAVIGATION)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(from_obj) = from_entry.or_else(|| snapshot_current_entry(scope)) else {
        return;
    };
    if let Some(ev) = new_current_entry_change_event(scope, nav_type, from_obj) {
        let _ = events::mark_event_trusted(scope, ev.into());
        dispatch_nav_event(scope, nav_obj, PRIV_NAV_ONCHANGE, ev);
    }
}

pub(super) fn fire_nav_success(scope: &mut v8::PinScope, nav_obj: v8::Local<v8::Object>) {
    if let Some(ev) = events::new_event(scope, "navigatesuccess", false, false) {
        let _ = events::mark_event_trusted(scope, ev.into());
        dispatch_nav_event(scope, nav_obj, PRIV_NAV_ONSUCCESS, ev);
    }
}

// ---------------------------------------------------------------------------
// `Navigation` getters & event handler accessors
// ---------------------------------------------------------------------------

fn nav_get_current_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match snapshot_current_entry(scope) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn nav_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = get_or_create_history_state(scope) else {
        rv.set(v8::Array::new(scope, 0).into());
        return;
    };
    let entries: Vec<HistoryEntry> = {
        let mut st = rc.borrow_mut();
        sync_initial_url(scope, &mut st);
        st.entries.clone()
    };
    let arr = v8::Array::new(scope, entries.len() as i32);
    for (i, entry) in entries.iter().enumerate() {
        if let Some(obj) = get_or_create_entry_wrapper(scope, entry) {
            let _ = arr.set_index(scope, i as u32, obj.into());
        }
    }
    rv.set(arr.into());
}

fn nav_get_can_go_back<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let can = get_or_create_history_state(scope).is_some_and(|rc| rc.borrow().index > 0);
    rv.set_bool(can);
}

fn nav_get_can_go_forward<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let can = get_or_create_history_state(scope).is_some_and(|rc| {
        let st = rc.borrow();
        st.index + 1 < st.entries.len()
    });
    rv.set_bool(can);
}

fn nav_get_null<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

macro_rules! nav_handler_pair {
    ($get:ident, $set:ident, $slot:ident) => {
        fn $get<'s>(
            s: &mut v8::PinScope<'s, '_>,
            a: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            rv.set(get_handler_slot(s, a.this(), $slot));
        }
        fn $set<'s>(
            s: &mut v8::PinScope<'s, '_>,
            a: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            set_handler_slot(s, a.this(), $slot, a.get(0));
        }
    };
}

nav_handler_pair!(nav_get_onnavigate, nav_set_onnavigate, PRIV_NAV_ONNAVIGATE);
nav_handler_pair!(nav_get_onsuccess, nav_set_onsuccess, PRIV_NAV_ONSUCCESS);
nav_handler_pair!(nav_get_onerror, nav_set_onerror, PRIV_NAV_ONERROR);
nav_handler_pair!(nav_get_onchange, nav_set_onchange, PRIV_NAV_ONCHANGE);

// ---------------------------------------------------------------------------
// Template construction & per-context installation
// ---------------------------------------------------------------------------

fn add_getter(
    scope: &mut v8::PinScope,
    tmpl: v8::Local<v8::FunctionTemplate>,
    sig: Option<v8::Local<v8::Signature>>,
    name: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let mut b = v8::FunctionTemplate::builder(cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw);
    if let Some(s) = sig {
        b = b.signature(s);
    }
    let f = b.build(scope);
    if let Some(gn) = v8_str(scope, &format!("get {name}")) {
        f.set_class_name(gn);
    }
    if let Some(k) = v8_str(scope, name) {
        tmpl.prototype_template(scope).set_accessor_property(
            k.into(),
            Some(f),
            None,
            v8::PropertyAttribute::NONE,
        );
    }
}

fn add_getter_setter(
    scope: &mut v8::PinScope,
    tmpl: v8::Local<v8::FunctionTemplate>,
    sig: v8::Local<v8::Signature>,
    name: &str,
    get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    set_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let gf = v8::FunctionTemplate::builder(get_cb)
        .length(0)
        .signature(sig)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    let sf = v8::FunctionTemplate::builder(set_cb)
        .length(1)
        .signature(sig)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(gn) = v8_str(scope, &format!("get {name}")) {
        gf.set_class_name(gn);
    }
    if let Some(sn) = v8_str(scope, &format!("set {name}")) {
        sf.set_class_name(sn);
    }
    if let Some(k) = v8_str(scope, name) {
        tmpl.prototype_template(scope).set_accessor_property(
            k.into(),
            Some(gf),
            Some(sf),
            v8::PropertyAttribute::NONE,
        );
    }
}

fn add_method(
    scope: &mut v8::PinScope,
    tmpl: v8::Local<v8::FunctionTemplate>,
    sig: v8::Local<v8::Signature>,
    name: &str,
    len: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let f = v8::FunctionTemplate::builder(cb)
        .length(len)
        .signature(sig)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(k) = v8_str(scope, name) {
        f.set_class_name(k);
        tmpl.prototype_template(scope).set_with_attr(
            k.into(),
            f.into(),
            v8::PropertyAttribute::NONE,
        );
    }
}

fn init_named_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    length: i32,
    ctor: impl v8::MapFnTo<v8::FunctionCallback>,
    parent: Option<InterfaceId>,
) -> Option<v8::Local<'s, v8::FunctionTemplate>> {
    let name_v8 = v8_str(scope, name)?;
    let tmpl = v8::FunctionTemplate::builder(ctor)
        .length(length)
        .data(name_v8.into())
        .build(scope);
    tmpl.set_class_name(name_v8);
    let tag_sym = v8::Symbol::get_to_string_tag(scope);
    tmpl.prototype_template(scope).set_with_attr(
        tag_sym.into(),
        name_v8.into(),
        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
    );
    tmpl.read_only_prototype();
    if let Some(pid) = parent
        && let Some(pt) = WebIdlStore::get_template(scope, pid)
    {
        tmpl.inherit(pt);
    }
    Some(tmpl)
}

fn ensure_templates(scope: &mut v8::PinScope) {
    if scope.get_slot::<NavigationTemplates>().is_some() {
        return;
    }
    let Some(nav_t) = init_named_template(
        scope,
        "Navigation",
        0,
        illegal_ctor,
        Some(InterfaceId::EventTarget),
    ) else {
        return;
    };
    let nav_sig = v8::Signature::new(scope, nav_t);
    add_getter(
        scope,
        nav_t,
        Some(nav_sig),
        "currentEntry",
        nav_get_current_entry,
    );
    add_getter(scope, nav_t, Some(nav_sig), "transition", nav_get_null);
    add_getter(scope, nav_t, Some(nav_sig), "activation", nav_get_null);
    add_getter(
        scope,
        nav_t,
        Some(nav_sig),
        "canGoBack",
        nav_get_can_go_back,
    );
    add_getter(
        scope,
        nav_t,
        Some(nav_sig),
        "canGoForward",
        nav_get_can_go_forward,
    );
    add_getter_setter(
        scope,
        nav_t,
        nav_sig,
        "onnavigate",
        nav_get_onnavigate,
        nav_set_onnavigate,
    );
    add_getter_setter(
        scope,
        nav_t,
        nav_sig,
        "onnavigatesuccess",
        nav_get_onsuccess,
        nav_set_onsuccess,
    );
    add_getter_setter(
        scope,
        nav_t,
        nav_sig,
        "onnavigateerror",
        nav_get_onerror,
        nav_set_onerror,
    );
    add_getter_setter(
        scope,
        nav_t,
        nav_sig,
        "oncurrententrychange",
        nav_get_onchange,
        nav_set_onchange,
    );
    add_method(scope, nav_t, nav_sig, "entries", 0, nav_entries);
    add_method(scope, nav_t, nav_sig, "navigate", 1, nav_navigate);
    add_method(scope, nav_t, nav_sig, "reload", 0, nav_reload);
    add_method(scope, nav_t, nav_sig, "traverseTo", 1, nav_traverse_to);
    add_method(scope, nav_t, nav_sig, "back", 0, nav_back);
    add_method(scope, nav_t, nav_sig, "forward", 0, nav_forward);
    add_method(
        scope,
        nav_t,
        nav_sig,
        "updateCurrentEntry",
        1,
        nav_update_current_entry,
    );

    let Some(entry_t) = init_named_template(
        scope,
        "NavigationHistoryEntry",
        0,
        illegal_ctor,
        Some(InterfaceId::EventTarget),
    ) else {
        return;
    };
    let entry_sig = v8::Signature::new(scope, entry_t);
    add_getter(scope, entry_t, Some(entry_sig), "id", nhe_get_id);
    add_getter(scope, entry_t, Some(entry_sig), "key", nhe_get_key);
    add_getter(scope, entry_t, Some(entry_sig), "url", nhe_get_url);
    add_getter(scope, entry_t, Some(entry_sig), "index", nhe_get_index);
    add_getter(
        scope,
        entry_t,
        Some(entry_sig),
        "sameDocument",
        nhe_get_same_doc,
    );
    add_getter_setter(
        scope,
        entry_t,
        entry_sig,
        "ondispose",
        nhe_get_ondispose,
        nhe_set_ondispose,
    );
    add_method(scope, entry_t, entry_sig, "getState", 0, nhe_get_state);

    let Some(change_t) = init_named_template(
        scope,
        "NavigationCurrentEntryChangeEvent",
        2,
        ncece_ctor,
        Some(InterfaceId::Event),
    ) else {
        return;
    };
    add_getter(scope, change_t, None, "navigationType", ncece_get_nav_type);
    add_getter(scope, change_t, None, "from", ncece_get_from);

    let Some(trans_t) = init_named_template(scope, "NavigationTransition", 0, illegal_ctor, None)
    else {
        return;
    };
    let Some(dest_t) = init_named_template(scope, "NavigationDestination", 0, illegal_ctor, None)
    else {
        return;
    };

    scope.set_slot(NavigationTemplates {
        navigation: v8::Global::new(scope, nav_t),
        entry: v8::Global::new(scope, entry_t),
        change_event: v8::Global::new(scope, change_t),
        transition: v8::Global::new(scope, trans_t),
        destination: v8::Global::new(scope, dest_t),
    });
}

fn get_or_create_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_NAVIGATION)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let tmpl = {
        let g = &scope.get_slot::<NavigationTemplates>()?.navigation;
        v8::Local::new(scope, g)
    };
    let ctor = tmpl.get_function(scope)?;
    let proto = get_prop(scope, ctor.into(), "prototype")?;
    let inst = tmpl.instance_template(scope).new_instance(scope)?;
    let _ = inst.set_prototype(scope, proto);
    WebIdlStore::mark_host_event_target(scope, inst);
    set_private(scope, global, PRIV_WIN_NAVIGATION, inst.into());
    Some(inst)
}

fn win_get_navigation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(inst) = get_or_create_navigation(scope) {
        rv.set(inst.into());
    }
}

fn install_ctor_from_slot(
    scope: &mut v8::PinScope,
    name: &str,
    parent: Option<InterfaceId>,
    pick: impl FnOnce(&NavigationTemplates) -> &v8::Global<v8::FunctionTemplate>,
) {
    let tmpl = {
        let Some(g) = scope.get_slot::<NavigationTemplates>().map(pick) else {
            return;
        };
        v8::Local::new(scope, g)
    };
    let Some(func) = tmpl.get_function(scope) else {
        return;
    };
    if let Some(n) = v8_str(scope, name) {
        func.set_name(n);
    }
    WebIdlStore::link_constructor(scope, func, parent, WebIdlStore::get_constructor);
    define_on_global(scope, name, func.into());
}

fn install_constructors(scope: &mut v8::PinScope) {
    install_ctor_from_slot(scope, "Navigation", Some(InterfaceId::EventTarget), |c| {
        &c.navigation
    });
    install_ctor_from_slot(
        scope,
        "NavigationHistoryEntry",
        Some(InterfaceId::EventTarget),
        |c| &c.entry,
    );
    install_ctor_from_slot(
        scope,
        "NavigationCurrentEntryChangeEvent",
        Some(InterfaceId::Event),
        |c| &c.change_event,
    );
    install_ctor_from_slot(scope, "NavigationTransition", None, |c| &c.transition);
    install_ctor_from_slot(scope, "NavigationDestination", None, |c| &c.destination);
}

fn install_navigation_in_context(scope: &mut v8::PinScope) {
    install_constructors(scope);

    let global = scope.get_current_context().global(scope);
    let Some(gfn) = v8::Function::builder(win_get_navigation)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gn) = v8_str(scope, "get navigation") {
        gfn.set_name(gn);
    }
    let Some(key) = v8_str(scope, "navigation") else {
        return;
    };
    let mut desc =
        v8::PropertyDescriptor::new_from_get_set(gfn.into(), v8::undefined(scope).into());
    desc.set_enumerable(true);
    desc.set_configurable(true);
    let _ = global.define_property(scope, key.into(), &desc);
    let _ = get_or_create_navigation(scope);
}

pub(super) fn install(scope: &mut v8::PinScope) {
    ensure_templates(scope);
    install_navigation_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_navigation_in_context);
}

pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    install_constructors(scope);
    clear_global_private_map(scope, PRIV_NAV_STATES_MAP);
    clear_global_private_map(scope, PRIV_NAV_ENTRY_CACHE);
    let global = scope.get_current_context().global(scope);
    if let Some(nav_obj) = get_private(scope, global, PRIV_WIN_NAVIGATION)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        for slot in [
            PRIV_NAV_ONNAVIGATE,
            PRIV_NAV_ONSUCCESS,
            PRIV_NAV_ONERROR,
            PRIV_NAV_ONCHANGE,
        ] {
            delete_private(scope, nav_obj, slot);
        }
    }
}
