//! Native V8 implementations of `Clipboard` (`467`), `BatteryManager` (`468`),
//! `NetworkInformation` (`469`), `UserActivation` (`470`), and EME
//! `MediaKeySystemAccess` (`498`), `MediaKeys` (`499`), and `MediaKeySession`
//! (`500`).

use super::shared::{
    event_handler_cbs, reject_type_error, resolve_undef, resolve_val, with_profile,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, make_rejected_promise, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use rand::RngExt as _;
use std::cell::RefCell;

const PRIV_CLIP_ONCHANGE: &str = "__bo_clip_onchange__";
const PRIV_BAT_ONCHARGING: &str = "__bo_bat_oncharging__";
const PRIV_BAT_ONCTIME: &str = "__bo_bat_onctime__";
const PRIV_BAT_ONDTIME: &str = "__bo_bat_ondtime__";
const PRIV_BAT_ONLEVEL: &str = "__bo_bat_onlevel__";
const PRIV_NET_ONCHANGE: &str = "__bo_net_onchange__";
const PRIV_MKSA_CONFIG: &str = "__bo_mksa_cfg__";
const PRIV_MKS_CLOSED: &str = "__bo_mks_closed__";
const PRIV_MKS_KEY_STATUSES: &str = "__bo_mks_key_statuses__";
const PRIV_MKS_ONKEYSTATUS: &str = "__bo_mks_onkeystatus__";
const PRIV_MKS_ONMSG: &str = "__bo_mks_onmsg__";

// ---------------------------------------------------------------------------
// Clipboard (467)
// ---------------------------------------------------------------------------

struct ClipboardState {
    text: RefCell<String>,
}

pub(super) fn new_clipboard<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::Clipboard,
        ClipboardState {
            text: RefCell::new(String::new()),
        },
    )
}

fn clip_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Clipboard) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let arr = v8::Array::new(scope, 0);
    if let Some(p) = resolve_val(scope, arr.into()) {
        rv.set(p.into());
    }
}

fn clip_read_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Clipboard) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let text = WebIdlStore::with_state::<ClipboardState, _>(
        scope,
        args.this().into(),
        InterfaceId::Clipboard,
        |st| st.text.borrow().clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &text)
        && let Some(p) = resolve_val(scope, s.into())
    {
        rv.set(p.into());
    }
}

fn clip_write<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Clipboard) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        if let Some(p) = reject_type_error(
            scope,
            "Failed to execute 'write' on 'Clipboard': 1 argument required.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = resolve_undef(scope) {
        rv.set(p.into());
    }
}

fn clip_write_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Clipboard) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        if let Some(p) = reject_type_error(
            scope,
            "Failed to execute 'writeText' on 'Clipboard': 1 argument required.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let text = {
        v8::tc_scope!(let tc, scope);
        let s = to_rust_string(tc, args.get(0));
        if tc.has_caught() {
            if let Some(exc) = tc.exception()
                && let Some(p) = make_rejected_promise(tc, exc)
            {
                rv.set(p.into());
            }
            return;
        }
        s.unwrap_or_default()
    };
    WebIdlStore::with_state::<ClipboardState, _>(
        scope,
        args.this().into(),
        InterfaceId::Clipboard,
        |st| {
            *st.text.borrow_mut() = text;
        },
    );
    if let Some(p) = resolve_undef(scope) {
        rv.set(p.into());
    }
}

event_handler_cbs!(clip_get_onchange, clip_set_onchange, PRIV_CLIP_ONCHANGE);

// ---------------------------------------------------------------------------
// BatteryManager (468) — per-session randomized non-headless stats
// ---------------------------------------------------------------------------

struct BatteryState {
    charging: bool,
    charging_time: f64,
    discharging_time: f64,
    level: f64,
}

pub(super) fn new_battery_manager<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let mut rng = rand::rng();
    let charging = rng.random_bool(0.30);
    let level = f64::from(rng.random_range(20u32..=95u32)) / 100.0;
    let charging_time = if charging {
        f64::from(rng.random_range(1800u32..=9000u32))
    } else {
        f64::INFINITY
    };
    let discharging_time = if charging {
        f64::INFINITY
    } else {
        f64::from(rng.random_range(3600u32..=25200u32))
    };
    WebIdlStore::new_instance(
        scope,
        InterfaceId::BatteryManager,
        BatteryState {
            charging,
            charging_time,
            discharging_time,
            level,
        },
    )
}

fn bat_get_charging<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(
        WebIdlStore::with_state::<BatteryState, _>(
            scope,
            args.this().into(),
            InterfaceId::BatteryManager,
            |st| st.charging,
        )
        .unwrap_or(false),
    );
}
fn bat_get_charging_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(
        WebIdlStore::with_state::<BatteryState, _>(
            scope,
            args.this().into(),
            InterfaceId::BatteryManager,
            |st| st.charging_time,
        )
        .unwrap_or(f64::INFINITY),
    );
}
fn bat_get_discharging_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(
        WebIdlStore::with_state::<BatteryState, _>(
            scope,
            args.this().into(),
            InterfaceId::BatteryManager,
            |st| st.discharging_time,
        )
        .unwrap_or(10800.0),
    );
}
fn bat_get_level<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(
        WebIdlStore::with_state::<BatteryState, _>(
            scope,
            args.this().into(),
            InterfaceId::BatteryManager,
            |st| st.level,
        )
        .unwrap_or(0.72),
    );
}

event_handler_cbs!(bat_get_oncharging, bat_set_oncharging, PRIV_BAT_ONCHARGING);
event_handler_cbs!(bat_get_onctime, bat_set_onctime, PRIV_BAT_ONCTIME);
event_handler_cbs!(bat_get_ondtime, bat_set_ondtime, PRIV_BAT_ONDTIME);
event_handler_cbs!(bat_get_onlevel, bat_set_onlevel, PRIV_BAT_ONLEVEL);

// ---------------------------------------------------------------------------
// NetworkInformation (469) & UserActivation (470)
// ---------------------------------------------------------------------------

struct NetworkInfoState;
struct UserActivationState;

pub(super) fn new_network_information<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::NetworkInformation, NetworkInfoState)
}

pub(super) fn new_user_activation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::UserActivation, UserActivationState)
}

fn net_get_effective_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let et = with_profile(scope, |opt| {
        opt.filter(|p| !p.connection_effective_type.is_empty())
            .map(|p| p.connection_effective_type.clone())
            .unwrap_or_else(|| "4g".to_string())
    });
    if let Some(s) = v8_str(scope, &et) {
        rv.set(s.into());
    }
}

fn net_get_rtt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let raw = with_profile(scope, |opt| opt.map(|p| p.connection_rtt).unwrap_or(50));
    rv.set_uint32(((f64::from(raw) / 25.0).round() * 25.0) as u32);
}

fn net_get_downlink<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let raw = with_profile(scope, |opt| {
        opt.map(|p| p.connection_downlink).unwrap_or(10.0)
    });
    rv.set_double((raw * 40.0).round() / 40.0);
}

fn ua_get_has_been_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(crate::js_runtime::internal_state::has_been_user_active(
        scope,
    ));
}

fn ua_get_is_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(crate::js_runtime::internal_state::is_user_activation_active(scope));
}

fn false_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

event_handler_cbs!(net_get_onchange, net_set_onchange, PRIV_NET_ONCHANGE);

// ---------------------------------------------------------------------------
// EME: MediaKeySystemAccess (498), MediaKeys (499), MediaKeySession (500)
// ---------------------------------------------------------------------------

struct MediaKeySystemAccessState {
    key_system: String,
}
struct MediaKeysState;
struct MediaKeySessionState;

pub(super) fn new_media_key_system_access<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    key_system: String,
    first_config: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::MediaKeySystemAccess,
        MediaKeySystemAccessState { key_system },
    )?;
    let cfg = first_config.unwrap_or_else(|| v8::Object::new(scope));
    set_private(scope, obj, PRIV_MKSA_CONFIG, cfg.into());
    Some(obj)
}

fn mksa_get_key_system<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ks = WebIdlStore::with_state::<MediaKeySystemAccessState, _>(
        scope,
        args.this().into(),
        InterfaceId::MediaKeySystemAccess,
        |st| st.key_system.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &ks) {
        rv.set(s.into());
    }
}

fn mksa_get_configuration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let out = v8::Object::new(scope);
    if let Some(cfg_val) = get_private(scope, args.this(), PRIV_MKSA_CONFIG)
        && let Ok(cfg) = v8::Local::<v8::Object>::try_from(cfg_val)
    {
        let Some(names) = cfg.get_own_property_names(scope, v8::GetPropertyNamesArgs::default())
        else {
            return;
        };
        for i in 0..names.length() {
            let Some(k) = names.get_index(scope, i) else {
                return;
            };
            let Some(v) = cfg.get(scope, k) else {
                return;
            };
            if out.set(scope, k, v).is_none() {
                return;
            }
        }
    }
    rv.set(out.into());
}

fn mksa_create_media_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::MediaKeySystemAccess) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(mk) = WebIdlStore::new_instance(scope, InterfaceId::MediaKeys, MediaKeysState)
        && let Some(p) = resolve_val(scope, mk.into())
    {
        rv.set(p.into());
    }
}

fn mk_create_session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(sess) =
        WebIdlStore::new_instance(scope, InterfaceId::MediaKeySession, MediaKeySessionState)
    {
        if let Some(closed) = resolve_undef(scope) {
            set_private(scope, sess, PRIV_MKS_CLOSED, closed.into());
        }
        let ks_map = v8::Map::new(scope);
        set_private(scope, sess, PRIV_MKS_KEY_STATUSES, ks_map.into());
        rv.set(sess.into());
    }
}

fn mk_set_server_cert<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::MediaKeys) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let f = v8::Boolean::new(scope, false);
    if let Some(p) = resolve_val(scope, f.into()) {
        rv.set(p.into());
    }
}

fn mk_get_status_for_policy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::MediaKeys) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(s) = v8_str(scope, "usable")
        && let Some(p) = resolve_val(scope, s.into())
    {
        rv.set(p.into());
    }
}

fn mks_session_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}
fn mks_expiration<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(f64::NAN);
}
fn mks_closed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = get_private(scope, args.this(), PRIV_MKS_CLOSED) {
        rv.set(p);
    } else if let Some(p) = resolve_undef(scope) {
        set_private(scope, args.this(), PRIV_MKS_CLOSED, p.into());
        rv.set(p.into());
    }
}
fn mks_key_statuses<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(m) = get_private(scope, args.this(), PRIV_MKS_KEY_STATUSES) {
        rv.set(m);
    } else {
        let m = v8::Map::new(scope);
        set_private(scope, args.this(), PRIV_MKS_KEY_STATUSES, m.into());
        rv.set(m.into());
    }
}
fn mks_resolve_undef<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::MediaKeySession) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = resolve_undef(scope) {
        rv.set(p.into());
    }
}
fn mks_load<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::MediaKeySession) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let f = v8::Boolean::new(scope, false);
    if let Some(p) = resolve_val(scope, f.into()) {
        rv.set(p.into());
    }
}

event_handler_cbs!(mks_get_onks, mks_set_onks, PRIV_MKS_ONKEYSTATUS);
event_handler_cbs!(mks_get_onmsg, mks_set_onmsg, PRIV_MKS_ONMSG);

pub(super) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::NetworkInformation)
        .inherit(InterfaceId::EventTarget)
        .getter("effectiveType", net_get_effective_type)
        .getter("rtt", net_get_rtt)
        .getter("downlink", net_get_downlink)
        .getter("saveData", false_cb)
        .getter_setter("onchange", net_get_onchange, net_set_onchange)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::UserActivation)
        .getter("hasBeenActive", ua_get_has_been_active)
        .getter("isActive", ua_get_is_active)
        .finish();

    if is_worker {
        return;
    }

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Clipboard)
        .inherit(InterfaceId::EventTarget)
        .method_unchecked("read", clip_read, 0)
        .method_unchecked("readText", clip_read_text, 0)
        .method_unchecked("write", clip_write, 1)
        .method_unchecked("writeText", clip_write_text, 1)
        .getter_setter("onclipboardchange", clip_get_onchange, clip_set_onchange)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::BatteryManager)
        .inherit(InterfaceId::EventTarget)
        .getter("charging", bat_get_charging)
        .getter("chargingTime", bat_get_charging_time)
        .getter("dischargingTime", bat_get_discharging_time)
        .getter("level", bat_get_level)
        .getter_setter("onchargingchange", bat_get_oncharging, bat_set_oncharging)
        .getter_setter("onchargingtimechange", bat_get_onctime, bat_set_onctime)
        .getter_setter("ondischargingtimechange", bat_get_ondtime, bat_set_ondtime)
        .getter_setter("onlevelchange", bat_get_onlevel, bat_set_onlevel)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaKeySystemAccess)
        .getter("keySystem", mksa_get_key_system)
        .method("getConfiguration", mksa_get_configuration, 0)
        .method_unchecked("createMediaKeys", mksa_create_media_keys, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaKeys)
        .method("createSession", mk_create_session, 0)
        .method_unchecked("setServerCertificate", mk_set_server_cert, 1)
        .method_unchecked("getStatusForPolicy", mk_get_status_for_policy, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaKeySession)
        .inherit(InterfaceId::EventTarget)
        .getter("sessionId", mks_session_id)
        .getter("expiration", mks_expiration)
        .getter("closed", mks_closed)
        .getter("keyStatuses", mks_key_statuses)
        .getter_setter("onkeystatuseschange", mks_get_onks, mks_set_onks)
        .getter_setter("onmessage", mks_get_onmsg, mks_set_onmsg)
        .method_unchecked("close", mks_resolve_undef, 0)
        .method_unchecked("generateRequest", mks_resolve_undef, 2)
        .method_unchecked("load", mks_load, 1)
        .method_unchecked("remove", mks_resolve_undef, 0)
        .method_unchecked("update", mks_resolve_undef, 1)
        .finish();
}
