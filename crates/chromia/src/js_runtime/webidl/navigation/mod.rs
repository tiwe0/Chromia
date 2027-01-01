//! Native V8 implementations of `History` and `Location` (WHATWG HTML §7.4).
//!
//! `History` keeps only pure-POD metadata (`state_id`, `title`, `url`,
//! `scroll_restoration`) in Rust and stores every JS `state` payload in a
//! per-context `v8::Private` `v8::Map` on `globalThis`, so cyclic JS state
//! graphs are traced and reclaimed cleanly by V8 GC (zero `v8::Global` roots).

mod address;
mod go;
mod location;
mod location_members;
mod navigation_api;
mod navigation_api_entry;
mod navigation_api_ops;

pub(crate) use address::{
    address_in_attribute, base_url, current_href, current_url, in_window, origin, resolve_url,
};
pub(crate) use go::{go_to, leave};
pub(crate) use location::{address_of_page, set_context_location_url};

use crate::js_runtime::internal_state::PendingNavigation;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, clear_global_private_map, get_or_create_global_private_map, get_private,
    get_prop, set_private, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PRIV_HISTORY_INST: &str = "__bo_history_inst__";
const PRIV_HISTORY_STATES_MAP: &str = "__bo_history_states__";

/// Chrome's IPC flooding protection cap on `history.{pushState,replaceState}`:
/// at most 200 mutations within a rolling 10-second window per document.
const MAX_HISTORY_MUTATIONS_PER_WINDOW: usize = 200;
const HISTORY_THROTTLE_WINDOW: Duration = Duration::from_secs(10);

static NAV_UUID_COUNTER: AtomicU64 = AtomicU64::new(1);

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Generate a RFC 4122 v4 formatted UUID string for `NavigationHistoryEntry.{id,key}`.
pub(super) fn next_uuid_v4() -> String {
    let seq = NAV_UUID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5a5a_a5a5_1234_5678);
    let hi = splitmix64(nanos ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let lo = splitmix64(hi ^ seq.wrapping_add(1));
    let b = [
        (hi >> 56) as u8,
        (hi >> 48) as u8,
        (hi >> 40) as u8,
        (hi >> 32) as u8,
        (hi >> 24) as u8,
        (hi >> 16) as u8,
        (((hi >> 8) as u8) & 0x0f) | 0x40,
        hi as u8,
        (((lo >> 56) as u8) & 0x3f) | 0x80,
        (lo >> 48) as u8,
        (lo >> 40) as u8,
        (lo >> 32) as u8,
        (lo >> 24) as u8,
        (lo >> 16) as u8,
        (lo >> 8) as u8,
        lo as u8,
    ];
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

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
pub(super) struct HistoryEntry {
    /// Non-zero key in `PRIV_HISTORY_STATES_MAP`; `0` means `null`.
    pub(super) state_id: u32,
    /// Non-zero key in `PRIV_NAV_STATES_MAP`; `0` means `undefined`.
    pub(super) nav_state_id: u32,
    /// Unique `NavigationHistoryEntry.id` UUID.
    pub(super) nav_id: String,
    /// Slot `NavigationHistoryEntry.key` UUID (preserved across `replaceState`).
    pub(super) nav_key: String,
    pub(super) url: String,
    pub(super) same_document: bool,
}

impl HistoryEntry {
    /// An entry without state.
    pub(super) fn new(url: String) -> Self {
        Self {
            state_id: 0,
            nav_state_id: 0,
            nav_id: next_uuid_v4(),
            nav_key: next_uuid_v4(),
            url,
            same_document: true,
        }
    }
}

/// Pure-POD per-context session history stack (zero `v8::Global` handles).
pub(super) struct HistoryState {
    next_state_id: u32,
    next_nav_state_id: u32,
    pub(super) entries: Vec<HistoryEntry>,
    pub(super) index: usize,
    /// The `nav_key` of the entry that `back()` and the like go to after the
    /// scripts that run now. Its place may change until then.
    heading_for: Option<String>,
    scroll_restoration: ScrollRestoration,
    recent_mutations: VecDeque<Instant>,
}

impl HistoryState {
    fn new(initial_url: String) -> Self {
        Self {
            next_state_id: 1,
            next_nav_state_id: 1,
            entries: vec![HistoryEntry::new(initial_url)],
            index: 0,
            heading_for: None,
            scroll_restoration: ScrollRestoration::Auto,
            recent_mutations: VecDeque::new(),
        }
    }

    /// The place of the entry with this `nav_key`, if it is still there.
    pub(super) fn index_of(&self, nav_key: &str) -> Option<usize> {
        let mut entries = self.entries.iter();
        entries.position(|entry| entry.nav_key == nav_key)
    }

    fn alloc_state_id(&mut self) -> u32 {
        let id = self.next_state_id;
        self.next_state_id = self.next_state_id.wrapping_add(1);
        if self.next_state_id == 0 {
            self.next_state_id = 1;
        }
        id
    }

    pub(super) fn alloc_nav_state_id(&mut self) -> u32 {
        let id = self.next_nav_state_id;
        self.next_nav_state_id = self.next_nav_state_id.wrapping_add(1);
        if self.next_nav_state_id == 0 {
            self.next_nav_state_id = 1;
        }
        id
    }

    /// Sliding-window rate limiter matching Chrome's 200 calls / 10s IPC flood
    /// guard for `history.pushState` / `history.replaceState`.
    fn check_and_record_throttle(&mut self) -> bool {
        let now = Instant::now();
        while let Some(&front) = self.recent_mutations.front() {
            if now.duration_since(front) >= HISTORY_THROTTLE_WINDOW {
                self.recent_mutations.pop_front();
            } else {
                break;
            }
        }
        if self.recent_mutations.len() >= MAX_HISTORY_MUTATIONS_PER_WINDOW {
            return false;
        }
        self.recent_mutations.push_back(now);
        true
    }

    fn reset(&mut self) {
        self.next_state_id = 1;
        self.next_nav_state_id = 1;
        self.entries.clear();
        self.entries
            .push(HistoryEntry::new("about:blank".to_string()));
        self.index = 0;
        self.heading_for = None;
        self.scroll_restoration = ScrollRestoration::Auto;
        self.recent_mutations.clear();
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
pub(super) fn clone_history_state<'s>(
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

/// So many entries Chrome keeps, the last ones.
const MAX_ENTRIES: usize = 50;

/// Make `entry` the current one, after the last one or in its place. What came
/// after that is gone then, and `back()` counts from the new one.
pub(super) fn put_entry(
    scope: &mut v8::PinScope,
    history: &RefCell<HistoryState>,
    mut entry: HistoryEntry,
    is_replace: bool,
) -> HistoryEntry {
    let gone = {
        let history = &mut *history.borrow_mut();
        let current = &mut history.entries[history.index];
        if is_replace {
            entry.nav_key.clone_from(&current.nav_key);
            vec![std::mem::replace(current, entry.clone())]
        } else {
            let mut gone = history.entries.split_off(history.index + 1);
            history.entries.push(entry.clone());
            if history.entries.len() > MAX_ENTRIES {
                gone.push(history.entries.remove(0));
            }
            history.index = history.entries.len() - 1;
            history.heading_for = None;
            gone
        }
    };
    let state_ids: Vec<_> = gone.iter().map(|entry| entry.state_id).collect();
    delete_state_values(scope, &state_ids);
    let nav_state_ids = gone.iter().map(|entry| entry.nav_state_id);
    let nav_state_ids: Vec<_> = nav_state_ids
        .filter(|&id| id != entry.nav_state_id)
        .collect();
    navigation_api::delete_nav_state_values(scope, &nav_state_ids);
    entry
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
    if hist_state(scope, args.this().into()).is_some() {
        rv.set(state_of_current_entry(scope));
    }
}

/// The `history.state` of the page that `scope` is in.
pub(super) fn state_of_current_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Value> {
    let state_id = get_or_create_history_state(scope).and_then(|history| {
        let history = history.borrow();
        Some(history.entries.get(history.index)?.state_id)
    });
    state_id
        .filter(|&id| id != 0)
        .and_then(|id| {
            let states = get_or_create_global_private_map(scope, PRIV_HISTORY_STATES_MAP)?;
            let key = v8::Integer::new_from_unsigned(scope, id);
            states.get(scope, key.into())
        })
        .filter(|state| !state.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into())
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

    // Enforce Chrome/Blink's sliding-window IPC flood throttle (200 calls / 10s).
    // Real Blink silently ignores the 201st+ rapid `pushState`/`replaceState`
    // call without throwing or mutating `history.state`, `location`, or
    // `window.navigation`.
    if !rc.borrow_mut().check_and_record_throttle() {
        return;
    }

    let prev_nav_entry = navigation_api::snapshot_current_entry(scope);

    // Backfill the initial entry URL when `HistoryState` was created (or reset)
    // before `Page::navigate` / `location.href = ...` set the document URL, so
    // `history.back()` returns `location` to the initial document URL.
    let pre_href = current_href(scope);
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

    let mut entry = HistoryEntry::new(resolved_url);
    {
        let mut history = rc.borrow_mut();
        if !cloned_val.is_null() {
            entry.state_id = history.alloc_state_id();
        }
        if !is_push && let Some(last) = history.entries.get(history.index) {
            entry.nav_state_id = last.nav_state_id;
        }
    }
    store_state_value(scope, entry.state_id, cloned_val);
    put_entry(scope, &rc, entry, !is_push);
    navigation_api::notify_entry_change(
        scope,
        Some(if is_push { "push" } else { "replace" }),
        prev_nav_entry,
    );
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

fn hist_back<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if hist_state(scope, args.this().into()).is_some() {
        go::traverse_later(scope, -1);
    }
}

fn hist_forward<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if hist_state(scope, args.this().into()).is_some() {
        go::traverse_later(scope, 1);
    }
}

fn hist_go<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(delta) = args.get(0).int32_value(scope) else {
        return;
    };
    if hist_state(scope, args.this().into()).is_none() {
        return;
    }
    if delta == 0 {
        let here = current_href(scope);
        leave(scope, PendingNavigation::assign(here, "reload"));
    } else {
        go::traverse_later(scope, delta);
    }
}

// ---------------------------------------------------------------------------
// Per-context global `history` accessor & warm-reuse reset
// ---------------------------------------------------------------------------

fn get_or_create_history<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_HISTORY_INST)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let initial_url = current_href(scope);
    let state = Rc::new(RefCell::new(HistoryState::new(initial_url)));
    let inst = WebIdlStore::new_instance(scope, InterfaceId::History, state)?;
    set_private(scope, global, PRIV_HISTORY_INST, inst.into());
    Some(inst)
}

pub(super) fn get_or_create_history_state(
    scope: &mut v8::PinScope,
) -> Option<Rc<RefCell<HistoryState>>> {
    let inst = get_or_create_history(scope)?;
    hist_state(scope, inst.into())
}

pub(super) fn sync_initial_history_url(scope: &mut v8::PinScope, href: &str) {
    if href.is_empty() || href == "about:blank" {
        return;
    }
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_HISTORY_INST)
        && let Some(rc) = hist_state(scope, existing)
    {
        let mut st = rc.borrow_mut();
        if st.entries.len() == 1 && st.index == 0 && st.entries[0].url == "about:blank" {
            st.entries[0].url = href.to_string();
        }
    }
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
    navigation_api::install(scope);
}

/// Reset per-document navigation state (`History` stack, `scrollRestoration`,
/// private state map, `Navigation` entries/handlers, and `Location` URL) when
/// a pooled `Page` is reset for warm reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    clear_global_private_map(scope, PRIV_HISTORY_STATES_MAP);
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_HISTORY_INST)
        && let Some(rc) = hist_state(scope, existing)
    {
        rc.borrow_mut().reset();
    }
    navigation_api::reset_for_reuse(scope);
    location::reset_location_for_reuse(scope);
}
