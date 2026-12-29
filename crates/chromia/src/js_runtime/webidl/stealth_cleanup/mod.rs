//! Wave 10 Slice B: Native Rust/V8 Stealth Slots, Profile/SecureContext
//! Cleanup, and Warm-Reuse Globals Baseline Reaper (retiring
//! `stealth_bootstrap.js` and `cleanup_bootstrap.js` completely with zero JS
//! `eval`).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero JS `eval` / `Script::compile`.
//! - Zero instance-held `v8::Global` GC-cycle roots: all per-realm baseline
//!   sets/maps (`PRIV_BASELINE_KEYS`, `PRIV_BASELINE_WIN_ON`,
//!   `PRIV_BASELINE_DOC_ON`) live in `v8::Private` slots on `globalThis` traced
//!   by V8 GC; `StealthCleanupTemplates` holds only isolate-lifetime
//!   `v8::FunctionTemplate`s and pure-POD `StdRng`.
//! - Zero per-child-realm `v8::FunctionTemplate` allocations.

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::native_fns::{
    get_js_global_symbol, install_native_fp_tostring_in_current_context,
};
use crate::js_runtime::webidl::builder::{
    define_on_global, get_private, get_prop, make_resolved_promise, set_private, to_rust_string,
    v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::stealth::{BehaviorProfile, DeviceClass};
use deno_core::{v8, JsRuntime};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

const SYM_BEHAVIOR_RAND: &str = "__chromia_behavior_rand__";
const SYM_KEYSTROKE_SCHEDULE: &str = "__chromia_keystroke_schedule__";

const PRIV_OP_BEHAVIOR_RANDOM: &str = "__bo_op_behavior_random__";
const PRIV_BASELINE_KEYS: &str = "__bo_globals_baseline_keys__";
const PRIV_BASELINE_WIN_ON: &str = "__bo_globals_baseline_win_on__";
const PRIV_BASELINE_DOC_ON: &str = "__bo_globals_baseline_doc_on__";

const BASELINE_ALWAYS_KEEP: &[&str] = &[
    "_chromia",
    "__cookieWrites",
    "__scriptErrors",
    "__bo_input_events",
    "__jsCookies",
    "__markGlobalsBaseline",
    "__resetPageGlobals",
];

const INTERNAL_GLOBALS_TO_PURGE: &[&str] = &[
    "Deno",
    "ops",
    "_maskFunction",
    "_maskAsNative",
    "_nativeTag",
    "__chromia",
    "__bootstrap",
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
    mark_baseline_tmpl: Option<v8::Global<v8::FunctionTemplate>>,
    reset_globals_tmpl: Option<v8::Global<v8::FunctionTemplate>>,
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
            mark_baseline_tmpl: None,
            reset_globals_tmpl: None,
            fallback_rng: StdRng::seed_from_u64(seed),
        }
    }
}

fn read_stealth_flags(scope: &v8::PinScope) -> (bool, bool) {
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
    WebIdlStore::get_template(scope, InterfaceId::WorkerNavigator).is_some()
        && WebIdlStore::get_template(scope, InterfaceId::Navigator).is_none()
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

fn behavior_rand_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(op_fn) = WebIdlStore::get_captured_fn(scope, PRIV_OP_BEHAVIOR_RANDOM) {
        v8::tc_scope!(let tc, scope);
        if let Some(res) = op_fn.call(tc, global.into(), &[]) {
            if let Some(n) = res.number_value(tc) {
                if n.is_finite() && (0.0..1.0).contains(&n) {
                    rv.set_double(n);
                    return;
                }
            }
        }
    }
    let val =
        WebIdlStore::clone_module_rc::<StealthCleanupState>(scope, StealthCleanupState::default)
            .map(|rc| rc.borrow_mut().fallback_rng.random::<f64>())
            .unwrap_or_else(rand::random::<f64>);
    rv.set_double(val);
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

    let global = scope.get_current_context().global(scope);
    if let Some(sym) = get_js_global_symbol(scope, SYM_BEHAVIOR_RAND) {
        if global.has_own_property(scope, sym.into()) != Some(true) {
            if let Some(tmpl) = get_or_build_tmpl(
                scope,
                |s| s.behavior_rand_tmpl.clone(),
                |s, g| s.behavior_rand_tmpl = Some(g),
                behavior_rand_cb,
                0,
                "",
            ) {
                if let Some(func) = tmpl.get_function(scope) {
                    let _ = global.define_own_property(
                        scope,
                        sym.into(),
                        func.into(),
                        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
                    );
                }
            }
        }
    }

    if let Some(sym) = get_js_global_symbol(scope, SYM_KEYSTROKE_SCHEDULE) {
        if global.has_own_property(scope, sym.into()) != Some(true) {
            if let Some(tmpl) = get_or_build_tmpl(
                scope,
                |s| s.keystroke_schedule_tmpl.clone(),
                |s, g| s.keystroke_schedule_tmpl = Some(g),
                keystroke_schedule_cb,
                2,
                "",
            ) {
                if let Some(func) = tmpl.get_function(scope) {
                    let _ = global.define_own_property(
                        scope,
                        sym.into(),
                        func.into(),
                        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
                    );
                }
            }
        }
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
    if let Some(denied) = v8_str(scope, "denied") {
        if let Some(p) = make_resolved_promise(scope, denied.into()) {
            rv.set(p.into());
        }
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
        ) {
            if let Some(func) = tmpl.get_function(scope) {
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
}

// ---------------------------------------------------------------------------
// Native `v8::Private`-backed Globals Baseline & Warm-Reuse Reaper
// ---------------------------------------------------------------------------

fn snapshot_on_handlers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Map> {
    let map = v8::Map::new(scope);
    let args = v8::GetPropertyNamesArgs {
        mode: v8::KeyCollectionMode::OwnOnly,
        property_filter: v8::PropertyFilter::SKIP_SYMBOLS,
        index_filter: v8::IndexFilter::SkipIndices,
        key_conversion: v8::KeyConversionMode::ConvertToString,
    };
    v8::tc_scope!(let tc, scope);
    let Some(names) = target.get_own_property_names(tc, args) else {
        return map;
    };
    for i in 0..names.length() {
        let Some(k) = names.get_index(tc, i) else {
            continue;
        };
        if !k.is_string() {
            continue;
        }
        let ks = k.to_rust_string_lossy(tc);
        if !ks.starts_with("on") {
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
    let args = v8::GetPropertyNamesArgs {
        mode: v8::KeyCollectionMode::OwnOnly,
        property_filter: v8::PropertyFilter::SKIP_SYMBOLS,
        index_filter: v8::IndexFilter::SkipIndices,
        key_conversion: v8::KeyConversionMode::ConvertToString,
    };
    v8::tc_scope!(let tc, scope);
    let Some(names) = target.get_own_property_names(tc, args) else {
        return;
    };
    for i in 0..names.length() {
        let Some(k) = names.get_index(tc, i) else {
            continue;
        };
        if !k.is_string() {
            continue;
        }
        let ks = k.to_rust_string_lossy(tc);
        if !ks.starts_with("on") {
            continue;
        }
        v8::tc_scope!(let inner, tc);
        let Some(cur) = target.get(inner, k) else {
            continue;
        };
        if !cur.is_function() {
            continue;
        }
        let orig = baseline.get(inner, k);
        if let Some(orig_v) = orig {
            if orig_v.strict_equals(cur) {
                continue;
            }
            let replacement: v8::Local<v8::Value> = if orig_v.is_function() {
                orig_v
            } else {
                v8::null(inner).into()
            };
            let _ = target.set(inner, k, replacement);
        } else {
            let null_v: v8::Local<v8::Value> = v8::null(inner).into();
            let _ = target.set(inner, k, null_v);
        }
    }
}

/// Snapshot all current own string + symbol keys on `globalThis` (plus engine
/// instrumentation allowlist) and `on*` handler values on `globalThis` and
/// `document` into cycle-free `v8::Private` slots on `globalThis`.
pub fn mark_globals_baseline(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let seen = v8::Map::new(scope);
    let marker: v8::Local<v8::Value> = v8::Boolean::new(scope, true).into();
    for &keep in BASELINE_ALWAYS_KEEP {
        if let Some(s) = v8_str(scope, keep) {
            let _ = seen.set(scope, s.into(), marker);
        }
    }
    let prop_args = v8::GetPropertyNamesArgs {
        mode: v8::KeyCollectionMode::OwnOnly,
        property_filter: v8::PropertyFilter::ALL_PROPERTIES,
        index_filter: v8::IndexFilter::IncludeIndices,
        key_conversion: v8::KeyConversionMode::ConvertToString,
    };
    if let Some(keys) = global.get_own_property_names(scope, prop_args) {
        for i in 0..keys.length() {
            if let Some(k) = keys.get_index(scope, i) {
                let _ = seen.set(scope, k, marker);
            }
        }
    }
    set_private(scope, global, PRIV_BASELINE_KEYS, seen.into());

    let win_on = snapshot_on_handlers(scope, global);
    set_private(scope, global, PRIV_BASELINE_WIN_ON, win_on.into());

    if let Some(doc) =
        get_prop(scope, global, "document").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        let doc_on = snapshot_on_handlers(scope, doc);
        set_private(scope, global, PRIV_BASELINE_DOC_ON, doc_on.into());
    }
}

/// Delete all page-added string + symbol properties on `globalThis` not in the
/// marked baseline and restore mutated `on*` handlers on `globalThis` and
/// `document`. Returns the number of deleted properties.
pub fn reset_page_globals(scope: &mut v8::PinScope) -> u32 {
    let global = scope.get_current_context().global(scope);
    let Some(seen) = get_private(scope, global, PRIV_BASELINE_KEYS)
        .and_then(|v| v8::Local::<v8::Map>::try_from(v).ok())
    else {
        return 0;
    };
    let prop_args = v8::GetPropertyNamesArgs {
        mode: v8::KeyCollectionMode::OwnOnly,
        property_filter: v8::PropertyFilter::ALL_PROPERTIES,
        index_filter: v8::IndexFilter::IncludeIndices,
        key_conversion: v8::KeyConversionMode::ConvertToString,
    };
    let mut removed = 0u32;
    if let Some(keys) = global.get_own_property_names(scope, prop_args) {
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
    removed
}

fn mark_baseline_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    mark_globals_baseline(scope);
}

fn reset_globals_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(reset_page_globals(scope));
}

fn ensure_baseline_fns(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let already_seeded = get_private(scope, global, PRIV_BASELINE_KEYS)
        .is_some_and(|v| v8::Local::<v8::Map>::try_from(v).is_ok());

    if let Some(tmpl) = get_or_build_tmpl(
        scope,
        |s| s.mark_baseline_tmpl.clone(),
        |s, g| s.mark_baseline_tmpl = Some(g),
        mark_baseline_cb,
        0,
        "__markGlobalsBaseline",
    ) {
        if let Some(f) = tmpl.get_function(scope) {
            if let Some(n) = v8_str(scope, "__markGlobalsBaseline") {
                f.set_name(n);
            }
            define_on_global(scope, "__markGlobalsBaseline", f.into());
        }
    }
    if let Some(tmpl) = get_or_build_tmpl(
        scope,
        |s| s.reset_globals_tmpl.clone(),
        |s, g| s.reset_globals_tmpl = Some(g),
        reset_globals_cb,
        0,
        "__resetPageGlobals",
    ) {
        if let Some(f) = tmpl.get_function(scope) {
            if let Some(n) = v8_str(scope, "__resetPageGlobals") {
                f.set_name(n);
            }
            define_on_global(scope, "__resetPageGlobals", f.into());
        }
    }
    if !already_seeded {
        mark_globals_baseline(scope);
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
    {
        if !win.strict_equals(global.into()) {
            purge_on_target(scope, win);
        }
    }
}

/// Execute full post-install native cleanup for a Window or Worker realm:
/// 1. Ensures native `Function.prototype.toString` and stealth behavioral slots
///    are installed (capturing `op_behavior_random` before `Deno` is purged).
/// 2. Applies `[SecureContext]` gating across all native WebIDL subsystems.
/// 3. Applies iOS 13+ `Device{Motion,Orientation}Event.requestPermission` gating.
/// 4. Purges `Deno` and all internal/retired bootstrap hooks from `globalThis`.
/// 5. Installs `__markGlobalsBaseline` / `__resetPageGlobals` and seeds the
///    initial baseline once (idempotent across repeated calls).
pub fn run_cleanup(scope: &mut v8::PinScope, is_worker: bool) {
    install_stealth_slots(scope);
    let (is_secure, _) = read_stealth_flags(scope);
    crate::js_runtime::webidl::apply_secure_context(scope, is_secure);
    if !is_worker {
        apply_ios_device_event_permissions(scope);
    }
    purge_internal_globals(scope);
    ensure_baseline_fns(scope);
}

/// Re-apply profile-conditional device-event permissions and defensive internal
/// purge during warm page reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    apply_ios_device_event_permissions(scope);
    purge_internal_globals(scope);
}
