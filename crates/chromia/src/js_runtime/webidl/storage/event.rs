//! Native V8 implementation of `StorageEvent` (WHATWG HTML §11.2.3).
//!
//! Inherits from native [`InterfaceId::Event`] and stores all JS-valued fields
//! (`key`, `oldValue`, `newValue`, `url`, `storageArea`) in `v8::Private` slots
//! on the wrapper object so cyclic references (`storageArea`) are traced and
//! reclaimed cleanly by V8 GC without Rust-held `v8::Global` roots.

use crate::js_runtime::webidl::builder::{
    get_private, get_prop, require_construct_call, set_private, throw_type_error, to_rust_string,
    v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::events::{
    current_timestamp, dispatch_event_on, parse_event_init, EventExtra, EventState,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_SE_KEY: &str = "__bo_se_key__";
const PRIV_SE_OLD_VALUE: &str = "__bo_se_old_value__";
const PRIV_SE_NEW_VALUE: &str = "__bo_se_new_value__";
const PRIV_SE_URL: &str = "__bo_se_url__";
const PRIV_SE_STORAGE_AREA: &str = "__bo_se_storage_area__";

/// Convert a nullable DOMString option (`null` or `undefined` -> JS `null`,
/// anything else -> `ToString(v)`). Preserves empty string `""` faithfully.
fn parse_nullable_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    if val.is_undefined() || val.is_null() {
        return Some(v8::null(scope).into());
    }
    let s = val.to_string(scope)?;
    Some(s.into())
}

/// Validate a nullable `Storage` reference (`null`/`undefined` or genuine
/// `Storage` instance).
fn parse_storage_area<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    err_ctx: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    if val.is_undefined() || val.is_null() {
        return Some(v8::null(scope).into());
    }
    if WebIdlStore::is_instance(scope, val, InterfaceId::Storage) {
        return Some(val);
    }
    throw_type_error(
        scope,
        &format!("{err_ctx}: Failed to convert value to 'Storage'."),
    );
    None
}

fn storage_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "StorageEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'StorageEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(event_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some((bubbles, cancelable, composed, dict)) = parse_event_init(scope, args.get(1)) else {
        return;
    };

    let (key_v, old_v, new_v, url_v, area_v) = if let Some(d) = dict {
        let Some(raw_key) = get_prop(scope, d, "key") else {
            return;
        };
        let Some(key_v) = parse_nullable_string(scope, raw_key) else {
            return;
        };
        let Some(raw_old) = get_prop(scope, d, "oldValue") else {
            return;
        };
        let Some(old_v) = parse_nullable_string(scope, raw_old) else {
            return;
        };
        let Some(raw_new) = get_prop(scope, d, "newValue") else {
            return;
        };
        let Some(new_v) = parse_nullable_string(scope, raw_new) else {
            return;
        };
        let Some(raw_url) = get_prop(scope, d, "url") else {
            return;
        };
        let url_v: v8::Local<v8::Value> = if !raw_url.is_undefined() {
            let Some(s) = raw_url.to_string(scope) else {
                return;
            };
            s.into()
        } else {
            match v8_str(scope, "") {
                Some(s) => s.into(),
                None => return,
            }
        };
        let Some(raw_area) = get_prop(scope, d, "storageArea") else {
            return;
        };
        let Some(area_v) = parse_storage_area(
            scope,
            raw_area,
            "Failed to construct 'StorageEvent': Failed to read the 'storageArea' property from 'StorageEventInit'",
        ) else {
            return;
        };
        (key_v, old_v, new_v, url_v, area_v)
    } else {
        let null_v: v8::Local<v8::Value> = v8::null(scope).into();
        let Some(empty) = v8_str(scope, "") else {
            return;
        };
        (null_v, null_v, null_v, empty.into(), null_v)
    };

    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        event_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::Base,
    )));
    let this = args.this();
    set_private(scope, this, PRIV_SE_KEY, key_v);
    set_private(scope, this, PRIV_SE_OLD_VALUE, old_v);
    set_private(scope, this, PRIV_SE_NEW_VALUE, new_v);
    set_private(scope, this, PRIV_SE_URL, url_v);
    set_private(scope, this, PRIV_SE_STORAGE_AREA, area_v);
    WebIdlStore::wrap(scope, this, InterfaceId::StorageEvent, state);
}

fn se_get_nullable_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
    slot: &str,
    mut rv: v8::ReturnValue,
) {
    let val = get_private(scope, this, slot)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn se_get_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    se_get_nullable_slot(scope, args.this(), PRIV_SE_KEY, rv);
}

fn se_get_old_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    se_get_nullable_slot(scope, args.this(), PRIV_SE_OLD_VALUE, rv);
}

fn se_get_new_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    se_get_nullable_slot(scope, args.this(), PRIV_SE_NEW_VALUE, rv);
}

fn se_get_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, args.this(), PRIV_SE_URL) {
        if !val.is_undefined() {
            rv.set(val);
            return;
        }
    }
    if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

fn se_get_storage_area<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    se_get_nullable_slot(scope, args.this(), PRIV_SE_STORAGE_AREA, rv);
}

fn se_init_storage_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'initStorageEvent' on 'StorageEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let bubbles = args.length() >= 2 && args.get(1).boolean_value(scope);
    let cancelable = args.length() >= 3 && args.get(2).boolean_value(scope);
    let Some(key_v) = (if args.length() >= 4 {
        parse_nullable_string(scope, args.get(3))
    } else {
        Some(v8::null(scope).into())
    }) else {
        return;
    };
    let Some(old_v) = (if args.length() >= 5 {
        parse_nullable_string(scope, args.get(4))
    } else {
        Some(v8::null(scope).into())
    }) else {
        return;
    };
    let Some(new_v) = (if args.length() >= 6 {
        parse_nullable_string(scope, args.get(5))
    } else {
        Some(v8::null(scope).into())
    }) else {
        return;
    };
    let url_v: v8::Local<v8::Value> = if args.length() >= 7 && !args.get(6).is_undefined() {
        let Some(s) = args.get(6).to_string(scope) else {
            return;
        };
        s.into()
    } else {
        let Some(s) = v8_str(scope, "") else {
            return;
        };
        s.into()
    };
    let Some(area_v) = (if args.length() >= 8 {
        parse_storage_area(
            scope,
            args.get(7),
            "Failed to execute 'initStorageEvent' on 'StorageEvent': parameter 8 is not of type 'Storage'",
        )
    } else {
        Some(v8::null(scope).into())
    }) else {
        return;
    };

    let mut updated = false;
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::StorageEvent)
    {
        let mut s = rc.borrow_mut();
        if !s.dispatching {
            s.event_type = ev_type;
            s.bubbles = bubbles;
            s.cancelable = cancelable;
            s.default_prevented = false;
            s.stop_propagation = false;
            s.stop_immediate_propagation = false;
            updated = true;
        }
    }
    if updated {
        let this = args.this();
        set_private(scope, this, PRIV_SE_KEY, key_v);
        set_private(scope, this, PRIV_SE_OLD_VALUE, old_v);
        set_private(scope, this, PRIV_SE_NEW_VALUE, new_v);
        set_private(scope, this, PRIV_SE_URL, url_v);
        set_private(scope, this, PRIV_SE_STORAGE_AREA, area_v);
    }
}

fn opt_str_to_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    opt: Option<&str>,
) -> v8::Local<'s, v8::Value> {
    match opt {
        Some(s) => v8_str(scope, s)
            .map(Into::into)
            .unwrap_or_else(|| v8::null(scope).into()),
        None => v8::null(scope).into(),
    }
}

/// Construct and dispatch a trusted native `StorageEvent("storage", ...)`
/// on `window` for cross-tab `localStorage` notifications (WHATWG HTML §11.2.3).
pub(crate) fn dispatch_storage_event(
    scope: &mut v8::PinScope,
    key: Option<&str>,
    old_value: Option<&str>,
    new_value: Option<&str>,
    url: &str,
    storage_area: Option<v8::Local<v8::Object>>,
) {
    let ts = current_timestamp(scope);
    let mut ev_state = EventState::new(
        "storage".to_string(),
        false,
        false,
        false,
        ts,
        EventExtra::Base,
    );
    ev_state.is_trusted = true;
    let state = Rc::new(RefCell::new(ev_state));
    let Some(ev_obj) = WebIdlStore::new_instance(scope, InterfaceId::StorageEvent, state) else {
        return;
    };

    let key_v = opt_str_to_v8(scope, key);
    let old_v = opt_str_to_v8(scope, old_value);
    let new_v = opt_str_to_v8(scope, new_value);
    let url_v: v8::Local<v8::Value> = v8_str(scope, url)
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into());
    let area_v: v8::Local<v8::Value> = storage_area
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into());

    set_private(scope, ev_obj, PRIV_SE_KEY, key_v);
    set_private(scope, ev_obj, PRIV_SE_OLD_VALUE, old_v);
    set_private(scope, ev_obj, PRIV_SE_NEW_VALUE, new_v);
    set_private(scope, ev_obj, PRIV_SE_URL, url_v);
    set_private(scope, ev_obj, PRIV_SE_STORAGE_AREA, area_v);

    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let _ = dispatch_event_on(tc, global, ev_obj);
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::StorageEvent, storage_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("key", se_get_key)
        .getter("oldValue", se_get_old_value)
        .getter("newValue", se_get_new_value)
        .getter("url", se_get_url)
        .getter("storageArea", se_get_storage_area)
        .method("initStorageEvent", se_init_storage_event, 1)
        .finish();
}
