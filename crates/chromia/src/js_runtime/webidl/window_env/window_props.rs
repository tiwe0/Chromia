//! Window own properties, self-references, metrics, scroll (`scroll !== scrollTo`),
//! dialogs, `postMessage`, `window.chrome` (Desktop Chrome only), and
//! profile-gated globals (`mozInnerScreen*`, MobileIOS `orientation`/`ontouchstart`,
//! macOS `ApplePaySession`).

use super::payments::install_apple_pay_session;
use super::window_proxy;
use super::{
    PRIV_WIN_FRAME_ELEMENT, PRIV_WIN_NAME, PRIV_WIN_PARENT, PRIV_WIN_STATUS, PRIV_WIN_TOP,
    StealthFlags, define_global_accessor, define_global_fn, define_global_getter, get_scroll_xy,
    read_profile_f64, read_profile_i32, read_stealth_flags, set_method, set_scroll_xy,
};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, to_rust_string, try_get_prop, v8_str,
};
use crate::js_runtime::webidl::clone_encoding::structured_clone_value;
use crate::js_runtime::webidl::events;
use deno_core::v8;

fn win_self_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(scope.get_current_context().global(scope).into());
}

fn win_top_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(top) = get_private(scope, global, PRIV_WIN_TOP).filter(|v| v.is_object()) {
        rv.set(top);
    } else {
        rv.set(global.into());
    }
}

fn win_parent_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(p) = get_private(scope, global, PRIV_WIN_PARENT).filter(|v| v.is_object()) {
        rv.set(p);
    } else {
        rv.set(global.into());
    }
}

fn win_frame_element_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(el) = get_private(scope, global, PRIV_WIN_FRAME_ELEMENT).filter(|v| v.is_object()) {
        rv.set(el);
    } else {
        rv.set_null();
    }
}

fn win_noop<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn win_null<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn win_false<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

fn win_true<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(true);
}

fn win_zero<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(0);
}

fn win_moz_inner_y<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(74);
}

fn win_is_secure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(read_stealth_flags(scope).is_secure);
}

fn win_coi<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(read_stealth_flags(scope).cross_origin_isolated);
}

fn win_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    let out = get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|l| get_prop(scope, l, "origin"))
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_else(|| "null".to_string());
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

fn win_client_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(nav) = get_prop(scope, global, "navigator").filter(|v| !v.is_undefined()) {
        rv.set(nav);
    } else if let Some(nav) =
        crate::js_runtime::webidl::navigator::get_or_create_navigator(scope, false)
    {
        rv.set(nav.into());
    }
}

fn win_str_slot_get<'s>(scope: &mut v8::PinScope<'s, '_>, slot: &str, mut rv: v8::ReturnValue) {
    let global = scope.get_current_context().global(scope);
    if let Some(v) = get_private(scope, global, slot).filter(|v| v.is_string()) {
        rv.set(v);
    } else if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

fn win_str_slot_set(scope: &mut v8::PinScope, slot: &str, val: v8::Local<v8::Value>) {
    if let Some(s) = to_rust_string(scope, val).and_then(|v| v8_str(scope, &v)) {
        let global = scope.get_current_context().global(scope);
        set_private(scope, global, slot, s.into());
    }
}

fn win_name_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(v) = get_private(scope, global, PRIV_WIN_NAME).filter(|v| v.is_string()) {
        rv.set(v);
        return;
    }
    let name = window_proxy::current_tab_binding(scope)
        .and_then(|b| b.context.get_inbox(&b.tab_id))
        .map(|i| i.name())
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &name) {
        rv.set(s.into());
    }
}

fn win_name_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(val) = to_rust_string(scope, a.get(0)) else {
        return;
    };
    if let Some(s) = v8_str(scope, &val) {
        let global = scope.get_current_context().global(scope);
        set_private(scope, global, PRIV_WIN_NAME, s.into());
    }
    if let Some(binding) = window_proxy::current_tab_binding(scope) {
        binding.context.set_tab_name(&binding.tab_id, &val);
    }
}

fn win_status_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    win_str_slot_get(s, PRIV_WIN_STATUS, rv);
}
fn win_status_set<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    win_str_slot_set(s, PRIV_WIN_STATUS, a.get(0));
}

fn win_inner_width<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(read_profile_i32(s, |p| p.inner_width as i32, 1920));
}
fn win_inner_height<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(read_profile_i32(s, |p| p.inner_height as i32, 1080));
}
fn win_outer_width<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(read_profile_i32(s, |p| p.outer_width as i32, 1920));
}
fn win_outer_height<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(read_profile_i32(s, |p| p.outer_height as i32, 1080));
}
fn win_dpr<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(read_profile_f64(s, |p| p.device_pixel_ratio, 2.0));
}
fn win_scroll_x<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_scroll_xy(s).0);
}
fn win_scroll_y<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_scroll_xy(s).1);
}

fn parse_scroll_args(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
) -> Option<(Option<f64>, Option<f64>)> {
    if args.length() == 0 {
        return Some((None, None));
    }
    if args.length() == 1 && args.get(0).is_object() {
        let obj = v8::Local::<v8::Object>::try_from(args.get(0)).ok()?;
        let left_v = try_get_prop(scope, obj, "left").ok()?;
        let left = if left_v.is_undefined() {
            None
        } else {
            Some(left_v.number_value(scope)?)
        };
        let top_v = try_get_prop(scope, obj, "top").ok()?;
        let top = if top_v.is_undefined() {
            None
        } else {
            Some(top_v.number_value(scope)?)
        };
        Some((left, top))
    } else {
        let x = args.get(0).number_value(scope)?;
        let y = if args.length() >= 2 {
            args.get(1).number_value(scope)?
        } else {
            0.0
        };
        Some((Some(x), Some(y)))
    }
}

fn win_scroll_to_cb<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let (cx, cy) = get_scroll_xy(s);
    let Some((nx, ny)) = parse_scroll_args(s, &a) else {
        return;
    };
    set_scroll_xy(s, nx.unwrap_or(cx), ny.unwrap_or(cy));
}

/// Distinct function pointer for `window.scroll` so `window.scroll !== window.scrollTo`.
fn win_scroll_cb<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    win_scroll_to_cb(s, a, rv);
}

fn win_scroll_by_cb<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let (cx, cy) = get_scroll_xy(s);
    let Some((dx, dy)) = parse_scroll_args(s, &a) else {
        return;
    };
    set_scroll_xy(s, cx + dx.unwrap_or(0.0), cy + dy.unwrap_or(0.0));
}

fn win_prompt_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Some(v) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        if let Some(s) = v8_str(scope, &v) {
            rv.set(s.into());
            return;
        }
    }
    rv.set_null();
}

fn post_message_dispatch_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let data = arr
        .get_index(scope, 0)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let origin = arr.get_index(scope, 1).unwrap_or_else(|| {
        v8_str(scope, "")
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into())
    });
    let global = scope.get_current_context().global(scope);
    let ev = get_prop(scope, global, "MessageEvent")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .and_then(|ctor| {
            let init = v8::Object::new(scope);
            if let Some(k) = v8_str(scope, "data") {
                let _ = init.set(scope, k.into(), data);
            }
            if let Some(k) = v8_str(scope, "origin") {
                let _ = init.set(scope, k.into(), origin);
            }
            if let Some(k) = v8_str(scope, "source") {
                let _ = init.set(scope, k.into(), global.into());
            }
            let ty = v8_str(scope, "message")?;
            v8::tc_scope!(let tc, scope);
            ctor.new_instance(tc, &[ty.into(), init.into()])
        });
    if let Some(ev_obj) = ev {
        v8::tc_scope!(let tc, scope);
        let _ = events::dispatch_event_on(tc, global, ev_obj);
    }
}

fn win_post_message_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    if window_proxy::is_window_proxy(scope, args.this()) {
        window_proxy::wp_post_message(scope, args, rv);
        return;
    }
    let msg = args.get(0);
    let (target_origin, transfer_val) = if args.length() >= 2 && args.get(1).is_object() {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            return;
        };
        let Ok(to_v) = try_get_prop(scope, obj, "targetOrigin") else {
            return;
        };
        let to = if to_v.is_undefined() {
            None
        } else {
            let Some(s) = to_rust_string(scope, to_v) else {
                return;
            };
            Some(s)
        };
        let Ok(tr_v) = try_get_prop(scope, obj, "transfer") else {
            return;
        };
        let tr = if tr_v.is_undefined() {
            None
        } else {
            Some(tr_v)
        };
        (to, tr)
    } else {
        let to = if args.length() >= 2 && !args.get(1).is_undefined() {
            let Some(s) = to_rust_string(scope, args.get(1)) else {
                return;
            };
            Some(s)
        } else {
            None
        };
        let tr = if args.length() >= 3 && !args.get(2).is_undefined() {
            Some(args.get(2))
        } else {
            None
        };
        (to, tr)
    };
    let clone_opts = transfer_val.map(|tr| {
        let o = v8::Object::new(scope);
        if let Some(k) = v8_str(scope, "transfer") {
            let _ = o.set(scope, k.into(), tr);
        }
        o.into()
    });
    let Some(cloned) = structured_clone_value(scope, msg, clone_opts) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let own_origin = get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|l| get_prop(scope, l, "origin"))
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    if let Some(ref to) = target_origin
        && to != "*"
        && to != "/"
        && !own_origin.is_empty()
        && to != &own_origin
    {
        return;
    }
    let origin_str = v8_str(scope, &own_origin)
        .map(Into::into)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let payload = v8::Array::new_with_elements(scope, &[cloned, origin_str]);
    if let Some(cb) = v8::Function::builder(post_message_dispatch_cb)
        .length(0)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        && !crate::js_runtime::webidl::timers::schedule_macrotask(scope, cb)
    {
        scope.enqueue_microtask(cb);
    }
}

// ---------------------------------------------------------------------------
// `window.chrome` (Desktop & Android Chrome ONLY; absent on Firefox/MobileIOS)
// ---------------------------------------------------------------------------

fn now_unix_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(1_700_000_000_000.0)
}

fn set_num(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: f64) {
    if let Some(key) = v8_str(scope, k) {
        let num = v8::Number::new(scope, v);
        let _ = obj.set(scope, key.into(), num.into());
    }
}

fn set_str(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: &str) {
    if let (Some(key), Some(val)) = (v8_str(scope, k), v8_str(scope, v)) {
        let _ = obj.set(scope, key.into(), val.into());
    }
}

fn set_bool(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: bool) {
    if let Some(key) = v8_str(scope, k) {
        let val = v8::Boolean::new(scope, v);
        let _ = obj.set(scope, key.into(), val.into());
    }
}

fn chrome_csi_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let now = now_unix_ms();
    let obj = v8::Object::new(scope);
    set_num(scope, obj, "startE", now);
    set_num(scope, obj, "onloadT", now);
    set_num(scope, obj, "pageT", now);
    set_num(scope, obj, "tran", 15.0);
    rv.set(obj.into());
}

fn chrome_load_times_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    let is_http = get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|l| get_prop(scope, l, "protocol"))
        .and_then(|v| to_rust_string(scope, v))
        .is_some_and(|p| p.eq_ignore_ascii_case("http:") || p.eq_ignore_ascii_case("https:"));
    let now_s = now_unix_ms() / 1000.0;
    let proto = if is_http { "h2" } else { "" };
    let obj = v8::Object::new(scope);
    set_num(scope, obj, "commitLoadTime", now_s);
    set_str(scope, obj, "connectionInfo", proto);
    set_num(scope, obj, "finishDocumentLoadTime", now_s);
    set_num(scope, obj, "finishLoadTime", now_s);
    set_num(scope, obj, "firstPaintAfterLoadTime", 0.0);
    set_num(scope, obj, "firstPaintTime", now_s);
    set_str(scope, obj, "navigationType", "Other");
    set_str(scope, obj, "npnNegotiatedProtocol", proto);
    set_num(scope, obj, "requestTime", now_s);
    set_num(scope, obj, "startLoadTime", now_s);
    set_bool(scope, obj, "wasAlternateProtocolAvailable", is_http);
    set_bool(scope, obj, "wasFetchedViaSpdy", is_http);
    set_bool(scope, obj, "wasNpnNegotiated", is_http);
    rv.set(obj.into());
}

fn chrome_running_state_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "cannot_run") {
        rv.set(s.into());
    }
}

fn chrome_install_state_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        return;
    };
    fn invoke<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: v8::FunctionCallbackArguments<'s>,
        _rv: v8::ReturnValue,
    ) {
        if let (Ok(f), Some(arg)) = (
            v8::Local::<v8::Function>::try_from(args.data()),
            v8_str(scope, "not_installed"),
        ) {
            let u = v8::undefined(scope);
            v8::tc_scope!(let tc, scope);
            let _ = f.call(tc, u.into(), &[arg.into()]);
        }
    }
    if let Some(task) = v8::Function::builder(invoke)
        .length(0)
        .data(cb.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        scope.enqueue_microtask(task);
    }
}

fn install_chrome_object(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let chrome = v8::Object::new(scope);
    let app = v8::Object::new(scope);
    set_bool(scope, app, "isInstalled", false);

    let install_state = v8::Object::new(scope);
    set_str(scope, install_state, "DISABLED", "disabled");
    set_str(scope, install_state, "INSTALLED", "installed");
    set_str(scope, install_state, "NOT_INSTALLED", "not_installed");
    if let Some(k) = v8_str(scope, "InstallState") {
        let _ = app.set(scope, k.into(), install_state.into());
    }

    let running_state = v8::Object::new(scope);
    set_str(scope, running_state, "CANNOT_RUN", "cannot_run");
    set_str(scope, running_state, "READY_TO_RUN", "ready_to_run");
    set_str(scope, running_state, "RUNNING", "running");
    if let Some(k) = v8_str(scope, "RunningState") {
        let _ = app.set(scope, k.into(), running_state.into());
    }

    set_method(scope, app, "getDetails", 0, win_null);
    set_method(scope, app, "getIsInstalled", 0, win_false);
    set_method(scope, app, "installState", 1, chrome_install_state_cb);
    set_method(scope, app, "runningState", 0, chrome_running_state_cb);

    if let Some(k) = v8_str(scope, "app") {
        let _ = chrome.set(scope, k.into(), app.into());
    }
    set_method(scope, chrome, "csi", 0, chrome_csi_cb);
    set_method(scope, chrome, "loadTimes", 0, chrome_load_times_cb);

    if let Some(k) = v8_str(scope, "chrome") {
        let _ =
            global.define_own_property(scope, k.into(), chrome.into(), v8::PropertyAttribute::NONE);
    }
}

pub(super) fn install_window_context(scope: &mut v8::PinScope) {
    define_global_getter(scope, "window", win_self_get, false);
    define_global_getter(scope, "top", win_top_get, false);
    define_global_accessor(scope, "self", win_self_get, win_noop, true);
    define_global_accessor(scope, "frames", win_self_get, win_noop, true);
    define_global_accessor(scope, "parent", win_parent_get, win_noop, true);
    define_global_accessor(
        scope,
        "opener",
        window_proxy::win_opener_get,
        window_proxy::win_opener_set,
        true,
    );
    define_global_getter(scope, "frameElement", win_frame_element_get, true);
    define_global_getter(scope, "closed", window_proxy::win_closed_get, true);
    define_global_getter(scope, "credentialless", win_false, true);
    define_global_getter(scope, "originAgentCluster", win_false, true);
    define_global_getter(scope, "fence", win_null, true);
    define_global_getter(scope, "isSecureContext", win_is_secure, true);
    define_global_getter(scope, "crossOriginIsolated", win_coi, true);
    define_global_accessor(scope, "origin", win_origin, win_noop, true);
    define_global_accessor(scope, "clientInformation", win_client_info, win_noop, true);
    define_global_accessor(scope, "offscreenBuffering", win_true, win_noop, false);
    define_global_accessor(scope, "name", win_name_get, win_name_set, true);
    define_global_accessor(scope, "status", win_status_get, win_status_set, true);

    let global = scope.get_current_context().global(scope);
    if let Some(k) = v8_str(scope, "length")
        && global.has_own_property(scope, k.into()) != Some(true)
    {
        let z = v8::Integer::new(scope, 0);
        let _ = global.define_own_property(scope, k.into(), z.into(), v8::PropertyAttribute::NONE);
    }

    define_global_accessor(scope, "innerWidth", win_inner_width, win_noop, true);
    define_global_accessor(scope, "innerHeight", win_inner_height, win_noop, true);
    define_global_accessor(scope, "outerWidth", win_outer_width, win_noop, true);
    define_global_accessor(scope, "outerHeight", win_outer_height, win_noop, true);
    define_global_accessor(scope, "devicePixelRatio", win_dpr, win_noop, true);
    for prop in ["screenX", "screenY", "screenLeft", "screenTop"] {
        define_global_accessor(scope, prop, win_zero, win_noop, true);
    }
    define_global_accessor(scope, "scrollX", win_scroll_x, win_noop, true);
    define_global_accessor(scope, "scrollY", win_scroll_y, win_noop, true);
    define_global_accessor(scope, "pageXOffset", win_scroll_x, win_noop, true);
    define_global_accessor(scope, "pageYOffset", win_scroll_y, win_noop, true);

    define_global_fn(scope, "scrollTo", 0, win_scroll_to_cb);
    define_global_fn(scope, "scroll", 0, win_scroll_cb);
    define_global_fn(scope, "scrollBy", 0, win_scroll_by_cb);
    define_global_fn(scope, "open", 0, window_proxy::win_open_cb);
    define_global_fn(scope, "close", 0, window_proxy::win_close_cb);
    define_global_fn(scope, "focus", 0, window_proxy::win_focus_cb);
    define_global_fn(scope, "blur", 0, win_noop);
    define_global_fn(scope, "alert", 0, win_noop);
    define_global_fn(scope, "confirm", 0, win_true);
    define_global_fn(scope, "prompt", 0, win_prompt_cb);
    define_global_fn(scope, "print", 0, win_noop);
    define_global_fn(scope, "stop", 0, win_noop);
    define_global_fn(scope, "find", 0, win_false);
    define_global_fn(scope, "postMessage", 1, win_post_message_cb);
}

pub(super) fn apply_profile_globals(
    scope: &mut v8::PinScope,
    flags: StealthFlags,
    is_secure: bool,
) {
    let global = scope.get_current_context().global(scope);
    if !flags.is_ios && !flags.is_firefox {
        if get_prop(scope, global, "chrome").is_none_or(|v| v.is_undefined()) {
            install_chrome_object(scope);
        }
    } else if let Some(k) = v8_str(scope, "chrome") {
        let _ = global.delete(scope, k.into());
    }

    if flags.is_firefox {
        define_global_getter(scope, "mozInnerScreenX", win_zero, true);
        define_global_getter(scope, "mozInnerScreenY", win_moz_inner_y, true);
    } else {
        for name in ["mozInnerScreenX", "mozInnerScreenY"] {
            if let Some(k) = v8_str(scope, name) {
                let _ = global.delete(scope, k.into());
            }
        }
    }

    if flags.is_ios {
        define_global_getter(scope, "orientation", win_zero, true);
        if let Some(k) = v8_str(scope, "ontouchstart") {
            let null_v = v8::null(scope);
            let _ = global.define_own_property(
                scope,
                k.into(),
                null_v.into(),
                v8::PropertyAttribute::NONE,
            );
        }
    }

    if flags.is_macos && is_secure {
        install_apple_pay_session(scope);
    } else if let Some(k) = v8_str(scope, "ApplePaySession") {
        let _ = global.delete(scope, k.into());
    }
}
