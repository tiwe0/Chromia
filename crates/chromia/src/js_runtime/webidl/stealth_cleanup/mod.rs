//! Wave 10 Slice B: Native Rust/V8 Stealth Slots, Profile/SecureContext
//! Cleanup, and Warm-Reuse Globals Baseline Reaper (retiring
//! `stealth_bootstrap.js` and `cleanup_bootstrap.js` completely with zero JS
//! `eval`).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero JS `eval` / `Script::compile`.
//! - Zero instance-held `v8::Global` GC-cycle roots: all per-realm baseline
//!   lists/maps (`PRIV_BASELINE_KEYS`, `PRIV_BASELINE_WIN_ON`,
//!   `PRIV_BASELINE_DOC_ON`) live in `v8::Private` slots on `globalThis` traced
//!   by V8 GC; `StealthCleanupTemplates` holds only isolate-lifetime
//!   `v8::FunctionTemplate`s and pure-POD `StdRng`.
//! - Zero per-child-realm `v8::FunctionTemplate` allocations.

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::native_fns::install_native_fp_tostring_in_current_context;
use crate::js_runtime::webidl::builder::{
    define_interface_on_global, get_private, get_prop, make_resolved_promise, set_private,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::stealth::{BehaviorProfile, DeviceClass};
use deno_core::{JsRuntime, v8};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

const PRIV_BEHAVIOR_RAND: &str = "__chromia_behavior_rand__";
const PRIV_KEYSTROKE_SCHEDULE: &str = "__chromia_keystroke_schedule__";

const PRIV_OP_BEHAVIOR_RANDOM: &str = "__bo_op_behavior_random__";
const PRIV_BASELINE_KEYS: &str = "__bo_globals_baseline_keys__";
const PRIV_BASELINE_WIN_ON: &str = "__bo_globals_baseline_win_on__";
const PRIV_BASELINE_DOC_ON: &str = "__bo_globals_baseline_doc_on__";
/// Marks the global object if interfaces are not to be restored.
const PRIV_KEEP_INTERFACES: &str = "__bo_keep_interfaces__";

const INTERNAL_GLOBALS_TO_PURGE: &[&str] = &[
    "Deno",
    "ops",
    "_maskFunction",
    "_maskAsNative",
    "_nativeTag",
    "_chromia",
    "__chromia",
    "__bootstrap",
    "__cookieWrites",
    "__scriptErrors",
    "__bo_input_events",
    "__jsCookies",
    "__markGlobalsBaseline",
    "__resetPageGlobals",
    "__cancelAllListeners",
    "__resetDomRegistries",
    "__bgSetTimeout",
    "__cancelAllTimers",
    "__exportIndexedDB",
    "__importIndexedDB",
    "__drainCspViolations",
    "__pendingNavigation",
    "__keepLongTimersRefed",
    "__syncCookiesFromNet",
    "__documentReadyState",
    "__errors",
    "__bo_notify_mo",
    "__bo_bind_mo_notify",
    "__bo_crypto_set_secure",
    "__bo_storage_set_secure",
    "__bo_caches_set_secure",
    "__bo_gpu_set_secure",
    "__bo_webgpu_set_secure",
    "__bo_get_storage_manager",
    "__bo_get_gpu",
    "__bo_wire_serialize",
    "__bo_mark_trusted",
];

struct StealthCleanupState {
    behavior_rand_tmpl: Option<v8::Global<v8::FunctionTemplate>>,
    keystroke_schedule_tmpl: Option<v8::Global<v8::FunctionTemplate>>,
    ios_request_perm_tmpl: Option<v8::Global<v8::FunctionTemplate>>,
    fallback_rng: StdRng,
}

impl Default for StealthCleanupState {
    fn default() -> Self {
        let seed = std::env::var("CHROMIA_BEHAVIOR_SEED")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or_else(rand::random::<u64>);
        Self {
            behavior_rand_tmpl: None,
            keystroke_schedule_tmpl: None,
            ios_request_perm_tmpl: None,
            fallback_rng: StdRng::seed_from_u64(seed),
        }
    }
}

pub(super) fn read_stealth_flags(scope: &v8::PinScope) -> (bool, bool) {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let borrowed = op_state_rc.borrow();
    borrowed
        .try_borrow::<StealthState>()
        .map(|s| {
            let is_ios = s
                .profile
                .as_ref()
                .is_some_and(|p| matches!(p.device_class, DeviceClass::MobileIOS));
            (s.is_secure_context, is_ios)
        })
        .unwrap_or((true, false))
}

fn is_worker_realm(scope: &v8::PinScope) -> bool {
    WebIdlStore::is_registered(scope, InterfaceId::WorkerNavigator)
        && !WebIdlStore::is_registered(scope, InterfaceId::Navigator)
}

fn get_or_build_tmpl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    slot_get: fn(&StealthCleanupState) -> Option<v8::Global<v8::FunctionTemplate>>,
    slot_set: fn(&mut StealthCleanupState, v8::Global<v8::FunctionTemplate>),
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
    length: i32,
    class_name: &str,
) -> Option<v8::Local<'s, v8::FunctionTemplate>> {
    let rc =
        WebIdlStore::clone_module_rc::<StealthCleanupState>(scope, StealthCleanupState::default)?;
    if let Some(existing) = slot_get(&rc.borrow()) {
        return Some(v8::Local::new(scope, &existing));
    }
    let tmpl = v8::FunctionTemplate::builder(cb)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(n) = v8_str(scope, class_name) {
        tmpl.set_class_name(n);
    }
    let g = v8::Global::new(scope, tmpl);
    slot_set(&mut rc.borrow_mut(), g);
    Some(tmpl)
}

// ---------------------------------------------------------------------------
// Stealth Symbol Slots (`__chromia_behavior_rand__` & `__chromia_keystroke_schedule__`)
// ---------------------------------------------------------------------------

/// Sample one uniform `[0.0, 1.0)` behavioral RNG draw natively in Rust.
pub fn sample_behavior_random(scope: &mut v8::PinScope) -> f64 {
    let global = scope.get_current_context().global(scope);
    if let Some(op_fn) = WebIdlStore::get_captured_fn(scope, PRIV_OP_BEHAVIOR_RANDOM) {
        v8::tc_scope!(let tc, scope);
        if let Some(res) = op_fn.call(tc, global.into(), &[])
            && let Some(n) = res.number_value(tc)
            && n.is_finite()
            && (0.0..1.0).contains(&n)
        {
            return n;
        }
    }
    WebIdlStore::clone_module_rc::<StealthCleanupState>(scope, StealthCleanupState::default)
        .map(|rc| rc.borrow_mut().fallback_rng.random::<f64>())
        .unwrap_or_else(rand::random::<f64>)
}

fn behavior_rand_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(sample_behavior_random(scope));
}

fn char_to_code(c: char) -> String {
    match c {
        'a'..='z' | 'A'..='Z' => format!("Key{}", c.to_ascii_uppercase()),
        '0'..='9' => format!("Digit{c}"),
        ' ' => "Space".to_string(),
        '\n' => "Enter".to_string(),
        '\t' => "Tab".to_string(),
        _ => "Unidentified".to_string(),
    }
}

fn keystroke_schedule_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let (text, base_wpm) = {
        v8::tc_scope!(let tc, scope);
        let arg0 = args.get(0);
        let text = if arg0.is_null_or_undefined() {
            String::new()
        } else {
            to_rust_string(tc, arg0).unwrap_or_default()
        };
        let wpm = if args.length() >= 2 && !args.get(1).is_null_or_undefined() {
            args.get(1).int32_value(tc).unwrap_or(0)
        } else {
            0
        };
        if tc.has_caught() {
            let empty = v8::Array::new(tc, 0);
            rv.set(empty.into());
            return;
        }
        (text, wpm)
    };
    let mut profile = BehaviorProfile::default();
    if base_wpm > 0 {
        profile.typing_wpm_mean = base_wpm as f32;
    }
    let timings = crate::stealth::behavior::keystroke_timings(&text, &profile);
    let arr = v8::Array::new(scope, timings.len() as i32);
    let (Some(k_key), Some(k_code), Some(k_down), Some(k_up)) = (
        v8_str(scope, "key"),
        v8_str(scope, "code"),
        v8_str(scope, "down_ms"),
        v8_str(scope, "up_ms"),
    ) else {
        rv.set(arr.into());
        return;
    };
    let mut acc = 0.0_f64;
    for (i, k) in timings.into_iter().enumerate() {
        acc += f64::from(k.flight_ms);
        let down = acc;
        let up = acc + f64::from(k.dwell_ms);
        acc = up;
        let entry = v8::Object::new(scope);
        let key_s = k.ch.to_string();
        let code_s = char_to_code(k.ch);
        if let (Some(kv), Some(cv)) = (v8_str(scope, &key_s), v8_str(scope, &code_s)) {
            let _ = entry.set(scope, k_key.into(), kv.into());
            let _ = entry.set(scope, k_code.into(), cv.into());
        }
        let dv = v8::Number::new(scope, down);
        let uv = v8::Number::new(scope, up);
        let _ = entry.set(scope, k_down.into(), dv.into());
        let _ = entry.set(scope, k_up.into(), uv.into());
        arr.set_index(scope, i as u32, entry.into());
    }
    rv.set(arr.into());
}

fn install_stealth_slots_in_context(scope: &mut v8::PinScope) {
    let _ = install_native_fp_tostring_in_current_context(scope);
    WebIdlStore::capture_deno_op(scope, PRIV_OP_BEHAVIOR_RANDOM, "op_behavior_random");

    // Store stealth behavioral helpers strictly in `v8::Private` slots (zero
    // `Symbol.for(...)` global registry entries or `globalThis` own symbols).
    let global = scope.get_current_context().global(scope);
    if get_private(scope, global, PRIV_BEHAVIOR_RAND).is_none()
        && let Some(tmpl) = get_or_build_tmpl(
            scope,
            |s| s.behavior_rand_tmpl.clone(),
            |s, g| s.behavior_rand_tmpl = Some(g),
            behavior_rand_cb,
            0,
            "",
        )
        && let Some(func) = tmpl.get_function(scope)
    {
        set_private(scope, global, PRIV_BEHAVIOR_RAND, func.into());
    }

    if get_private(scope, global, PRIV_KEYSTROKE_SCHEDULE).is_none()
        && let Some(tmpl) = get_or_build_tmpl(
            scope,
            |s| s.keystroke_schedule_tmpl.clone(),
            |s, g| s.keystroke_schedule_tmpl = Some(g),
            keystroke_schedule_cb,
            2,
            "",
        )
        && let Some(func) = tmpl.get_function(scope)
    {
        set_private(scope, global, PRIV_KEYSTROKE_SCHEDULE, func.into());
    }
}

/// Install native `Function.prototype.toString` masking and the Symbol-keyed
/// stealth behavioral slots (`__chromia_behavior_rand__` and
/// `__chromia_keystroke_schedule__`) in the current realm (and register a
/// per-context hook for child iframe realms). Zero JS `eval`.
pub fn install_stealth_slots(scope: &mut v8::PinScope) {
    WebIdlStore::ensure(scope);
    install_stealth_slots_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_stealth_slots_in_context);
}

// ---------------------------------------------------------------------------
// iOS 13+ DeviceMotionEvent / DeviceOrientationEvent.requestPermission
// ---------------------------------------------------------------------------

fn ios_request_permission_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(denied) = v8_str(scope, "denied")
        && let Some(p) = make_resolved_promise(scope, denied.into())
    {
        rv.set(p.into());
    }
}

/// Expose iOS 13+ `Device{Motion,Orientation}Event.requestPermission()` strictly
/// on `DeviceClass::MobileIOS` Window realms and remove them on all other
/// profiles.
pub fn apply_ios_device_event_permissions(scope: &mut v8::PinScope) {
    if is_worker_realm(scope) {
        return;
    }
    let (_, is_ios) = read_stealth_flags(scope);
    let was_ios = WebIdlStore::try_clone_module_rc::<StealthCleanupState>(scope)
        .is_some_and(|state| state.borrow().ios_request_perm_tmpl.is_some());
    if !is_ios && !was_ios {
        return; // nothing to remove, and looking would create the interfaces
    }
    let global = scope.get_current_context().global(scope);
    let Some(req_k) = v8_str(scope, "requestPermission") else {
        return;
    };
    for ctor_name in ["DeviceMotionEvent", "DeviceOrientationEvent"] {
        let Some(ctor) = get_prop(scope, global, ctor_name)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        else {
            continue;
        };
        if !is_ios {
            let _ = ctor.delete(scope, req_k.into());
            continue;
        }
        if get_prop(scope, ctor, "requestPermission").is_some_and(|v| v.is_function()) {
            continue;
        }
        if let Some(tmpl) = get_or_build_tmpl(
            scope,
            |s| s.ios_request_perm_tmpl.clone(),
            |s, g| s.ios_request_perm_tmpl = Some(g),
            ios_request_permission_cb,
            0,
            "requestPermission",
        ) && let Some(func) = tmpl.get_function(scope)
        {
            func.set_name(req_k);
            let _ = ctor.define_own_property(
                scope,
                req_k.into(),
                func.into(),
                v8::PropertyAttribute::DONT_ENUM,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Native `v8::Private`-backed Globals Baseline & Warm-Reuse Reaper
// ---------------------------------------------------------------------------

/// All own string and symbol keys of `target`, including non-enumerable ones.
fn own_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    let args = v8::GetPropertyNamesArgs {
        mode: v8::KeyCollectionMode::OwnOnly,
        property_filter: v8::PropertyFilter::ALL_PROPERTIES,
        index_filter: v8::IndexFilter::IncludeIndices,
        key_conversion: v8::KeyConversionMode::ConvertToString,
    };
    target.get_own_property_names(scope, args)
}

/// Whether a property key starts with `on`, without copying the whole string.
fn is_on_handler_name(scope: &mut v8::PinScope, key: v8::Local<v8::Value>) -> bool {
    let Ok(name) = v8::Local::<v8::String>::try_from(key) else {
        return false;
    };
    let mut start = [0u16; 2];
    name.write_v2(scope, 0, &mut start, v8::WriteFlags::empty());
    start == [u16::from(b'o'), u16::from(b'n')]
}

fn snapshot_on_handlers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<v8::Object>,
    keys: v8::Local<v8::Array>,
) -> v8::Local<'s, v8::Map> {
    let map = v8::Map::new(scope);
    v8::tc_scope!(let tc, scope);
    for i in 0..keys.length() {
        let Some(k) = keys.get_index(tc, i) else {
            continue;
        };
        if !is_on_handler_name(tc, k) {
            continue;
        }
        v8::tc_scope!(let inner, tc);
        if let Some(val) = target.get(inner, k) {
            let _ = map.set(inner, k, val);
        }
    }
    map
}

fn restore_on_handlers(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    baseline: v8::Local<v8::Map>,
) {
    let Some(keys) = own_keys(scope, target) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    for i in 0..keys.length() {
        let Some(k) = keys.get_index(tc, i) else {
            continue;
        };
        if !is_on_handler_name(tc, k) {
            continue;
        }
        v8::tc_scope!(let inner, tc);
        let Some(cur) = target.get(inner, k) else {
            continue;
        };
        let orig = baseline.get(inner, k);
        if let Some(orig_v) = orig {
            if orig_v.strict_equals(cur) {
                continue;
            }
            if orig_v.is_function() {
                // Restore engine-installed baseline `on*` handlers even if a
                // page (or an earlier subsystem reset) nulled or replaced them.
                let _ = target.set(inner, k, orig_v);
            } else if cur.is_function() {
                let null_v: v8::Local<v8::Value> = v8::null(inner).into();
                let _ = target.set(inner, k, null_v);
            }
        } else if cur.is_function() {
            let null_v: v8::Local<v8::Value> = v8::null(inner).into();
            let _ = target.set(inner, k, null_v);
        }
    }
}

/// Snapshot all current own string + symbol keys on `globalThis` and `on*`
/// handler values on `globalThis` and `document` into cycle-free `v8::Private`
/// slots on `globalThis`.
pub fn mark_globals_baseline(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(keys) = own_keys(scope, global) else {
        return;
    };
    // Kept as the plain list: most pages are never reset, so that building a
    // set of 1,200 names is left to `baseline_keys`.
    set_private(scope, global, PRIV_BASELINE_KEYS, keys.into());

    let win_on = snapshot_on_handlers(scope, global, keys);
    set_private(scope, global, PRIV_BASELINE_WIN_ON, win_on.into());

    if let Some(doc) =
        get_prop(scope, global, "document").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        && let Some(doc_keys) = own_keys(scope, doc)
    {
        let doc_on = snapshot_on_handlers(scope, doc, doc_keys);
        set_private(scope, global, PRIV_BASELINE_DOC_ON, doc_on.into());
    }
}

/// The keys that `globalThis` had when the first page started.
fn baseline_keys<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Set>> {
    let global = scope.get_current_context().global(scope);
    let keys = get_private(scope, global, PRIV_BASELINE_KEYS)?;
    let keys = v8::Local::<v8::Array>::try_from(keys).ok()?;
    let set = v8::Set::new(scope);
    for i in 0..keys.length() {
        if let Some(key) = keys.get_index(scope, i) {
            let _ = set.add(scope, key);
        }
    }
    Some(set)
}

/// Leave the interfaces alone when the page is reset. An init script may have
/// replaced some, and it does not run again.
pub(crate) fn keep_interfaces(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let is_secure = read_stealth_flags(scope).0;
    let is_secure = v8::Boolean::new(scope, is_secure);
    set_private(scope, global, PRIV_KEEP_INTERFACES, is_secure.into());
}

/// Whether the page was a secure context when its init script ran, if it has one.
pub(super) fn kept_interfaces(scope: &mut v8::PinScope) -> Option<bool> {
    let global = scope.get_current_context().global(scope);
    let was_secure = get_private(scope, global, PRIV_KEEP_INTERFACES)?;
    was_secure.is_boolean().then(|| was_secure.is_true())
}

/// Put the interfaces back that the last page has replaced or deleted. Those
/// that only a secure context has are left to `apply_secure_context`.
pub(super) fn restore_interfaces(scope: &mut v8::PinScope) {
    WebIdlStore::begin_page(scope);
    let Some(baseline) = baseline_keys(scope) else {
        return;
    };
    for (name, id) in WebIdlStore::interface_names(scope) {
        if let Some(key) = v8_str(scope, name)
            && baseline.has(scope, key.into()) == Some(true)
        {
            define_interface_on_global(scope, name, id);
        }
    }
}

/// Delete all string + symbol properties of `globalThis` that are not in the
/// marked baseline. Returns their number.
///
/// This comes before `webidl::reset_for_reuse`: a page that was no secure
/// context at first has got interfaces after the baseline, and may need them.
pub fn remove_page_globals(scope: &mut v8::PinScope) -> u32 {
    let global = scope.get_current_context().global(scope);
    let Some(seen) = baseline_keys(scope) else {
        return 0;
    };
    let mut removed = 0u32;
    if let Some(keys) = own_keys(scope, global) {
        for i in 0..keys.length() {
            let Some(k) = keys.get_index(scope, i) else {
                continue;
            };
            if seen.has(scope, k) == Some(true) {
                continue;
            }
            v8::tc_scope!(let tc, scope);
            if global.delete(tc, k) == Some(true) {
                removed = removed.saturating_add(1);
            }
        }
    }
    removed
}

/// Give the `on*` handlers of `globalThis` and `document` the values that they
/// had at the baseline. This comes after `webidl::reset_for_reuse`, which
/// removes them.
pub fn restore_page_handlers(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let Some(win_on) = get_private(scope, global, PRIV_BASELINE_WIN_ON)
        .and_then(|v| v8::Local::<v8::Map>::try_from(v).ok())
    {
        restore_on_handlers(scope, global, win_on);
    }
    if let (Some(doc), Some(doc_on)) = (
        get_prop(scope, global, "document").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok()),
        get_private(scope, global, PRIV_BASELINE_DOC_ON)
            .and_then(|v| v8::Local::<v8::Map>::try_from(v).ok()),
    ) {
        restore_on_handlers(scope, doc, doc_on);
    }
}

fn purge_on_target(scope: &mut v8::PinScope, target: v8::Local<v8::Object>) {
    for &name in INTERNAL_GLOBALS_TO_PURGE {
        let Some(k) = v8_str(scope, name) else {
            continue;
        };
        v8::tc_scope!(let tc, scope);
        if target.has_own_property(tc, k.into()) == Some(true) {
            let _ = target.delete(tc, k.into());
        }
    }
}

/// Purge all Deno / internal / retired bootstrap globals from `globalThis`
/// (and `globalThis.window` when distinct).
pub fn purge_internal_globals(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    purge_on_target(scope, global);
    if let Some(win) =
        get_prop(scope, global, "window").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        && !win.strict_equals(global.into())
    {
        purge_on_target(scope, win);
    }
}

/// Execute full post-install native cleanup for a Window or Worker realm:
/// 1. Ensures native `Function.prototype.toString` and stealth behavioral slots
///    are installed (capturing `op_behavior_random` before `Deno` is purged).
/// 2. Applies `[SecureContext]` gating across all native WebIDL subsystems.
/// 3. Applies iOS 13+ `Device{Motion,Orientation}Event.requestPermission` gating.
/// 4. Purges `Deno` and all internal/retired bootstrap hooks from `globalThis`.
///
/// It takes no globals baseline: the page does, after its last own change to
/// `globalThis` and before the first script of the site.
pub fn run_cleanup(scope: &mut v8::PinScope, is_worker: bool) {
    install_stealth_slots(scope);
    let (is_secure, _) = read_stealth_flags(scope);
    crate::js_runtime::webidl::apply_secure_context_to_new_realm(scope, is_secure);
    if !is_worker {
        apply_ios_device_event_permissions(scope);
    }
    purge_internal_globals(scope);
}

/// Re-apply profile-conditional device-event permissions and defensive internal
/// purge during warm page reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    apply_ios_device_event_permissions(scope);
    purge_internal_globals(scope);
}
