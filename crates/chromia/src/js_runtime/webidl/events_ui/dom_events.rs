//! Native V8 `[Exposed=Window]` direct `Event` subclasses:
//! - `AnimationEvent`
//! - `TransitionEvent`
//! - `ClipboardEvent`
//! - `HashChangeEvent`
//! - `PopStateEvent`
//! - `PageTransitionEvent`
//! - `SubmitEvent`
//! - `FormDataEvent`
//! - `ToggleEvent`
//! - `BeforeUnloadEvent` (illegal constructor)

use super::shared::{
    get_priv_bool, get_priv_f64, get_priv_nullable, get_priv_str, new_event_of, parse_ctor_args,
    parse_event_init_flags, set_priv_bool, set_priv_f64, set_priv_str, try_get_opt_finite_f64,
    validate_interface_opt, validate_object_opt, wrap_event_state,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, set_private, throw_type_error, to_rust_string, try_get_opt_bool,
    try_get_opt_string, try_get_prop,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_ANIM_NAME: &str = "__bo_anim_name__";
const PRIV_ANIM_ELAPSED: &str = "__bo_anim_elapsed__";
const PRIV_ANIM_PSEUDO: &str = "__bo_anim_pseudo__";

const PRIV_TRANS_PROP: &str = "__bo_trans_prop__";
const PRIV_TRANS_ELAPSED: &str = "__bo_trans_elapsed__";
const PRIV_TRANS_PSEUDO: &str = "__bo_trans_pseudo__";

const PRIV_CLIP_DATA: &str = "__bo_clip_data__";

const PRIV_HASH_OLD: &str = "__bo_hash_old__";
const PRIV_HASH_NEW: &str = "__bo_hash_new__";

const PRIV_POP_STATE: &str = "__bo_pop_state__";
const PRIV_POP_UA_TRANS: &str = "__bo_pop_ua_trans__";

const PRIV_PAGE_PERSISTED: &str = "__bo_page_persisted__";

const PRIV_SUBMIT_SUBMITTER: &str = "__bo_submit_submitter__";

const PRIV_FORMDATA_FD: &str = "__bo_formdata_fd__";

const PRIV_TOGGLE_OLD: &str = "__bo_toggle_old__";
const PRIV_TOGGLE_NEW: &str = "__bo_toggle_new__";
const PRIV_TOGGLE_SOURCE: &str = "__bo_toggle_source__";

const PRIV_BEFOREUNLOAD_RV: &str = "__bo_beforeunload_rv__";

// ---------------------------------------------------------------------------
// AnimationEvent
// ---------------------------------------------------------------------------

fn animation_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "AnimationEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let mut anim_name = String::new();
    let mut elapsed = 0.0f64;
    let mut pseudo = String::new();
    if let Some(d) = dict {
        let Ok(v) = try_get_opt_string(scope, d, "animationName") else {
            return;
        };
        if let Some(s) = v {
            anim_name = s;
        }
        let Ok(v) = try_get_opt_finite_f64(
            scope,
            d,
            "elapsedTime",
            0.0,
            "Failed to construct 'AnimationEvent': Failed to read the 'elapsedTime' property from 'AnimationEventInit'",
        ) else {
            return;
        };
        elapsed = v;
        let Ok(v) = try_get_opt_string(scope, d, "pseudoElement") else {
            return;
        };
        if let Some(s) = v {
            pseudo = s;
        }
    }
    let this = args.this();
    set_priv_str(scope, this, PRIV_ANIM_NAME, &anim_name);
    set_priv_f64(scope, this, PRIV_ANIM_ELAPSED, elapsed);
    set_priv_str(scope, this, PRIV_ANIM_PSEUDO, &pseudo);
    wrap_event_state(
        scope,
        this,
        InterfaceId::AnimationEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn anim_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_ANIM_NAME, "");
    rv.set(val);
}

fn anim_get_elapsed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_ANIM_ELAPSED, 0.0));
}

fn anim_get_pseudo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_ANIM_PSEUDO, "");
    rv.set(val);
}

// ---------------------------------------------------------------------------
// TransitionEvent
// ---------------------------------------------------------------------------

fn transition_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "TransitionEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let mut prop_name = String::new();
    let mut elapsed = 0.0f64;
    let mut pseudo = String::new();
    if let Some(d) = dict {
        let Ok(v) = try_get_opt_string(scope, d, "propertyName") else {
            return;
        };
        if let Some(s) = v {
            prop_name = s;
        }
        let Ok(v) = try_get_opt_finite_f64(
            scope,
            d,
            "elapsedTime",
            0.0,
            "Failed to construct 'TransitionEvent': Failed to read the 'elapsedTime' property from 'TransitionEventInit'",
        ) else {
            return;
        };
        elapsed = v;
        let Ok(v) = try_get_opt_string(scope, d, "pseudoElement") else {
            return;
        };
        if let Some(s) = v {
            pseudo = s;
        }
    }
    let this = args.this();
    set_priv_str(scope, this, PRIV_TRANS_PROP, &prop_name);
    set_priv_f64(scope, this, PRIV_TRANS_ELAPSED, elapsed);
    set_priv_str(scope, this, PRIV_TRANS_PSEUDO, &pseudo);
    wrap_event_state(
        scope,
        this,
        InterfaceId::TransitionEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn trans_get_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_TRANS_PROP, "");
    rv.set(val);
}

fn trans_get_elapsed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_TRANS_ELAPSED, 0.0));
}

fn trans_get_pseudo<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_TRANS_PSEUDO, "");
    rv.set(val);
}

// ---------------------------------------------------------------------------
// ClipboardEvent
// ---------------------------------------------------------------------------

fn clipboard_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "ClipboardEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let clip_data: v8::Local<v8::Value> = if let Some(d) = dict {
        let Ok(raw) = try_get_prop(scope, d, "clipboardData") else {
            return;
        };
        let Ok(v) = validate_object_opt(
            scope,
            raw,
            "DataTransfer",
            "Failed to construct 'ClipboardEvent': Failed to read the 'clipboardData' property from 'ClipboardEventInit'",
        ) else {
            return;
        };
        v
    } else {
        v8::null(scope).into()
    };
    let this = args.this();
    set_private(scope, this, PRIV_CLIP_DATA, clip_data);
    wrap_event_state(
        scope,
        this,
        InterfaceId::ClipboardEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn clip_get_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_CLIP_DATA);
    rv.set(val);
}

// ---------------------------------------------------------------------------
// HashChangeEvent
// ---------------------------------------------------------------------------

fn hash_change_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "HashChangeEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let mut old_url = String::new();
    let mut new_url = String::new();
    if let Some(d) = dict {
        let Ok(v) = try_get_opt_string(scope, d, "oldURL") else {
            return;
        };
        if let Some(s) = v {
            old_url = s;
        }
        let Ok(v) = try_get_opt_string(scope, d, "newURL") else {
            return;
        };
        if let Some(s) = v {
            new_url = s;
        }
    }
    let this = args.this();
    set_priv_str(scope, this, PRIV_HASH_OLD, &old_url);
    set_priv_str(scope, this, PRIV_HASH_NEW, &new_url);
    wrap_event_state(
        scope,
        this,
        InterfaceId::HashChangeEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

/// The event for a page whose address has got another fragment.
pub(crate) fn new_hash_change_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    old_url: &str,
    new_url: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let event = new_event_of(scope, InterfaceId::HashChangeEvent, "hashchange")?;
    set_priv_str(scope, event, PRIV_HASH_OLD, old_url);
    set_priv_str(scope, event, PRIV_HASH_NEW, new_url);
    Some(event)
}

fn hash_get_old_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_HASH_OLD, "");
    rv.set(val);
}

fn hash_get_new_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_HASH_NEW, "");
    rv.set(val);
}

// ---------------------------------------------------------------------------
// PopStateEvent
// ---------------------------------------------------------------------------

fn pop_state_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "PopStateEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let mut state_val: v8::Local<v8::Value> = v8::null(scope).into();
    let mut has_ua_visual_transition = false;
    if let Some(d) = dict {
        let Ok(raw) = try_get_prop(scope, d, "state") else {
            return;
        };
        if !raw.is_undefined() {
            state_val = raw;
        }
        let Ok(ua) = try_get_opt_bool(scope, d, "hasUAVisualTransition") else {
            return;
        };
        has_ua_visual_transition = ua.unwrap_or(false);
    }
    let this = args.this();
    set_private(scope, this, PRIV_POP_STATE, state_val);
    set_priv_bool(scope, this, PRIV_POP_UA_TRANS, has_ua_visual_transition);
    wrap_event_state(
        scope,
        this,
        InterfaceId::PopStateEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

/// The event for a page whose current history entry is another one, with `state`.
pub(crate) fn new_pop_state_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    let event = new_event_of(scope, InterfaceId::PopStateEvent, "popstate")?;
    set_private(scope, event, PRIV_POP_STATE, state);
    set_priv_bool(scope, event, PRIV_POP_UA_TRANS, false);
    Some(event)
}

fn pop_get_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_POP_STATE);
    rv.set(val);
}

fn pop_get_has_ua_visual_transition<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(get_priv_bool(scope, args.this(), PRIV_POP_UA_TRANS, false));
}

// ---------------------------------------------------------------------------
// PageTransitionEvent
// ---------------------------------------------------------------------------

fn page_transition_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "PageTransitionEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let mut persisted = false;
    if let Some(d) = dict {
        let Ok(v) = try_get_opt_bool(scope, d, "persisted") else {
            return;
        };
        persisted = v.unwrap_or(false);
    }
    let this = args.this();
    set_priv_bool(scope, this, PRIV_PAGE_PERSISTED, persisted);
    wrap_event_state(
        scope,
        this,
        InterfaceId::PageTransitionEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn page_trans_get_persisted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(get_priv_bool(
        scope,
        args.this(),
        PRIV_PAGE_PERSISTED,
        false,
    ));
}

// ---------------------------------------------------------------------------
// SubmitEvent
// ---------------------------------------------------------------------------

fn submit_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "SubmitEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let submitter: v8::Local<v8::Value> = if let Some(d) = dict {
        let Ok(raw) = try_get_prop(scope, d, "submitter") else {
            return;
        };
        let Ok(v) = validate_interface_opt(
            scope,
            raw,
            InterfaceId::HtmlElement,
            "Failed to construct 'SubmitEvent': Failed to read the 'submitter' property from 'SubmitEventInit'",
        ) else {
            return;
        };
        v
    } else {
        v8::null(scope).into()
    };
    let this = args.this();
    set_private(scope, this, PRIV_SUBMIT_SUBMITTER, submitter);
    wrap_event_state(
        scope,
        this,
        InterfaceId::SubmitEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn submit_get_submitter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_SUBMIT_SUBMITTER);
    rv.set(val);
}

// ---------------------------------------------------------------------------
// FormDataEvent (2 required arguments: type, eventInitDict { formData })
// ---------------------------------------------------------------------------

fn form_data_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "FormDataEvent", 2) else {
        return;
    };
    let Some(d) = dict else {
        throw_type_error(
            scope,
            "Failed to construct 'FormDataEvent': Failed to read the 'formData' property from 'FormDataEventInit': Required member is undefined.",
        );
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, Some(d)) else {
        return;
    };
    let Ok(fd_val) = try_get_prop(scope, d, "formData") else {
        return;
    };
    if fd_val.is_undefined() {
        throw_type_error(
            scope,
            "Failed to construct 'FormDataEvent': Failed to read the 'formData' property from 'FormDataEventInit': Required member is undefined.",
        );
        return;
    }
    if !WebIdlStore::is_instance(scope, fd_val, InterfaceId::FormData) {
        throw_type_error(
            scope,
            "Failed to construct 'FormDataEvent': Failed to read the 'formData' property from 'FormDataEventInit': Failed to convert value to 'FormData'.",
        );
        return;
    }
    let this = args.this();
    set_private(scope, this, PRIV_FORMDATA_FD, fd_val);
    wrap_event_state(
        scope,
        this,
        InterfaceId::FormDataEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn form_data_get_form_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_FORMDATA_FD);
    rv.set(val);
}

// ---------------------------------------------------------------------------
// ToggleEvent
// ---------------------------------------------------------------------------

fn toggle_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "ToggleEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let mut old_state = String::new();
    let mut new_state = String::new();
    let mut source: v8::Local<v8::Value> = v8::null(scope).into();
    if let Some(d) = dict {
        let Ok(v) = try_get_opt_string(scope, d, "oldState") else {
            return;
        };
        if let Some(s) = v {
            old_state = s;
        }
        let Ok(v) = try_get_opt_string(scope, d, "newState") else {
            return;
        };
        if let Some(s) = v {
            new_state = s;
        }
        let Ok(raw_src) = try_get_prop(scope, d, "source") else {
            return;
        };
        let Ok(src_v) = validate_interface_opt(
            scope,
            raw_src,
            InterfaceId::Element,
            "Failed to construct 'ToggleEvent': Failed to read the 'source' property from 'ToggleEventInit'",
        ) else {
            return;
        };
        source = src_v;
    }
    let this = args.this();
    set_priv_str(scope, this, PRIV_TOGGLE_OLD, &old_state);
    set_priv_str(scope, this, PRIV_TOGGLE_NEW, &new_state);
    set_private(scope, this, PRIV_TOGGLE_SOURCE, source);
    wrap_event_state(
        scope,
        this,
        InterfaceId::ToggleEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn toggle_get_old_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_TOGGLE_OLD, "");
    rv.set(val);
}

fn toggle_get_new_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_TOGGLE_NEW, "");
    rv.set(val);
}

fn toggle_get_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_TOGGLE_SOURCE);
    rv.set(val);
}

// ---------------------------------------------------------------------------
// BeforeUnloadEvent (illegal constructor; DOMString `returnValue` accessor)
// ---------------------------------------------------------------------------

fn before_unload_get_return_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_BEFOREUNLOAD_RV, "");
    rv.set(val);
}

fn before_unload_set_return_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_priv_str(scope, args.this(), PRIV_BEFOREUNLOAD_RV, &s);
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::AnimationEvent, animation_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("animationName", anim_get_name)
        .getter("elapsedTime", anim_get_elapsed)
        .getter("pseudoElement", anim_get_pseudo)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::TransitionEvent,
        transition_event_ctor,
        1,
    )
    .inherit(InterfaceId::Event)
    .getter("propertyName", trans_get_prop)
    .getter("elapsedTime", trans_get_elapsed)
    .getter("pseudoElement", trans_get_pseudo)
    .finish();

    InterfaceBuilder::new(scope, InterfaceId::ClipboardEvent, clipboard_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("clipboardData", clip_get_data)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::HashChangeEvent,
        hash_change_event_ctor,
        1,
    )
    .inherit(InterfaceId::Event)
    .getter("oldURL", hash_get_old_url)
    .getter("newURL", hash_get_new_url)
    .finish();

    InterfaceBuilder::new(scope, InterfaceId::PopStateEvent, pop_state_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("state", pop_get_state)
        .getter("hasUAVisualTransition", pop_get_has_ua_visual_transition)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::PageTransitionEvent,
        page_transition_event_ctor,
        1,
    )
    .inherit(InterfaceId::Event)
    .getter("persisted", page_trans_get_persisted)
    .finish();

    InterfaceBuilder::new(scope, InterfaceId::SubmitEvent, submit_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("submitter", submit_get_submitter)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::FormDataEvent, form_data_event_ctor, 2)
        .inherit(InterfaceId::Event)
        .getter("formData", form_data_get_form_data)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::ToggleEvent, toggle_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("oldState", toggle_get_old_state)
        .getter("newState", toggle_get_new_state)
        .getter("source", toggle_get_source)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::BeforeUnloadEvent)
        .inherit(InterfaceId::Event)
        .getter_setter(
            "returnValue",
            before_unload_get_return_value,
            before_unload_set_return_value,
        )
        .finish();
}
