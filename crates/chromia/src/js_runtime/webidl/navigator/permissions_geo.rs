//! Native V8 implementations of `Permissions` (`461`), `PermissionStatus` (`462`),
//! and `Geolocation` / `GeolocationPosition` / `GeolocationCoordinates` /
//! `GeolocationPositionError` (`463..=466`).

use super::shared::{
    event_handler_cbs, is_mobile_ios, read_is_secure_context, reject_type_error, resolve_val,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, make_rejected_promise, throw_type_error, to_rust_string,
    try_get_prop, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;

const PRIV_PERM_ONCHANGE: &str = "__bo_perm_onchange__";
const PRIV_GEO_COORDS: &str = "__bo_geo_coords__";

struct PermissionsState;
struct PermissionStatusState {
    name: String,
    default_state: &'static str,
    sc_gated: bool,
}

const SAFARI_PERMISSIONS: &[&str] = &[
    "notifications",
    "push",
    "camera",
    "microphone",
    "geolocation",
    "persistent-storage",
];

fn normalize_permission_status_name(name: &str) -> String {
    match name {
        "camera" => "video_capture".to_string(),
        "microphone" => "audio_capture".to_string(),
        "clipboard-read" => "clipboard_read".to_string(),
        "clipboard-write" => "clipboard_write".to_string(),
        other => other.to_string(),
    }
}

fn lookup_chrome_permission(name: &str) -> Option<(&'static str, bool)> {
    match name {
        "geolocation"
        | "notifications"
        | "push"
        | "midi"
        | "camera"
        | "microphone"
        | "clipboard-read"
        | "nfc"
        | "display-capture"
        | "window-management"
        | "storage-access"
        | "top-level-storage-access"
        | "local-fonts"
        | "idle-detection"
        | "speaker-selection"
        | "captured-surface-control"
        | "keyboard-lock" => Some(("prompt", true)),
        "persistent-storage"
        | "background-sync"
        | "background-fetch"
        | "clipboard-write"
        | "payment-handler"
        | "accelerometer"
        | "gyroscope"
        | "magnetometer"
        | "ambient-light-sensor"
        | "screen-wake-lock"
        | "compute-pressure"
        | "pointer-lock" => Some(("granted", false)),
        "periodic-background-sync" => Some(("denied", false)),
        _ => None,
    }
}

pub(super) fn new_permissions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(scope, InterfaceId::Permissions, PermissionsState)?;
    WebIdlStore::mark_host_event_target(scope, obj);
    Some(obj)
}

fn perm_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Permissions) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let Ok(desc) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        if let Some(p) = reject_type_error(
            scope,
            "Failed to execute 'query' on 'Permissions': parameter 1 is not of type 'PermissionDescriptor'.",
        ) {
            rv.set(p.into());
        }
        return;
    };
    let name_val = {
        v8::tc_scope!(let tc, scope);
        let v = try_get_prop(tc, desc, "name");
        if tc.has_caught() {
            if let Some(exc) = tc.exception()
                && let Some(p) = make_rejected_promise(tc, exc)
            {
                rv.set(p.into());
            }
            return;
        }
        v.ok()
    };
    let Some(name_v) = name_val.filter(|v| !v.is_undefined()) else {
        if let Some(p) = reject_type_error(
            scope,
            "Failed to execute 'query' on 'Permissions': Failed to read the 'name' property from 'PermissionDescriptor': Required member is undefined.",
        ) {
            rv.set(p.into());
        }
        return;
    };
    let name = {
        v8::tc_scope!(let tc, scope);
        let coerced = to_rust_string(tc, name_v);
        if tc.has_caught() {
            if let Some(exc) = tc.exception()
                && let Some(p) = make_rejected_promise(tc, exc)
            {
                rv.set(p.into());
            }
            return;
        }
        coerced.unwrap_or_default()
    };
    if is_mobile_ios(scope) && !SAFARI_PERMISSIONS.contains(&name.as_str()) {
        if let Some(p) = reject_type_error(
            scope,
            &format!(
                "Failed to execute 'query' on 'Permissions': The provided value '{name}' is not a valid enum value of type PermissionName."
            ),
        ) {
            rv.set(p.into());
        }
        return;
    }
    let Some((default_state, sc_gated)) = lookup_chrome_permission(&name) else {
        if let Some(p) = reject_type_error(
            scope,
            &format!(
                "Failed to execute 'query' on 'Permissions': The provided value '{name}' is not a valid enum value of type PermissionName."
            ),
        ) {
            rv.set(p.into());
        }
        return;
    };
    if let Some(status) = WebIdlStore::new_instance(
        scope,
        InterfaceId::PermissionStatus,
        PermissionStatusState {
            name: normalize_permission_status_name(&name),
            default_state,
            sc_gated,
        },
    ) && let Some(p) = resolve_val(scope, status.into())
    {
        rv.set(p.into());
    }
}

fn ps_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<PermissionStatusState, _>(
        scope,
        args.this().into(),
        InterfaceId::PermissionStatus,
        |st| st.name.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn ps_get_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let secure = read_is_secure_context(scope);
    let val = WebIdlStore::with_state::<PermissionStatusState, _>(
        scope,
        args.this().into(),
        InterfaceId::PermissionStatus,
        |st| {
            if !secure && st.sc_gated {
                "denied"
            } else {
                st.default_state
            }
        },
    )
    .unwrap_or("prompt");
    if let Some(s) = v8_str(scope, val) {
        rv.set(s.into());
    }
}

event_handler_cbs!(ps_get_onchange, ps_set_onchange, PRIV_PERM_ONCHANGE);

// ---------------------------------------------------------------------------
// Geolocation* (463..=466)
// ---------------------------------------------------------------------------

struct GeolocationState {
    next_watch_id: RefCell<i32>,
}
struct GeoPositionState {
    timestamp: f64,
}
struct GeoCoordsState {
    latitude: f64,
    longitude: f64,
    altitude: Option<f64>,
    accuracy: f64,
    altitude_accuracy: Option<f64>,
    heading: Option<f64>,
    speed: Option<f64>,
}
struct GeoErrorState {
    code: u32,
    message: String,
}

pub(super) fn new_geolocation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::Geolocation,
        GeolocationState {
            next_watch_id: RefCell::new(1),
        },
    )
}

fn enqueue_geo_denied(scope: &mut v8::PinScope, err_cb_val: v8::Local<v8::Value>) {
    let Ok(err_cb) = v8::Local::<v8::Function>::try_from(err_cb_val) else {
        return;
    };
    let Some(geo_err) = WebIdlStore::new_instance(
        scope,
        InterfaceId::GeolocationPositionError,
        GeoErrorState {
            code: 1,
            message: "User denied Geolocation".to_string(),
        },
    ) else {
        return;
    };
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let _ = resolver.resolve(scope, geo_err.into());
    let _ = resolver.get_promise(scope).then(scope, err_cb);
}

fn geo_get_current_position<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 || !args.get(0).is_function() {
        throw_type_error(
            scope,
            "Failed to execute 'getCurrentPosition' on 'Geolocation': parameter 1 is not of type 'PositionCallback'.",
        );
        return;
    }
    if args.length() >= 2 && !args.get(1).is_null_or_undefined() {
        enqueue_geo_denied(scope, args.get(1));
    }
}

fn geo_watch_position<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 || !args.get(0).is_function() {
        throw_type_error(
            scope,
            "Failed to execute 'watchPosition' on 'Geolocation': parameter 1 is not of type 'PositionCallback'.",
        );
        return;
    }
    let id = WebIdlStore::with_state::<GeolocationState, _>(
        scope,
        args.this().into(),
        InterfaceId::Geolocation,
        |st| {
            let mut n = st.next_watch_id.borrow_mut();
            let cur = *n;
            *n = cur.wrapping_add(1).max(1);
            cur
        },
    )
    .unwrap_or(1);
    if args.length() >= 2 && !args.get(1).is_null_or_undefined() {
        enqueue_geo_denied(scope, args.get(1));
    }
    rv.set_int32(id);
}

fn geo_clear_watch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'clearWatch' on 'Geolocation': 1 argument required.",
        );
    }
}

fn gp_get_coords<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(c) = get_private(scope, args.this(), PRIV_GEO_COORDS) {
        rv.set(c);
    } else {
        rv.set_null();
    }
}

fn gp_get_timestamp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ts = WebIdlStore::with_state::<GeoPositionState, _>(
        scope,
        args.this().into(),
        InterfaceId::GeolocationPosition,
        |st| st.timestamp,
    )
    .unwrap_or(0.0);
    rv.set_double(ts);
}

fn gp_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let out = v8::Object::new(scope);
    if let (Some(k), Some(c)) = (
        v8_str(scope, "coords"),
        get_private(scope, args.this(), PRIV_GEO_COORDS),
    ) {
        let _ = out.set(scope, k.into(), c);
    }
    let ts = WebIdlStore::with_state::<GeoPositionState, _>(
        scope,
        args.this().into(),
        InterfaceId::GeolocationPosition,
        |st| st.timestamp,
    )
    .unwrap_or(0.0);
    if let Some(k) = v8_str(scope, "timestamp") {
        let v = v8::Number::new(scope, ts);
        let _ = out.set(scope, k.into(), v.into());
    }
    rv.set(out.into());
}

fn gc_f64<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    p: fn(&GeoCoordsState) -> f64,
) {
    rv.set_double(
        WebIdlStore::with_state::<GeoCoordsState, _>(
            s,
            a.this().into(),
            InterfaceId::GeolocationCoordinates,
            p,
        )
        .unwrap_or(0.0),
    );
}
fn gc_opt<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    p: fn(&GeoCoordsState) -> Option<f64>,
) {
    match WebIdlStore::with_state::<GeoCoordsState, _>(
        s,
        a.this().into(),
        InterfaceId::GeolocationCoordinates,
        p,
    )
    .flatten()
    {
        Some(n) => rv.set_double(n),
        None => rv.set_null(),
    }
}
fn gc_lat<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    gc_f64(s, &a, rv, |c| c.latitude);
}
fn gc_lon<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    gc_f64(s, &a, rv, |c| c.longitude);
}
fn gc_alt<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    gc_opt(s, &a, rv, |c| c.altitude);
}
fn gc_acc<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    gc_f64(s, &a, rv, |c| c.accuracy);
}
fn gc_alt_acc<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    gc_opt(s, &a, rv, |c| c.altitude_accuracy);
}
fn gc_heading<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    gc_opt(s, &a, rv, |c| c.heading);
}
fn gc_speed<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    gc_opt(s, &a, rv, |c| c.speed);
}

fn gc_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let d = WebIdlStore::with_state::<GeoCoordsState, _>(
        scope,
        args.this().into(),
        InterfaceId::GeolocationCoordinates,
        |c| {
            (
                c.latitude,
                c.longitude,
                c.altitude,
                c.accuracy,
                c.altitude_accuracy,
                c.heading,
                c.speed,
            )
        },
    )
    .unwrap_or((0.0, 0.0, None, 0.0, None, None, None));
    let out = v8::Object::new(scope);
    for (k, v) in [
        ("latitude", Some(d.0)),
        ("longitude", Some(d.1)),
        ("altitude", d.2),
        ("accuracy", Some(d.3)),
        ("altitudeAccuracy", d.4),
        ("heading", d.5),
        ("speed", d.6),
    ] {
        if let Some(ks) = v8_str(scope, k) {
            let val: v8::Local<v8::Value> = match v {
                Some(n) => v8::Number::new(scope, n).into(),
                None => v8::null(scope).into(),
            };
            let _ = out.set(scope, ks.into(), val);
        }
    }
    rv.set(out.into());
}

fn ge_get_code<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let code = WebIdlStore::with_state::<GeoErrorState, _>(
        scope,
        args.this().into(),
        InterfaceId::GeolocationPositionError,
        |st| st.code,
    )
    .unwrap_or(1);
    rv.set_uint32(code);
}

fn ge_get_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let msg = WebIdlStore::with_state::<GeoErrorState, _>(
        scope,
        args.this().into(),
        InterfaceId::GeolocationPositionError,
        |st| st.message.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &msg) {
        rv.set(s.into());
    }
}

pub(super) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Permissions)
        .method_unchecked("query", perm_query, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::PermissionStatus)
        .inherit(InterfaceId::EventTarget)
        .getter("name", ps_get_name)
        .getter("state", ps_get_state)
        .getter_setter("onchange", ps_get_onchange, ps_set_onchange)
        .finish();

    if is_worker {
        return;
    }

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Geolocation)
        .method("getCurrentPosition", geo_get_current_position, 1)
        .method("watchPosition", geo_watch_position, 1)
        .method("clearWatch", geo_clear_watch, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GeolocationPosition)
        .getter("coords", gp_get_coords)
        .getter("timestamp", gp_get_timestamp)
        .method("toJSON", gp_to_json, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GeolocationCoordinates)
        .getter("latitude", gc_lat)
        .getter("longitude", gc_lon)
        .getter("altitude", gc_alt)
        .getter("accuracy", gc_acc)
        .getter("altitudeAccuracy", gc_alt_acc)
        .getter("heading", gc_heading)
        .getter("speed", gc_speed)
        .method("toJSON", gc_to_json, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::GeolocationPositionError)
        .constant_u32("PERMISSION_DENIED", 1)
        .constant_u32("POSITION_UNAVAILABLE", 2)
        .constant_u32("TIMEOUT", 3)
        .getter("code", ge_get_code)
        .getter("message", ge_get_message)
        .finish();
}
