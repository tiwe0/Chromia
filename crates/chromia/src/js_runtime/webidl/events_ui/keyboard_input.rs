//! Native V8 `[Exposed=Window]` keyboard, input, focus, and composition events:
//! - `KeyboardEvent` (inherits `UIEvent`)
//! - `InputEvent` (inherits `UIEvent`)
//! - `FocusEvent` (inherits `UIEvent`)
//! - `CompositionEvent` (inherits `UIEvent`)

use super::shared::{
    MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, PRIV_MOD_MASK, PRIV_UI_VIEW, PRIV_UI_WHICH,
    clone_priv_array, get_priv_bool, get_priv_nullable, get_priv_str, get_priv_u32,
    modifier_state_for_key, parse_ctor_args, parse_event_init_flags, parse_modifier_mask,
    read_webidl_sequence, reinit_event_base, set_priv_bool, set_priv_str, set_priv_u32,
    try_get_opt_nullable_string, validate_event_target_opt, validate_object_opt,
    validate_window_opt, wrap_event_state,
};
use super::ui_mouse::init_ui_event_fields;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, set_private, throw_type_error, to_rust_string, try_get_opt_bool,
    try_get_opt_string, try_get_opt_u32, try_get_prop,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

// KeyboardEvent private slots
const PRIV_KB_KEY: &str = "__bo_kb_key__";
const PRIV_KB_CODE: &str = "__bo_kb_code__";
const PRIV_KB_LOCATION: &str = "__bo_kb_location__";
const PRIV_KB_REPEAT: &str = "__bo_kb_repeat__";
const PRIV_KB_COMPOSING: &str = "__bo_kb_composing__";
const PRIV_KB_CHAR_CODE: &str = "__bo_kb_char_code__";
const PRIV_KB_KEY_CODE: &str = "__bo_kb_key_code__";

// InputEvent private slots
const PRIV_INP_DATA: &str = "__bo_inp_data__";
const PRIV_INP_COMPOSING: &str = "__bo_inp_composing__";
const PRIV_INP_TYPE: &str = "__bo_inp_type__";
const PRIV_INP_DT: &str = "__bo_inp_dt__";
const PRIV_INP_RANGES: &str = "__bo_inp_ranges__";

// FocusEvent private slots
const PRIV_FOC_RELATED: &str = "__bo_foc_related__";

// CompositionEvent private slots
const PRIV_COMP_DATA: &str = "__bo_comp_data__";

// ---------------------------------------------------------------------------
// KeyboardEvent
// ---------------------------------------------------------------------------

fn keyboard_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "KeyboardEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let this = args.this();
    if init_ui_event_fields(scope, this, dict, "KeyboardEvent").is_err() {
        return;
    }
    let Ok(mod_mask) = parse_modifier_mask(scope, dict) else {
        return;
    };

    let mut key = String::new();
    let mut code = String::new();
    let mut location = 0u32;
    let mut repeat = false;
    let mut is_composing = false;
    let mut char_code = 0u32;
    let mut key_code = 0u32;
    let mut which_opt = None;

    if let Some(d) = dict {
        let Ok(v) = try_get_opt_string(scope, d, "key") else {
            return;
        };
        if let Some(s) = v {
            key = s;
        }
        let Ok(v) = try_get_opt_string(scope, d, "code") else {
            return;
        };
        if let Some(s) = v {
            code = s;
        }
        let Ok(v) = try_get_opt_u32(scope, d, "location") else {
            return;
        };
        location = v.unwrap_or(0);
        let Ok(v) = try_get_opt_bool(scope, d, "repeat") else {
            return;
        };
        repeat = v.unwrap_or(false);
        let Ok(v) = try_get_opt_bool(scope, d, "isComposing") else {
            return;
        };
        is_composing = v.unwrap_or(false);
        let Ok(v) = try_get_opt_u32(scope, d, "charCode") else {
            return;
        };
        char_code = v.unwrap_or(0);
        let Ok(v) = try_get_opt_u32(scope, d, "keyCode") else {
            return;
        };
        key_code = v.unwrap_or(0);
        let Ok(v) = try_get_opt_u32(scope, d, "which") else {
            return;
        };
        which_opt = v;
    }

    let which = match which_opt {
        Some(w) if w != 0 => w,
        _ => key_code,
    };

    set_priv_u32(scope, this, PRIV_MOD_MASK, mod_mask);
    set_priv_str(scope, this, PRIV_KB_KEY, &key);
    set_priv_str(scope, this, PRIV_KB_CODE, &code);
    set_priv_u32(scope, this, PRIV_KB_LOCATION, location);
    set_priv_bool(scope, this, PRIV_KB_REPEAT, repeat);
    set_priv_bool(scope, this, PRIV_KB_COMPOSING, is_composing);
    set_priv_u32(scope, this, PRIV_KB_CHAR_CODE, char_code);
    set_priv_u32(scope, this, PRIV_KB_KEY_CODE, key_code);
    set_priv_u32(scope, this, PRIV_UI_WHICH, which);

    wrap_event_state(
        scope,
        this,
        InterfaceId::KeyboardEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn kb_get_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_KB_KEY, "");
    rv.set(val);
}

fn kb_get_code<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_KB_CODE, "");
    rv.set(val);
}

fn kb_get_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(get_priv_u32(scope, args.this(), PRIV_KB_LOCATION, 0));
}

fn kb_get_ctrl_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_CTRL) != 0);
}

fn kb_get_shift_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_SHIFT) != 0);
}

fn kb_get_alt_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_ALT) != 0);
}

fn kb_get_meta_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_META) != 0);
}

fn kb_get_repeat<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(get_priv_bool(scope, args.this(), PRIV_KB_REPEAT, false));
}

fn kb_get_is_composing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(get_priv_bool(scope, args.this(), PRIV_KB_COMPOSING, false));
}

fn kb_get_char_code<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(get_priv_u32(scope, args.this(), PRIV_KB_CHAR_CODE, 0));
}

fn kb_get_key_code<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(get_priv_u32(scope, args.this(), PRIV_KB_KEY_CODE, 0));
}

fn kb_get_modifier_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getModifierState' on 'KeyboardEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(key) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mask = get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0);
    rv.set_bool(modifier_state_for_key(mask, &key));
}

fn kb_init_keyboard_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'initKeyboardEvent' on 'KeyboardEvent': 1 argument required, but only 0 present.",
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
            "Failed to execute 'initKeyboardEvent' on 'KeyboardEvent': parameter 4",
        ) {
            Ok(v) => v,
            Err(()) => return,
        }
    } else {
        v8::null(scope).into()
    };
    // arg 4 is legacy keyIdentifier (ignored for `key` in Chrome Blink)
    let location = if args.length() >= 6 {
        let Some(v) = args.get(5).uint32_value(scope) else {
            return;
        };
        v
    } else {
        0
    };
    let ctrl = args.length() >= 7 && args.get(6).boolean_value(scope);
    let alt = args.length() >= 8 && args.get(7).boolean_value(scope);
    let shift = args.length() >= 9 && args.get(8).boolean_value(scope);
    let meta = args.length() >= 10 && args.get(9).boolean_value(scope);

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
        InterfaceId::KeyboardEvent,
        ev_type,
        bubbles,
        cancelable,
    ) {
        set_private(scope, this, PRIV_UI_VIEW, view);
        set_priv_u32(scope, this, PRIV_KB_LOCATION, location);
        set_priv_u32(scope, this, PRIV_MOD_MASK, mask);
    }
}

// ---------------------------------------------------------------------------
// InputEvent (inherits UIEvent)
// ---------------------------------------------------------------------------

fn input_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "InputEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let this = args.this();
    if init_ui_event_fields(scope, this, dict, "InputEvent").is_err() {
        return;
    }

    let mut data: v8::Local<v8::Value> = v8::null(scope).into();
    let mut is_composing = false;
    let mut input_type = String::new();
    let mut dt: v8::Local<v8::Value> = v8::null(scope).into();
    let mut ranges = v8::Array::new(scope, 0);

    if let Some(d) = dict {
        let Ok(v) = try_get_opt_nullable_string(scope, d, "data") else {
            return;
        };
        data = v;
        let Ok(v) = try_get_opt_bool(scope, d, "isComposing") else {
            return;
        };
        is_composing = v.unwrap_or(false);
        let Ok(v) = try_get_opt_string(scope, d, "inputType") else {
            return;
        };
        if let Some(s) = v {
            input_type = s;
        }
        let Ok(raw_dt) = try_get_prop(scope, d, "dataTransfer") else {
            return;
        };
        let Ok(dt_v) = validate_object_opt(
            scope,
            raw_dt,
            "DataTransfer",
            "Failed to construct 'InputEvent': Failed to read the 'dataTransfer' property from 'InputEventInit'",
        ) else {
            return;
        };
        dt = dt_v;
        let Ok(raw_ranges) = try_get_prop(scope, d, "targetRanges") else {
            return;
        };
        if !raw_ranges.is_undefined() {
            let ctx = "Failed to construct 'InputEvent': Failed to read the 'targetRanges' property from 'InputEventInit'";
            let Ok(items) = read_webidl_sequence(scope, raw_ranges, ctx) else {
                return;
            };
            for &item in &items {
                if !WebIdlStore::is_instance(scope, item, InterfaceId::StaticRange) {
                    throw_type_error(
                        scope,
                        &format!("{ctx}: Failed to convert value to 'StaticRange'."),
                    );
                    return;
                }
            }
            ranges = v8::Array::new_with_elements(scope, &items);
        }
    }

    set_private(scope, this, PRIV_INP_DATA, data);
    set_priv_bool(scope, this, PRIV_INP_COMPOSING, is_composing);
    set_priv_str(scope, this, PRIV_INP_TYPE, &input_type);
    set_private(scope, this, PRIV_INP_DT, dt);
    set_private(scope, this, PRIV_INP_RANGES, ranges.into());

    wrap_event_state(
        scope,
        this,
        InterfaceId::InputEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn inp_get_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_INP_DATA);
    rv.set(val);
}

fn inp_get_is_composing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(get_priv_bool(scope, args.this(), PRIV_INP_COMPOSING, false));
}

fn inp_get_input_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_INP_TYPE, "");
    rv.set(val);
}

fn inp_get_data_transfer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_INP_DT);
    rv.set(val);
}

fn inp_get_target_ranges<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(clone_priv_array(scope, args.this(), PRIV_INP_RANGES).into());
}

// ---------------------------------------------------------------------------
// FocusEvent (inherits UIEvent)
// ---------------------------------------------------------------------------

fn focus_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "FocusEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let this = args.this();
    if init_ui_event_fields(scope, this, dict, "FocusEvent").is_err() {
        return;
    }
    let related_target: v8::Local<v8::Value> = if let Some(d) = dict {
        let Ok(raw) = try_get_prop(scope, d, "relatedTarget") else {
            return;
        };
        let Ok(v) = validate_event_target_opt(
            scope,
            raw,
            "Failed to construct 'FocusEvent': Failed to read the 'relatedTarget' property from 'FocusEventInit'",
        ) else {
            return;
        };
        v
    } else {
        v8::null(scope).into()
    };
    set_private(scope, this, PRIV_FOC_RELATED, related_target);
    wrap_event_state(
        scope,
        this,
        InterfaceId::FocusEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn foc_get_related_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_FOC_RELATED);
    rv.set(val);
}

// ---------------------------------------------------------------------------
// CompositionEvent (inherits UIEvent)
// ---------------------------------------------------------------------------

fn composition_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "CompositionEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let this = args.this();
    if init_ui_event_fields(scope, this, dict, "CompositionEvent").is_err() {
        return;
    }
    let mut data = String::new();
    if let Some(d) = dict {
        let Ok(v) = try_get_opt_string(scope, d, "data") else {
            return;
        };
        if let Some(s) = v {
            data = s;
        }
    }
    set_priv_str(scope, this, PRIV_COMP_DATA, &data);
    wrap_event_state(
        scope,
        this,
        InterfaceId::CompositionEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn comp_get_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_COMP_DATA, "");
    rv.set(val);
}

fn comp_init_composition_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'initCompositionEvent' on 'CompositionEvent': 1 argument required, but only 0 present.",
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
            "Failed to execute 'initCompositionEvent' on 'CompositionEvent': parameter 4",
        ) {
            Ok(v) => v,
            Err(()) => return,
        }
    } else {
        v8::null(scope).into()
    };
    let data = if args.length() >= 5 && !args.get(4).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(4)) else {
            return;
        };
        s
    } else {
        String::new()
    };
    let this = args.this();
    if reinit_event_base(
        scope,
        this,
        InterfaceId::CompositionEvent,
        ev_type,
        bubbles,
        cancelable,
    ) {
        set_private(scope, this, PRIV_UI_VIEW, view);
        set_priv_str(scope, this, PRIV_COMP_DATA, &data);
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::KeyboardEvent, keyboard_event_ctor, 1)
        .inherit(InterfaceId::UiEvent)
        .getter("key", kb_get_key)
        .getter("code", kb_get_code)
        .getter("location", kb_get_location)
        .getter("ctrlKey", kb_get_ctrl_key)
        .getter("shiftKey", kb_get_shift_key)
        .getter("altKey", kb_get_alt_key)
        .getter("metaKey", kb_get_meta_key)
        .getter("repeat", kb_get_repeat)
        .getter("isComposing", kb_get_is_composing)
        .getter("charCode", kb_get_char_code)
        .getter("keyCode", kb_get_key_code)
        .constant_u32("DOM_KEY_LOCATION_STANDARD", 0)
        .constant_u32("DOM_KEY_LOCATION_LEFT", 1)
        .constant_u32("DOM_KEY_LOCATION_RIGHT", 2)
        .constant_u32("DOM_KEY_LOCATION_NUMPAD", 3)
        .method("getModifierState", kb_get_modifier_state, 1)
        .method("initKeyboardEvent", kb_init_keyboard_event, 1)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::InputEvent, input_event_ctor, 1)
        .inherit(InterfaceId::UiEvent)
        .getter("data", inp_get_data)
        .getter("isComposing", inp_get_is_composing)
        .getter("inputType", inp_get_input_type)
        .getter("dataTransfer", inp_get_data_transfer)
        .method("getTargetRanges", inp_get_target_ranges, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::FocusEvent, focus_event_ctor, 1)
        .inherit(InterfaceId::UiEvent)
        .getter("relatedTarget", foc_get_related_target)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::CompositionEvent,
        composition_event_ctor,
        1,
    )
    .inherit(InterfaceId::UiEvent)
    .getter("data", comp_get_data)
    .method("initCompositionEvent", comp_init_composition_event, 1)
    .finish();
}
