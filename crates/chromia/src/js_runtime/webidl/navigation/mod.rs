//! Native V8 implementations of `History` and `Location` (WHATWG HTML §7.4).
//!
//! `History` keeps only pure-POD metadata (`state_id`, `title`, `url`,
//! `scroll_restoration`) in Rust and stores every JS `state` payload in a
//! per-context `v8::Private` `v8::Map` on `globalThis`, so cyclic JS state
//! graphs are traced and reclaimed cleanly by V8 GC (zero `v8::Global` roots).

mod location;
mod location_members;

pub(crate) use location::set_context_location_url;

use crate::js_runtime::webidl::builder::{
    clear_global_private_map, get_or_create_global_private_map, get_private, get_prop, set_private,
    throw_dom_exception, throw_type_error, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_HISTORY_INST: &str = "__bo_history_inst__";
const PRIV_HISTORY_STATES_MAP: &str = "__bo_history_states__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrollRestoration {
    Auto,
    Manual,
}

impl ScrollRestoration {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
        }
    }
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    /// Non-zero key in `PRIV_HISTORY_STATES_MAP`; `0` means `null`.
    state_id: u32,
    url: String,
}

/// Pure-POD per-context session history stack (zero `v8::Global` handles).
struct HistoryState {
    next_state_id: u32,
    entries: Vec<HistoryEntry>,
    index: usize,
    scroll_restoration: ScrollRestoration,
}

impl HistoryState {
    fn new(initial_url: String) -> Self {
        Self {
            next_state_id: 1,
            entries: vec![HistoryEntry {
                state_id: 0,
                url: initial_url,
            }],
            index: 0,
            scroll_restoration: ScrollRestoration::Auto,
        }
    }

    fn alloc_state_id(&mut self) -> u32 {
        let id = self.next_state_id;
        self.next_state_id = self.next_state_id.wrapping_add(1);
        if self.next_state_id == 0 {
            self.next_state_id = 1;
        }
        id
    }

    fn reset(&mut self) {
        self.next_state_id = 1;
        self.entries.clear();
        self.entries.push(HistoryEntry {
            state_id: 0,
            url: "about:blank".to_string(),
        });
        self.index = 0;
        self.scroll_restoration = ScrollRestoration::Auto;
    }
}

fn hist_state(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Rc<RefCell<HistoryState>>> {
    WebIdlStore::clone_rc::<HistoryState>(scope, val, InterfaceId::History)
}

/// Clone `val` via `globalThis.structuredClone` when available so mutating the
/// caller's object after `pushState`/`replaceState` cannot mutate `history.state`.
/// Caller MUST hold NO `RefCell` borrows when invoking this helper.
fn clone_history_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    if val.is_null_or_undefined() {
        return Some(v8::null(scope).into());
    }
    let global = scope.get_current_context().global(scope);
    if let Some(sc_fn) = get_prop(scope, global, "structuredClone")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        return sc_fn.call(scope, global.into(), &[val]);
    }
    Some(val)
}

fn store_state_value(scope: &mut v8::PinScope, state_id: u32, val: v8::Local<v8::Value>) {
    if state_id == 0 {
        return;
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_HISTORY_STATES_MAP) {
        let key = v8::Integer::new_from_unsigned(scope, state_id);
        let _ = map.set(scope, key.into(), val);
    }
}

fn delete_state_values(scope: &mut v8::PinScope, ids: &[u32]) {
    if ids.is_empty() {
        return;
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_HISTORY_STATES_MAP) {
        for &id in ids {
            if id != 0 {
                let key = v8::Integer::new_from_unsigned(scope, id);
                let _ = map.delete(scope, key.into());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// History.prototype accessors & methods
// ---------------------------------------------------------------------------

fn hist_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = hist_state(scope, args.this().into()) {
        rv.set_uint32(rc.borrow().entries.len() as u32);
    }
}

fn hist_get_scroll_restoration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = hist_state(scope, args.this().into()) {
        let mode = rc.borrow().scroll_restoration.as_str();
        if let Some(s) = v8_str(scope, mode) {
            rv.set(s.into());
        }
    }
}

fn hist_set_scroll_restoration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let parsed = match s.as_str() {
        "auto" => Some(ScrollRestoration::Auto),
        "manual" => Some(ScrollRestoration::Manual),
        _ => None,
    };
    if let (Some(mode), Some(rc)) = (parsed, hist_state(scope, args.this().into())) {
        rc.borrow_mut().scroll_restoration = mode;
    }
}

fn hist_get_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let state_id = hist_state(scope, args.this().into())
        .and_then(|rc| {
            let st = rc.borrow();
            st.entries.get(st.index).map(|e| e.state_id)
        })
        .unwrap_or(0);
    if state_id == 0 {
        rv.set_null();
        return;
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_HISTORY_STATES_MAP) {
        let key = v8::Integer::new_from_unsigned(scope, state_id);
        if let Some(val) = map.get(scope, key.into()) {
            if !val.is_undefined() {
                rv.set(val);
                return;
            }
        }
    }
    rv.set_null();
}

fn mutate_state_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    method_name: &str,
    is_push: bool,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method_name}' on 'History': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(rc) = hist_state(scope, args.this().into()) else {
        return;
    };

    // Clone state & coerce arguments BEFORE taking any `RefCell` borrow.
    let Some(cloned_val) = clone_history_state(scope, args.get(0)) else {
        return;
    };
    // WHATWG HTML §7.4.2: second argument `unused` is still coerced via ToString
    // so throwing Symbols/objects behave identically to Chrome.
    if to_rust_string(scope, args.get(1)).is_none() {
        return;
    }
    let url_opt = if args.length() >= 3 && !args.get(2).is_null_or_undefined() {
        let Some(u) = to_rust_string(scope, args.get(2)) else {
            return;
        };
        Some(u)
    } else {
        None
    };

    // Backfill the initial entry URL when `HistoryState` was created (or reset)
    // before `Page::navigate` / `location.href = ...` set the document URL, so
    // `history.back()` returns `location` to the initial document URL.
    let pre_href = location::current_href(scope);
    if pre_href != "about:blank" {
        let mut st = rc.borrow_mut();
        if st.entries.len() == 1 && st.index == 0 && st.entries[0].url == "about:blank" {
            st.entries[0].url = pre_href.clone();
        }
    }

    let resolved_url = if let Some(ref u) = url_opt {
        match location::silent_update_from_history(scope, u) {
            Ok(resolved) => resolved,
            Err(msg) => {
                throw_dom_exception(
                    scope,
                    &format!("Failed to execute '{method_name}' on 'History': {msg}"),
                    "SecurityError",
                );
                return;
            }
        }
    } else {
        pre_href
    };

    let (new_id, pruned_ids) = {
        let mut st = rc.borrow_mut();
        let state_id = if cloned_val.is_null() {
            0
        } else {
            st.alloc_state_id()
        };
        let entry = HistoryEntry {
            state_id,
            url: resolved_url,
        };
        let mut pruned = Vec::new();
        if is_push {
            let cut = st.index + 1;
            if cut < st.entries.len() {
                for old in st.entries.drain(cut..) {
                    pruned.push(old.state_id);
                }
            }
            st.entries.push(entry);
            st.index = st.entries.len() - 1;
        } else {
            let cur_idx = st.index;
            if let Some(slot) = st.entries.get_mut(cur_idx) {
                pruned.push(slot.state_id);
                *slot = entry;
            } else {
                st.entries.push(entry);
                st.index = 0;
            }
        }
        (state_id, pruned)
    };

    delete_state_values(scope, &pruned_ids);
    store_state_value(scope, new_id, cloned_val);
}

fn hist_push_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    mutate_state_entry(scope, args, "pushState", true);
}

fn hist_replace_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    mutate_state_entry(scope, args, "replaceState", false);
}

fn hist_move_by(scope: &mut v8::PinScope, this: v8::Local<v8::Object>, delta: i64) {
    let Some(rc) = hist_state(scope, this.into()) else {
        return;
    };
    let target_url = {
        let mut st = rc.borrow_mut();
        let next = st.index as i64 + delta;
        if next >= 0 && (next as usize) < st.entries.len() {
            st.index = next as usize;
            Some(st.entries[st.index].url.clone())
        } else {
            None
        }
    };
    if let Some(u) = target_url {
        if !u.is_empty() && u != "about:blank" {
            let _ = location::silent_update_from_history(scope, &u);
        }
    }
}

fn hist_back<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    hist_move_by(scope, args.this(), -1);
}

fn hist_forward<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    hist_move_by(scope, args.this(), 1);
}

fn hist_go<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let delta = if args.length() >= 1 && !args.get(0).is_undefined() {
        args.get(0).int32_value(scope).unwrap_or(0) as i64
    } else {
        0
    };
    if delta != 0 {
        hist_move_by(scope, args.this(), delta);
    }
}

// ---------------------------------------------------------------------------
// Per-context global `history` accessor & warm-reuse reset
// ---------------------------------------------------------------------------

fn get_or_create_history<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_HISTORY_INST) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let initial_url = location::current_href(scope);
    let state = Rc::new(RefCell::new(HistoryState::new(initial_url)));
    let inst = WebIdlStore::new_instance(scope, InterfaceId::History, state)?;
    set_private(scope, global, PRIV_HISTORY_INST, inst.into());
    Some(inst)
}

fn win_get_history<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(inst) = get_or_create_history(scope) {
        rv.set(inst.into());
    }
}

fn install_history_in_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(gfn) = v8::Function::builder(win_get_history)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gn) = v8_str(scope, "get history") {
        gfn.set_name(gn);
    }
    let Some(key) = v8_str(scope, "history") else {
        return;
    };
    let mut desc =
        v8::PropertyDescriptor::new_from_get_set(gfn.into(), v8::undefined(scope).into());
    desc.set_enumerable(true);
    desc.set_configurable(true);
    let _ = global.define_property(scope, key.into(), &desc);
    let _ = get_or_create_history(scope);
}

/// Install native `History` and `Location` interfaces and singletons on Window
/// realms (skipped in Worker realms where `is_worker == true`).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }

    location::install(scope);

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::History)
        .getter("length", hist_get_length)
        .getter_setter(
            "scrollRestoration",
            hist_get_scroll_restoration,
            hist_set_scroll_restoration,
        )
        .getter("state", hist_get_state)
        .method("back", hist_back, 0)
        .method("forward", hist_forward, 0)
        .method("go", hist_go, 0)
        .method("pushState", hist_push_state, 2)
        .method("replaceState", hist_replace_state, 2)
        .finish();

    install_history_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_history_in_context);
}

/// Reset per-document navigation state (`History` stack, `scrollRestoration`,
/// private state map, and `Location` URL) when a pooled `Page` is reset for
/// warm reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    clear_global_private_map(scope, PRIV_HISTORY_STATES_MAP);
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_HISTORY_INST) {
        if let Some(rc) = hist_state(scope, existing) {
            rc.borrow_mut().reset();
        }
    }
    location::reset_location_for_reuse(scope);
}
