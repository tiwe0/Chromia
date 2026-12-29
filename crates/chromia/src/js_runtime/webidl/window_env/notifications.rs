//! Native V8 `Notification` (`443`), `IdleDetector` (`444`), and
//! `EyeDropper` (`445`).

use super::{
    get_handler_slot, make_rejected_dom_error, make_resolved, read_stealth_flags, set_handler_slot,
};
use crate::js_runtime::webidl::builder::{
    get_private, require_construct_call, set_private, throw_type_error, to_rust_string,
    try_get_opt_bool, try_get_opt_string, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_NOTIF_DATA: &str = "__chromia_notif_data__";
const PRIV_NOTIF_ACTIONS: &str = "__chromia_notif_actions__";
const PRIV_ON_CLICK: &str = "__chromia_on_click__";
const PRIV_ON_ERROR: &str = "__chromia_on_error__";
const PRIV_ON_CLOSE: &str = "__chromia_on_close__";
const PRIV_ON_SHOW: &str = "__chromia_on_show__";
const PRIV_ON_CHANGE: &str = "__chromia_on_change__";

struct EmptyState;

struct NotificationState {
    title: String,
    dir: String,
    lang: String,
    body: String,
    tag: String,
    icon: String,
    image: String,
    badge: String,
    silent: Option<bool>,
    require_interaction: bool,
    renotify: bool,
    timestamp: f64,
}

fn now_unix_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(1_700_000_000_000.0)
}

fn noop_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn null_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn notif_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Notification") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'Notification': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(title) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let opts = if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(o) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to construct 'Notification': parameter 2 is not of type 'NotificationOptions'.",
            );
            return;
        };
        Some(o)
    } else {
        None
    };
    let str_opt = |sc: &mut v8::PinScope, k: &str, dflt: &str| -> Result<String, ()> {
        match opts {
            Some(o) => Ok(try_get_opt_string(sc, o, k)?.unwrap_or_else(|| dflt.to_string())),
            None => Ok(dflt.to_string()),
        }
    };
    let Ok(dir) = str_opt(scope, "dir", "auto") else {
        return;
    };
    let Ok(lang) = str_opt(scope, "lang", "") else {
        return;
    };
    let Ok(body) = str_opt(scope, "body", "") else {
        return;
    };
    let Ok(tag) = str_opt(scope, "tag", "") else {
        return;
    };
    let Ok(icon) = str_opt(scope, "icon", "") else {
        return;
    };
    let Ok(image) = str_opt(scope, "image", "") else {
        return;
    };
    let Ok(badge) = str_opt(scope, "badge", "") else {
        return;
    };
    let silent = match opts {
        Some(o) => match try_get_prop(scope, o, "silent") {
            Ok(v) if !v.is_undefined() && !v.is_null() => Some(v.boolean_value(scope)),
            Ok(_) => None,
            Err(()) => return,
        },
        None => None,
    };
    let require_interaction = match opts {
        Some(o) => match try_get_opt_bool(scope, o, "requireInteraction") {
            Ok(b) => b.unwrap_or(false),
            Err(()) => return,
        },
        None => false,
    };
    let renotify = match opts {
        Some(o) => match try_get_opt_bool(scope, o, "renotify") {
            Ok(b) => b.unwrap_or(false),
            Err(()) => return,
        },
        None => false,
    };
    let data = match opts {
        Some(o) => match try_get_prop(scope, o, "data") {
            Ok(v) if !v.is_undefined() => v,
            Ok(_) => v8::null(scope).into(),
            Err(()) => return,
        },
        None => v8::null(scope).into(),
    };
    let actions = match opts {
        Some(o) => match try_get_prop(scope, o, "actions") {
            Ok(v) if v.is_array() => v,
            Ok(_) => v8::Array::new(scope, 0).into(),
            Err(()) => return,
        },
        None => v8::Array::new(scope, 0).into(),
    };
    let state = NotificationState {
        title,
        dir,
        lang,
        body,
        tag,
        icon,
        image,
        badge,
        silent,
        require_interaction,
        renotify,
        timestamp: now_unix_ms(),
    };
    let this = args.this();
    set_private(scope, this, PRIV_NOTIF_DATA, data);
    set_private(scope, this, PRIV_NOTIF_ACTIONS, actions);
    WebIdlStore::wrap(scope, this, InterfaceId::Notification, state);
}

macro_rules! notif_str_getter {
    ($fn_name:ident, $field:ident) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let s = WebIdlStore::with_state::<NotificationState, _>(
                scope,
                args.this().into(),
                InterfaceId::Notification,
                |st| st.$field.clone(),
            )
            .unwrap_or_default();
            if let Some(v) = v8_str(scope, &s) {
                rv.set(v.into());
            }
        }
    };
}

notif_str_getter!(notif_title_get, title);
notif_str_getter!(notif_dir_get, dir);
notif_str_getter!(notif_lang_get, lang);
notif_str_getter!(notif_body_get, body);
notif_str_getter!(notif_tag_get, tag);
notif_str_getter!(notif_icon_get, icon);
notif_str_getter!(notif_image_get, image);
notif_str_getter!(notif_badge_get, badge);

fn notif_silent_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match WebIdlStore::with_state::<NotificationState, _>(
        scope,
        args.this().into(),
        InterfaceId::Notification,
        |st| st.silent,
    )
    .flatten()
    {
        Some(b) => rv.set_bool(b),
        None => rv.set_null(),
    }
}

fn notif_req_int_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(
        WebIdlStore::with_state::<NotificationState, _>(
            s,
            a.this().into(),
            InterfaceId::Notification,
            |st| st.require_interaction,
        )
        .unwrap_or(false),
    );
}

fn notif_renotify_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(
        WebIdlStore::with_state::<NotificationState, _>(
            s,
            a.this().into(),
            InterfaceId::Notification,
            |st| st.renotify,
        )
        .unwrap_or(false),
    );
}

fn notif_timestamp_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(
        WebIdlStore::with_state::<NotificationState, _>(
            s,
            a.this().into(),
            InterfaceId::Notification,
            |st| st.timestamp,
        )
        .unwrap_or(0.0),
    );
}

fn notif_data_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(s, a.this(), PRIV_NOTIF_DATA)
            .filter(|v| !v.is_undefined())
            .unwrap_or_else(|| v8::null(s).into()),
    );
}

fn notif_actions_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(s, a.this(), PRIV_NOTIF_ACTIONS)
            .filter(|v| !v.is_undefined())
            .unwrap_or_else(|| v8::Array::new(s, 0).into()),
    );
}

fn notif_vibrate_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Array::new(s, 0).into());
}

fn notif_permission_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = if read_stealth_flags(scope).is_secure {
        "default"
    } else {
        "denied"
    };
    if let Some(s) = v8_str(scope, val) {
        rv.set(s.into());
    }
}

fn notif_max_actions_get<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(2);
}

fn notif_request_perm_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let perm = if read_stealth_flags(scope).is_secure {
        "default"
    } else {
        "denied"
    };
    let Some(res) = v8_str(scope, perm) else {
        return;
    };
    if let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) {
        fn invoke<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            if let Ok(pair) = v8::Local::<v8::Array>::try_from(args.data()) {
                if let (Some(f), Some(arg)) = (
                    pair.get_index(scope, 0)
                        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok()),
                    pair.get_index(scope, 1),
                ) {
                    let u = v8::undefined(scope);
                    v8::tc_scope!(let tc, scope);
                    let _ = f.call(tc, u.into(), &[arg]);
                }
            }
        }
        let pair = v8::Array::new_with_elements(scope, &[cb.into(), res.into()]);
        if let Some(task) = v8::Function::builder(invoke)
            .length(0)
            .data(pair.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            scope.enqueue_microtask(task);
        }
    }
    if let Some(p) = make_resolved(scope, res.into()) {
        rv.set(p.into());
    }
}

macro_rules! handler_pair {
    ($get:ident, $set:ident, $slot:expr) => {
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

handler_pair!(onclick_get, onclick_set, PRIV_ON_CLICK);
handler_pair!(onerror_get, onerror_set, PRIV_ON_ERROR);
handler_pair!(onclose_get, onclose_set, PRIV_ON_CLOSE);
handler_pair!(onshow_get, onshow_set, PRIV_ON_SHOW);
handler_pair!(onchange_get, onchange_set, PRIV_ON_CHANGE);

fn idle_detector_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "IdleDetector") {
        return;
    }
    WebIdlStore::wrap(scope, args.this(), InterfaceId::IdleDetector, EmptyState);
}

fn idle_start_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = make_rejected_dom_error(scope, "Not allowed", "NotAllowedError") {
        rv.set(p.into());
    }
}

fn idle_req_perm_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "default") {
        if let Some(p) = make_resolved(scope, s.into()) {
            rv.set(p.into());
        }
    }
}

fn eyedropper_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "EyeDropper") {
        return;
    }
    WebIdlStore::wrap(scope, args.this(), InterfaceId::EyeDropper, EmptyState);
}

fn eyedropper_open_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = make_rejected_dom_error(scope, "The user canceled the selection", "AbortError")
    {
        rv.set(p.into());
    }
}

pub(super) fn install_templates(scope: &mut v8::PinScope, is_worker: bool) {
    InterfaceBuilder::new(scope, InterfaceId::Notification, notif_ctor, 1)
        .inherit(InterfaceId::EventTarget)
        .getter("title", notif_title_get)
        .getter("dir", notif_dir_get)
        .getter("lang", notif_lang_get)
        .getter("body", notif_body_get)
        .getter("tag", notif_tag_get)
        .getter("icon", notif_icon_get)
        .getter("image", notif_image_get)
        .getter("badge", notif_badge_get)
        .getter("silent", notif_silent_get)
        .getter("requireInteraction", notif_req_int_get)
        .getter("renotify", notif_renotify_get)
        .getter("timestamp", notif_timestamp_get)
        .getter("data", notif_data_get)
        .getter("actions", notif_actions_get)
        .getter("vibrate", notif_vibrate_get)
        .getter_setter("onclick", onclick_get, onclick_set)
        .getter_setter("onerror", onerror_get, onerror_set)
        .getter_setter("onclose", onclose_get, onclose_set)
        .getter_setter("onshow", onshow_get, onshow_set)
        .method("close", noop_cb, 0)
        .static_getter("permission", notif_permission_get)
        .static_getter("maxActions", notif_max_actions_get)
        .static_method("requestPermission", notif_request_perm_cb, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::IdleDetector, idle_detector_ctor, 0)
        .inherit(InterfaceId::EventTarget)
        .getter("userState", null_cb)
        .getter("screenState", null_cb)
        .getter_setter("onchange", onchange_get, onchange_set)
        .method("start", idle_start_cb, 0)
        .method("abort", noop_cb, 0)
        .static_method("requestPermission", idle_req_perm_cb, 0)
        .finish();

    if !is_worker {
        InterfaceBuilder::new(scope, InterfaceId::EyeDropper, eyedropper_ctor, 0)
            .method("open", eyedropper_open_cb, 0)
            .finish();
    }
}
