//! Native V8 `[Exposed=Window]` W3C UI Events base hierarchy:
//! - `UIEvent` (inherits `Event`)
//! - `MouseEvent` (inherits `UIEvent`)

use super::shared::{
    MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, PRIV_MOD_MASK, PRIV_MOUSE_BUTTON, PRIV_UI_DETAIL,
    PRIV_UI_SOURCE_CAPS, PRIV_UI_VIEW, PRIV_UI_WHICH, get_priv_f64, get_priv_i32,
    get_priv_nullable, get_priv_u32, modifier_state_for_key, parse_ctor_args,
    parse_event_init_flags, parse_modifier_mask, reinit_event_base, set_priv_f64, set_priv_i32,
    set_priv_u32, try_get_opt_finite_f64, validate_event_target_opt, validate_object_opt,
    validate_window_opt, wrap_event_state,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, set_private, throw_type_error, to_rust_string, try_get_opt_i32,
    try_get_opt_u32, try_get_prop,
};
use crate::js_runtime::webidl::events::{EventState, PRIV_EV_TARGET};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

// MouseEvent private slots
const PRIV_ME_SCREEN_X: &str = "__bo_me_screen_x__";
const PRIV_ME_SCREEN_Y: &str = "__bo_me_screen_y__";
const PRIV_ME_CLIENT_X: &str = "__bo_me_client_x__";
const PRIV_ME_CLIENT_Y: &str = "__bo_me_client_y__";
const PRIV_ME_BUTTONS: &str = "__bo_me_buttons__";
const PRIV_ME_RELATED_TARGET: &str = "__bo_me_related_target__";
const PRIV_ME_MOVEMENT_X: &str = "__bo_me_movement_x__";
const PRIV_ME_MOVEMENT_Y: &str = "__bo_me_movement_y__";

// ---------------------------------------------------------------------------
// Shared UIEvent / MouseEvent dict initializers (reused by subclasses)
// ---------------------------------------------------------------------------

/// Parse `UIEventInit` (`view`, `detail`, `sourceCapabilities`) and populate
/// the private slots on `this`.
pub(super) fn init_ui_event_fields(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    dict: Option<v8::Local<v8::Object>>,
    iface_name: &str,
) -> Result<(), ()> {
    let mut view: v8::Local<v8::Value> = v8::null(scope).into();
    let mut detail = 0i32;
    let mut source_caps: v8::Local<v8::Value> = v8::null(scope).into();

    if let Some(d) = dict {
        let raw_view = try_get_prop(scope, d, "view")?;
        view = validate_window_opt(
            scope,
            raw_view,
            &format!(
                "Failed to construct '{iface_name}': Failed to read the 'view' property from \
                 '{iface_name}Init'"
            ),
        )?;
        detail = try_get_opt_i32(scope, d, "detail")?.unwrap_or(0);
        let raw_sc = try_get_prop(scope, d, "sourceCapabilities")?;
        source_caps = validate_object_opt(
            scope,
            raw_sc,
            "InputDeviceCapabilities",
            &format!(
                "Failed to construct '{iface_name}': Failed to read the 'sourceCapabilities' \
                 property from '{iface_name}Init'"
            ),
        )?;
    }

    set_private(scope, this, PRIV_UI_VIEW, view);
    set_priv_i32(scope, this, PRIV_UI_DETAIL, detail);
    set_private(scope, this, PRIV_UI_SOURCE_CAPS, source_caps);
    Ok(())
}

/// Parse `MouseEventInit` (inheriting `UIEventInit` + `EventModifierInit`) and
/// populate the private slots on `this`.
pub(super) fn init_mouse_event_fields(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    dict: Option<v8::Local<v8::Object>>,
    iface_name: &str,
) -> Result<(), ()> {
    init_ui_event_fields(scope, this, dict, iface_name)?;
    let mod_mask = parse_modifier_mask(scope, dict)?;

    let mut screen_x = 0.0f64;
    let mut screen_y = 0.0f64;
    let mut client_x = 0.0f64;
    let mut client_y = 0.0f64;
    let mut button = 0i16;
    let mut buttons = 0u16;
    let mut related_target: v8::Local<v8::Value> = v8::null(scope).into();
    let mut movement_x = 0.0f64;
    let mut movement_y = 0.0f64;

    if let Some(d) = dict {
        let ctx = format!(
            "Failed to construct '{iface_name}': Failed to read property from '{iface_name}Init'"
        );
        screen_x = try_get_opt_finite_f64(scope, d, "screenX", 0.0, &ctx)?;
        screen_y = try_get_opt_finite_f64(scope, d, "screenY", 0.0, &ctx)?;
        client_x = try_get_opt_finite_f64(scope, d, "clientX", 0.0, &ctx)?;
        client_y = try_get_opt_finite_f64(scope, d, "clientY", 0.0, &ctx)?;
        button = try_get_opt_i32(scope, d, "button")?.unwrap_or(0) as i16;
        buttons = try_get_opt_u32(scope, d, "buttons")?.unwrap_or(0) as u16;
        let raw_rel = try_get_prop(scope, d, "relatedTarget")?;
        related_target = validate_event_target_opt(
            scope,
            raw_rel,
            &format!(
                "Failed to construct '{iface_name}': Failed to read the 'relatedTarget' property \
                 from '{iface_name}Init'"
            ),
        )?;
        movement_x = try_get_opt_finite_f64(scope, d, "movementX", 0.0, &ctx)?;
        movement_y = try_get_opt_finite_f64(scope, d, "movementY", 0.0, &ctx)?;
    }

    set_priv_u32(scope, this, PRIV_MOD_MASK, mod_mask);
    set_priv_f64(scope, this, PRIV_ME_SCREEN_X, screen_x);
    set_priv_f64(scope, this, PRIV_ME_SCREEN_Y, screen_y);
    set_priv_f64(scope, this, PRIV_ME_CLIENT_X, client_x);
    set_priv_f64(scope, this, PRIV_ME_CLIENT_Y, client_y);
    set_priv_i32(scope, this, PRIV_MOUSE_BUTTON, i32::from(button));
    set_priv_u32(scope, this, PRIV_ME_BUTTONS, u32::from(buttons));
    set_private(scope, this, PRIV_ME_RELATED_TARGET, related_target);
    set_priv_f64(scope, this, PRIV_ME_MOVEMENT_X, movement_x);
    set_priv_f64(scope, this, PRIV_ME_MOVEMENT_Y, movement_y);
    Ok(())
}

// ---------------------------------------------------------------------------
// UIEvent
// ---------------------------------------------------------------------------

fn ui_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "UIEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let this = args.this();
    if init_ui_event_fields(scope, this, dict, "UIEvent").is_err() {
        return;
    }
    wrap_event_state(
        scope,
        this,
        InterfaceId::UiEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn ui_get_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_UI_VIEW);
    rv.set(val);
}

fn ui_get_detail<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(get_priv_i32(scope, args.this(), PRIV_UI_DETAIL, 0));
}

fn ui_get_source_capabilities<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_UI_SOURCE_CAPS);
    rv.set(val);
}

fn ui_get_which<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if WebIdlStore::is_instance(scope, this.into(), InterfaceId::MouseEvent) {
        let btn = get_priv_i32(scope, this, PRIV_MOUSE_BUTTON, 0);
        let which = if btn >= 0 { (btn + 1) as u32 } else { 0 };
        rv.set_uint32(which);
    } else if WebIdlStore::is_instance(scope, this.into(), InterfaceId::KeyboardEvent) {
        rv.set_uint32(get_priv_u32(scope, this, PRIV_UI_WHICH, 0));
    } else {
        rv.set_uint32(0);
    }
}

fn ui_init_ui_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'initUIEvent' on 'UIEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let bubbles = args.length() >= 2 && args.get(1).boolean_value(scope);
    let cancelable = args.length() >= 3 && args.get(2).boolean_value(scope);
    let view = if args.length() >= 4 {
        match validate_window_opt(
            scope,
            args.get(3),
            "Failed to execute 'initUIEvent' on 'UIEvent': parameter 4",
        ) {
            Ok(v) => v,
            Err(()) => return,
        }
    } else {
        v8::null(scope).into()
    };
    let detail = if args.length() >= 5 {
        let Some(d) = args.get(4).int32_value(scope) else {
            return;
        };
        d
    } else {
        0
    };
    let this = args.this();
    if reinit_event_base(
        scope,
        this,
        InterfaceId::UiEvent,
        ev_type,
        bubbles,
        cancelable,
    ) {
        set_private(scope, this, PRIV_UI_VIEW, view);
        set_priv_i32(scope, this, PRIV_UI_DETAIL, detail);
    }
}

// ---------------------------------------------------------------------------
// MouseEvent
// ---------------------------------------------------------------------------

fn mouse_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "MouseEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let this = args.this();
    if init_mouse_event_fields(scope, this, dict, "MouseEvent").is_err() {
        return;
    }
    wrap_event_state(
        scope,
        this,
        InterfaceId::MouseEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn me_get_screen_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_ME_SCREEN_X, 0.0));
}

fn me_get_screen_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_ME_SCREEN_Y, 0.0));
}

fn me_get_client_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_ME_CLIENT_X, 0.0));
}

fn me_get_client_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_ME_CLIENT_Y, 0.0));
}

fn me_get_ctrl_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_CTRL) != 0);
}

fn me_get_shift_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_SHIFT) != 0);
}

fn me_get_alt_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_ALT) != 0);
}

fn me_get_meta_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_META) != 0);
}

fn me_get_button<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(get_priv_i32(scope, args.this(), PRIV_MOUSE_BUTTON, 0));
}

fn me_get_buttons<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(get_priv_u32(scope, args.this(), PRIV_ME_BUTTONS, 0));
}

fn me_get_related_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_ME_RELATED_TARGET);
    rv.set(val);
}

fn me_get_movement_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_ME_MOVEMENT_X, 0.0));
}

fn me_get_movement_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_ME_MOVEMENT_Y, 0.0));
}

fn is_mouse_exit_event(scope: &v8::PinScope, this: v8::Local<v8::Object>) -> bool {
    WebIdlStore::clone_rc::<EventState>(scope, this.into(), InterfaceId::Event)
        .is_some_and(|rc| matches!(rc.borrow().event_type.as_str(), "mouseout" | "mouseleave"))
}

fn me_get_from_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let slot = if is_mouse_exit_event(scope, this) {
        PRIV_EV_TARGET
    } else {
        PRIV_ME_RELATED_TARGET
    };
    let val = get_priv_nullable(scope, this, slot);
    rv.set(val);
}

fn me_get_to_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let slot = if is_mouse_exit_event(scope, this) {
        PRIV_ME_RELATED_TARGET
    } else {
        PRIV_EV_TARGET
    };
    let val = get_priv_nullable(scope, this, slot);
    rv.set(val);
}

fn me_get_modifier_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getModifierState' on 'MouseEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(key) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mask = get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0);
    rv.set_bool(modifier_state_for_key(mask, &key));
}

fn me_init_mouse_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'initMouseEvent' on 'MouseEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let bubbles = args.length() >= 2 && args.get(1).boolean_value(scope);
    let cancelable = args.length() >= 3 && args.get(2).boolean_value(scope);
    let view = if args.length() >= 4 {
        match validate_window_opt(
            scope,
            args.get(3),
            "Failed to execute 'initMouseEvent' on 'MouseEvent': parameter 4",
        ) {
            Ok(v) => v,
            Err(()) => return,
        }
    } else {
        v8::null(scope).into()
    };
    let detail = if args.length() >= 5 {
        let Some(v) = args.get(4).int32_value(scope) else {
            return;
        };
        v
    } else {
        0
    };
    let screen_x = if args.length() >= 6 {
        let Some(v) = args.get(5).int32_value(scope) else {
            return;
        };
        f64::from(v)
    } else {
        0.0
    };
    let screen_y = if args.length() >= 7 {
        let Some(v) = args.get(6).int32_value(scope) else {
            return;
        };
        f64::from(v)
    } else {
        0.0
    };
    let client_x = if args.length() >= 8 {
        let Some(v) = args.get(7).int32_value(scope) else {
            return;
        };
        f64::from(v)
    } else {
        0.0
    };
    let client_y = if args.length() >= 9 {
        let Some(v) = args.get(8).int32_value(scope) else {
            return;
        };
        f64::from(v)
    } else {
        0.0
    };
    let ctrl = args.length() >= 10 && args.get(9).boolean_value(scope);
    let alt = args.length() >= 11 && args.get(10).boolean_value(scope);
    let shift = args.length() >= 12 && args.get(11).boolean_value(scope);
    let meta = args.length() >= 13 && args.get(12).boolean_value(scope);
    let button = if args.length() >= 14 {
        let Some(v) = args.get(13).int32_value(scope) else {
            return;
        };
        v as i16
    } else {
        0
    };
    let related_target = if args.length() >= 15 {
        match validate_event_target_opt(
            scope,
            args.get(14),
            "Failed to execute 'initMouseEvent' on 'MouseEvent': parameter 15",
        ) {
            Ok(v) => v,
            Err(()) => return,
        }
    } else {
        v8::null(scope).into()
    };

    let mut mask = 0u32;
    if ctrl {
        mask |= MOD_CTRL;
    }
    if alt {
        mask |= MOD_ALT;
    }
    if shift {
        mask |= MOD_SHIFT;
    }
    if meta {
        mask |= MOD_META;
    }

    let this = args.this();
    if reinit_event_base(
        scope,
        this,
        InterfaceId::MouseEvent,
        ev_type,
        bubbles,
        cancelable,
    ) {
        set_private(scope, this, PRIV_UI_VIEW, view);
        set_priv_i32(scope, this, PRIV_UI_DETAIL, detail);
        set_priv_f64(scope, this, PRIV_ME_SCREEN_X, screen_x);
        set_priv_f64(scope, this, PRIV_ME_SCREEN_Y, screen_y);
        set_priv_f64(scope, this, PRIV_ME_CLIENT_X, client_x);
        set_priv_f64(scope, this, PRIV_ME_CLIENT_Y, client_y);
        set_priv_u32(scope, this, PRIV_MOD_MASK, mask);
        set_priv_i32(scope, this, PRIV_MOUSE_BUTTON, i32::from(button));
        set_private(scope, this, PRIV_ME_RELATED_TARGET, related_target);
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::UiEvent, ui_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("view", ui_get_view)
        .getter("detail", ui_get_detail)
        .getter("sourceCapabilities", ui_get_source_capabilities)
        .getter("which", ui_get_which)
        .method("initUIEvent", ui_init_ui_event, 1)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::MouseEvent, mouse_event_ctor, 1)
        .inherit(InterfaceId::UiEvent)
        .getter("screenX", me_get_screen_x)
        .getter("screenY", me_get_screen_y)
        .getter("clientX", me_get_client_x)
        .getter("clientY", me_get_client_y)
        .getter("ctrlKey", me_get_ctrl_key)
        .getter("shiftKey", me_get_shift_key)
        .getter("altKey", me_get_alt_key)
        .getter("metaKey", me_get_meta_key)
        .getter("button", me_get_button)
        .getter("buttons", me_get_buttons)
        .getter("relatedTarget", me_get_related_target)
        .getter("pageX", me_get_client_x)
        .getter("pageY", me_get_client_y)
        .getter("x", me_get_client_x)
        .getter("y", me_get_client_y)
        .getter("offsetX", me_get_client_x)
        .getter("offsetY", me_get_client_y)
        .getter("movementX", me_get_movement_x)
        .getter("movementY", me_get_movement_y)
        .getter("fromElement", me_get_from_element)
        .getter("toElement", me_get_to_element)
        .getter("layerX", me_get_client_x)
        .getter("layerY", me_get_client_y)
        .method("getModifierState", me_get_modifier_state, 1)
        .method("initMouseEvent", me_init_mouse_event, 1)
        .finish();
}
