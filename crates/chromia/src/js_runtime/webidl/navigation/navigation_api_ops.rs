//! `Navigation` mutation & traversal operations (`navigate`, `reload`,
//! `traverseTo`, `back`, `forward`, `updateCurrentEntry`) for the WHATWG HTML
//! Navigation API.

use super::location;
use super::navigation_api::{
    delete_nav_state_values, fire_nav_success, notify_entry_change, store_nav_state_value,
    sync_initial_url,
};
use super::navigation_api_entry::{get_or_create_entry_wrapper, snapshot_current_entry};
use super::{HistoryEntry, clone_history_state, get_or_create_history_state, next_uuid_v4};
use crate::js_runtime::webidl::builder::{
    make_resolved_promise, throw_type_error, to_rust_string, try_get_opt_string, try_get_prop,
    v8_str,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use deno_core::v8;

fn make_rejected_dom<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
    name: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let err: v8::Local<v8::Value> = if let Some(ex) = new_dom_exception(scope, msg, name) {
        ex.into()
    } else {
        let s = v8_str(scope, &format!("{name}: {msg}"))?;
        v8::Exception::error(scope, s)
    };
    let resolver = v8::PromiseResolver::new(scope)?;
    let _ = resolver.reject(scope, err);
    Some(resolver.get_promise(scope))
}

fn make_nav_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    committed: v8::Local<'s, v8::Promise>,
    finished: v8::Local<'s, v8::Promise>,
) -> v8::Local<'s, v8::Object> {
    let res = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "committed") {
        let _ = res.create_data_property(scope, k.into(), committed.into());
    }
    if let Some(k) = v8_str(scope, "finished") {
        let _ = res.create_data_property(scope, k.into(), finished.into());
    }
    res
}

fn make_resolved_nav_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entry: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let p1 = make_resolved_promise(scope, entry.into())?;
    let p2 = make_resolved_promise(scope, entry.into())?;
    Some(make_nav_result(scope, p1, p2))
}

fn make_rejected_nav_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
    name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let p1 = make_rejected_dom(scope, msg, name)?;
    let p2 = make_rejected_dom(scope, msg, name)?;
    Some(make_nav_result(scope, p1, p2))
}

pub(super) fn nav_navigate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'navigate' on 'Navigation': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw_url) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut history_mode = "auto".to_string();
    let mut state_val: Option<v8::Local<v8::Value>> = None;
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to execute 'navigate' on 'Navigation': parameter 2 is not of type 'NavigationNavigateOptions'.",
            );
            return;
        };
        let Ok(hist_opt) = try_get_opt_string(scope, opts, "history") else {
            return;
        };
        if let Some(h) = hist_opt {
            if !matches!(h.as_str(), "auto" | "push" | "replace") {
                throw_type_error(
                    scope,
                    &format!(
                        "Failed to execute 'navigate' on 'Navigation': Failed to read the 'history' property: The provided value '{h}' is not a valid enum value."
                    ),
                );
                return;
            }
            history_mode = h;
        }
        let Ok(sv) = try_get_prop(scope, opts, "state") else {
            return;
        };
        if !sv.is_undefined() {
            let Some(cloned) = clone_history_state(scope, sv) else {
                return;
            };
            state_val = Some(cloned);
        }
    }

    let Some(rc) = get_or_create_history_state(scope) else {
        return;
    };
    let prev_entry = snapshot_current_entry(scope);
    let cur_href = location::current_href(scope);

    let resolved = if cur_href != "about:blank" {
        url::Url::parse(&cur_href)
            .ok()
            .and_then(|b| b.join(&raw_url).ok())
            .or_else(|| url::Url::parse(&raw_url).ok())
    } else {
        url::Url::parse(&raw_url).ok()
    };
    let Some(parsed_url) = resolved else {
        if let Some(res) = make_rejected_nav_result(
            scope,
            &format!("Failed to execute 'navigate' on 'Navigation': Invalid URL '{raw_url}'."),
            "SyntaxError",
        ) {
            rv.set(res.into());
        }
        return;
    };

    let target_href = parsed_url.as_str().to_string();
    let is_replace =
        history_mode == "replace" || (history_mode == "auto" && target_href == cur_href);

    match location::silent_update_from_history(scope, &target_href) {
        Ok(updated_href) => {
            let (new_entry, nav_state_id, pruned_hist, pruned_nav) = {
                let mut st = rc.borrow_mut();
                sync_initial_url(scope, &mut st);
                let nsid = if state_val.is_some() {
                    st.alloc_nav_state_id()
                } else {
                    0
                };
                let mut pruned_h = Vec::new();
                let mut pruned_n = Vec::new();
                let entry = if is_replace {
                    let cur_idx = st.index;
                    let keep_key = st
                        .entries
                        .get(cur_idx)
                        .map(|e| e.nav_key.clone())
                        .unwrap_or_else(next_uuid_v4);
                    let entry = HistoryEntry {
                        state_id: 0,
                        nav_state_id: nsid,
                        nav_id: next_uuid_v4(),
                        nav_key: keep_key,
                        url: updated_href,
                        same_document: true,
                    };
                    if let Some(slot) = st.entries.get_mut(cur_idx) {
                        pruned_h.push(slot.state_id);
                        pruned_n.push(slot.nav_state_id);
                        *slot = entry.clone();
                    } else {
                        st.entries.push(entry.clone());
                        st.index = 0;
                    }
                    entry
                } else {
                    let cut = st.index + 1;
                    if cut < st.entries.len() {
                        for old in st.entries.drain(cut..) {
                            pruned_h.push(old.state_id);
                            pruned_n.push(old.nav_state_id);
                        }
                    }
                    let entry = HistoryEntry {
                        state_id: 0,
                        nav_state_id: nsid,
                        nav_id: next_uuid_v4(),
                        nav_key: next_uuid_v4(),
                        url: updated_href,
                        same_document: true,
                    };
                    st.entries.push(entry.clone());
                    st.index = st.entries.len() - 1;
                    entry
                };
                (entry, nsid, pruned_h, pruned_n)
            };

            super::delete_state_values(scope, &pruned_hist);
            delete_nav_state_values(scope, &pruned_nav);
            if let Some(sv) = state_val {
                store_nav_state_value(scope, nav_state_id, sv);
            }
            let Some(new_obj) = get_or_create_entry_wrapper(scope, &new_entry) else {
                return;
            };
            notify_entry_change(
                scope,
                Some(if is_replace { "replace" } else { "push" }),
                prev_entry,
            );
            fire_nav_success(scope, args.this());
            if let Some(res) = make_resolved_nav_result(scope, new_obj) {
                rv.set(res.into());
            }
        }
        Err(_) => {
            location::signal_navigation(
                scope,
                &target_href,
                if is_replace { "replace" } else { "assign" },
            );
            if let Some(cur) = prev_entry.or_else(|| snapshot_current_entry(scope))
                && let Some(res) = make_resolved_nav_result(scope, cur)
            {
                rv.set(res.into());
            }
        }
    }
}

pub(super) fn nav_reload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let mut new_state: Option<v8::Local<v8::Value>> = None;
    if args.length() >= 1 && !args.get(0).is_undefined() && !args.get(0).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            throw_type_error(
                scope,
                "Failed to execute 'reload' on 'Navigation': parameter 1 is not of type 'NavigationReloadOptions'.",
            );
            return;
        };
        let Ok(sv) = try_get_prop(scope, opts, "state") else {
            return;
        };
        if !sv.is_undefined() {
            let Some(cloned) = clone_history_state(scope, sv) else {
                return;
            };
            new_state = Some(cloned);
        }
    }
    let Some(rc) = get_or_create_history_state(scope) else {
        return;
    };
    let prev_entry = snapshot_current_entry(scope);
    let (entry, old_nsid) = {
        let mut st = rc.borrow_mut();
        sync_initial_url(scope, &mut st);
        let idx = st.index;
        let old = st.entries.get(idx).map(|e| e.nav_state_id).unwrap_or(0);
        if new_state.is_some() {
            let nsid = st.alloc_nav_state_id();
            if let Some(slot) = st.entries.get_mut(idx) {
                slot.nav_state_id = nsid;
            }
        }
        let Some(e) = st.entries.get(idx).cloned() else {
            return;
        };
        (e, old)
    };
    if let Some(sv) = new_state {
        delete_nav_state_values(scope, &[old_nsid]);
        store_nav_state_value(scope, entry.nav_state_id, sv);
    }
    let href = location::current_href(scope);
    location::signal_navigation(scope, &href, "reload");
    if let Some(entry_obj) = get_or_create_entry_wrapper(scope, &entry) {
        notify_entry_change(scope, Some("reload"), prev_entry);
        fire_nav_success(scope, args.this());
        if let Some(res) = make_resolved_nav_result(scope, entry_obj) {
            rv.set(res.into());
        }
    }
}

fn traverse_to_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    nav_obj: v8::Local<'s, v8::Object>,
    target_idx: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    let rc = get_or_create_history_state(scope)?;
    let prev_entry = snapshot_current_entry(scope);
    let target_entry = {
        let mut st = rc.borrow_mut();
        sync_initial_url(scope, &mut st);
        if target_idx >= st.entries.len() {
            return make_rejected_nav_result(
                scope,
                "Cannot traverse to requested entry.",
                "InvalidStateError",
            );
        }
        st.index = target_idx;
        st.entries[target_idx].clone()
    };
    if !target_entry.url.is_empty() && target_entry.url != "about:blank" {
        let _ = location::silent_update_from_history(scope, &target_entry.url);
    }
    let entry_obj = get_or_create_entry_wrapper(scope, &target_entry)?;
    notify_entry_change(scope, Some("traverse"), prev_entry);
    fire_nav_success(scope, nav_obj);
    make_resolved_nav_result(scope, entry_obj)
}

pub(super) fn nav_traverse_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'traverseTo' on 'Navigation': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(key) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let target_idx = get_or_create_history_state(scope).and_then(|rc| {
        let st = rc.borrow();
        st.entries.iter().position(|e| e.nav_key == key)
    });
    match target_idx {
        Some(idx) => {
            if let Some(res) = traverse_to_index(scope, args.this(), idx) {
                rv.set(res.into());
            }
        }
        None => {
            if let Some(res) = make_rejected_nav_result(
                scope,
                &format!("Failed to execute 'traverseTo' on 'Navigation': Unknown key '{key}'."),
                "InvalidStateError",
            ) {
                rv.set(res.into());
            }
        }
    }
}

pub(super) fn nav_back<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let target = get_or_create_history_state(scope).and_then(|rc| {
        let st = rc.borrow();
        st.index.checked_sub(1)
    });
    match target {
        Some(idx) => {
            if let Some(res) = traverse_to_index(scope, args.this(), idx) {
                rv.set(res.into());
            }
        }
        None => {
            if let Some(res) = make_rejected_nav_result(
                scope,
                "Failed to execute 'back' on 'Navigation': Cannot go back.",
                "InvalidStateError",
            ) {
                rv.set(res.into());
            }
        }
    }
}

pub(super) fn nav_forward<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let target = get_or_create_history_state(scope).and_then(|rc| {
        let st = rc.borrow();
        (st.index + 1 < st.entries.len()).then_some(st.index + 1)
    });
    match target {
        Some(idx) => {
            if let Some(res) = traverse_to_index(scope, args.this(), idx) {
                rv.set(res.into());
            }
        }
        None => {
            if let Some(res) = make_rejected_nav_result(
                scope,
                "Failed to execute 'forward' on 'Navigation': Cannot go forward.",
                "InvalidStateError",
            ) {
                rv.set(res.into());
            }
        }
    }
}

pub(super) fn nav_update_current_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'updateCurrentEntry' on 'Navigation': 1 argument required.",
        );
        return;
    }
    let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'updateCurrentEntry' on 'Navigation': parameter 1 is not of type 'NavigationUpdateCurrentEntryOptions'.",
        );
        return;
    };
    let Some(state_key) = v8_str(scope, "state") else {
        return;
    };
    if opts.has(scope, state_key.into()) != Some(true) {
        throw_type_error(
            scope,
            "Failed to execute 'updateCurrentEntry' on 'Navigation': Failed to read the 'state' property: Required member is undefined.",
        );
        return;
    }
    let Ok(raw_state) = try_get_prop(scope, opts, "state") else {
        return;
    };
    let cloned = if raw_state.is_undefined() {
        None
    } else {
        let Some(c) = clone_history_state(scope, raw_state) else {
            return;
        };
        Some(c)
    };
    let Some(rc) = get_or_create_history_state(scope) else {
        return;
    };
    let prev_entry = snapshot_current_entry(scope);
    let (updated_entry, old_nsid) = {
        let mut st = rc.borrow_mut();
        sync_initial_url(scope, &mut st);
        let idx = st.index;
        let old = st.entries.get(idx).map(|e| e.nav_state_id).unwrap_or(0);
        let nsid = if cloned.is_some() {
            st.alloc_nav_state_id()
        } else {
            0
        };
        if let Some(slot) = st.entries.get_mut(idx) {
            slot.nav_state_id = nsid;
            (slot.clone(), old)
        } else {
            return;
        }
    };
    delete_nav_state_values(scope, &[old_nsid]);
    if let Some(sv) = cloned {
        store_nav_state_value(scope, updated_entry.nav_state_id, sv);
    }
    let _ = get_or_create_entry_wrapper(scope, &updated_entry);
    notify_entry_change(scope, None, prev_entry);
}
