//! Native V8 `[Exposed=Window]` W3C Touch Events Level 2:
//! - `Touch`
//! - `TouchList` (illegal constructor, indexed getter/query/enumerator,
//!   `Symbol.iterator` bound per-context to `Array.prototype[Symbol.iterator]`)
//! - `TouchEvent` (inherits `UIEvent`)
//!
//! All JS-referenced `Touch` targets and `TouchList` items live in `v8::Private`
//! slots (zero `v8::Global` GC-cycle roots).

use super::shared::{
    get_priv_nullable, get_priv_u32, is_event_target_val, parse_ctor_args, parse_event_init_flags,
    parse_modifier_mask, read_webidl_sequence, set_priv_u32, try_get_opt_finite_f64,
    wrap_event_state, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, PRIV_MOD_MASK,
};
use super::ui_mouse::init_ui_event_fields;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, require_construct_call, set_private, throw_type_error, try_get_prop,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_TOUCH_TARGET: &str = "__bo_touch_target__";
const PRIV_TL_ITEMS: &str = "__bo_tl_items__";
const PRIV_TE_TOUCHES: &str = "__bo_te_touches__";
const PRIV_TE_TARGET_TOUCHES: &str = "__bo_te_target_touches__";
const PRIV_TE_CHANGED_TOUCHES: &str = "__bo_te_changed_touches__";

/// Pure-POD numeric fields of a `Touch` point (zero `v8::Global` roots).
struct TouchState {
    identifier: i32,
    screen_x: f64,
    screen_y: f64,
    client_x: f64,
    client_y: f64,
    page_x: f64,
    page_y: f64,
    radius_x: f64,
    radius_y: f64,
    rotation_angle: f64,
    force: f64,
}

/// Unit marker stored in `WebIdlStore` for `TouchList` GC finalization.
struct TouchListMarker;

// ---------------------------------------------------------------------------
// Touch
// ---------------------------------------------------------------------------

fn touch_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Touch") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'Touch': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(dict) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to construct 'Touch': The provided value is not of type 'TouchInit'.",
        );
        return;
    };

    let Ok(raw_id) = try_get_prop(scope, dict, "identifier") else {
        return;
    };
    if raw_id.is_undefined() {
        throw_type_error(
            scope,
            "Failed to construct 'Touch': Failed to read the 'identifier' property from 'TouchInit': Required member is undefined.",
        );
        return;
    }
    let Some(identifier) = raw_id.int32_value(scope) else {
        return;
    };

    let Ok(raw_target) = try_get_prop(scope, dict, "target") else {
        return;
    };
    if raw_target.is_undefined() {
        throw_type_error(
            scope,
            "Failed to construct 'Touch': Failed to read the 'target' property from 'TouchInit': Required member is undefined.",
        );
        return;
    }
    if !is_event_target_val(scope, raw_target) {
        throw_type_error(
            scope,
            "Failed to construct 'Touch': Failed to read the 'target' property from 'TouchInit': Failed to convert value to 'EventTarget'.",
        );
        return;
    }

    let ctx = "Failed to construct 'Touch': Failed to read property from 'TouchInit'";
    let Ok(client_x) = try_get_opt_finite_f64(scope, dict, "clientX", 0.0, ctx) else {
        return;
    };
    let Ok(client_y) = try_get_opt_finite_f64(scope, dict, "clientY", 0.0, ctx) else {
        return;
    };
    let Ok(screen_x) = try_get_opt_finite_f64(scope, dict, "screenX", 0.0, ctx) else {
        return;
    };
    let Ok(screen_y) = try_get_opt_finite_f64(scope, dict, "screenY", 0.0, ctx) else {
        return;
    };
    let Ok(page_x) = try_get_opt_finite_f64(scope, dict, "pageX", 0.0, ctx) else {
        return;
    };
    let Ok(page_y) = try_get_opt_finite_f64(scope, dict, "pageY", 0.0, ctx) else {
        return;
    };
    let Ok(radius_x) = try_get_opt_finite_f64(scope, dict, "radiusX", 0.0, ctx) else {
        return;
    };
    let Ok(radius_y) = try_get_opt_finite_f64(scope, dict, "radiusY", 0.0, ctx) else {
        return;
    };
    let Ok(rotation_angle) = try_get_opt_finite_f64(scope, dict, "rotationAngle", 0.0, ctx) else {
        return;
    };
    let Ok(force) = try_get_opt_finite_f64(scope, dict, "force", 0.0, ctx) else {
        return;
    };

    let this = args.this();
    set_private(scope, this, PRIV_TOUCH_TARGET, raw_target);
    let state = TouchState {
        identifier,
        screen_x,
        screen_y,
        client_x,
        client_y,
        page_x,
        page_y,
        radius_x: f64::from(radius_x as f32),
        radius_y: f64::from(radius_y as f32),
        rotation_angle: f64::from(rotation_angle as f32),
        force: f64::from(force as f32),
    };
    WebIdlStore::wrap(scope, this, InterfaceId::Touch, state);
}

fn touch_get_identifier<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<TouchState, _>(
        scope,
        args.this().into(),
        InterfaceId::Touch,
        |s| s.identifier,
    )
    .unwrap_or(0);
    rv.set_int32(v);
}

fn touch_get_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_TOUCH_TARGET);
    rv.set(val);
}

fn touch_get_f64(
    scope: &v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    mut rv: v8::ReturnValue,
    pick: fn(&TouchState) -> f64,
) {
    let v = WebIdlStore::with_state::<TouchState, _>(
        scope,
        args.this().into(),
        InterfaceId::Touch,
        pick,
    )
    .unwrap_or(0.0);
    rv.set_double(v);
}

fn touch_get_screen_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    touch_get_f64(scope, &args, rv, |s| s.screen_x);
}

fn touch_get_screen_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    touch_get_f64(scope, &args, rv, |s| s.screen_y);
}

fn touch_get_client_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    touch_get_f64(scope, &args, rv, |s| s.client_x);
}

fn touch_get_client_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    touch_get_f64(scope, &args, rv, |s| s.client_y);
}

fn touch_get_page_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    touch_get_f64(scope, &args, rv, |s| s.page_x);
}

fn touch_get_page_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    touch_get_f64(scope, &args, rv, |s| s.page_y);
}

fn touch_get_radius_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    touch_get_f64(scope, &args, rv, |s| s.radius_x);
}

fn touch_get_radius_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    touch_get_f64(scope, &args, rv, |s| s.radius_y);
}

fn touch_get_rotation_angle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    touch_get_f64(scope, &args, rv, |s| s.rotation_angle);
}

fn touch_get_force<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    touch_get_f64(scope, &args, rv, |s| s.force);
}

// ---------------------------------------------------------------------------
// TouchList (illegal constructor + indexed property interceptor)
// ---------------------------------------------------------------------------

fn tl_items_of<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    if !WebIdlStore::is_instance(scope, obj.into(), InterfaceId::TouchList) {
        return None;
    }
    let val = get_private(scope, obj, PRIV_TL_ITEMS).filter(|v| !v.is_undefined())?;
    v8::Local::<v8::Array>::try_from(val).ok()
}

fn new_touch_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Object>> {
    let arr = v8::Array::new_with_elements(scope, items);
    let obj = WebIdlStore::new_instance(scope, InterfaceId::TouchList, TouchListMarker)?;
    set_private(scope, obj, PRIV_TL_ITEMS, arr.into());
    Some(obj)
}

fn tl_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let len = tl_items_of(scope, args.this())
        .map(|a| a.length())
        .unwrap_or(0);
    rv.set_uint32(len);
}

fn tl_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'TouchList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(arr) = tl_items_of(scope, args.this()) else {
        return;
    };
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    if idx < arr.length() {
        if let Some(val) = arr.get_index(scope, idx) {
            rv.set(val);
            return;
        }
    }
    rv.set_null();
}

fn tl_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Some(arr) = tl_items_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    if index < arr.length() {
        if let Some(val) = arr.get_index(scope, index) {
            rv.set(val);
        }
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn tl_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Some(arr) = tl_items_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    if index < arr.length() {
        rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn tl_indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let Some(arr) = tl_items_of(scope, args.holder()) else {
        return;
    };
    let len = arr.length();
    let out = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let v = v8::Integer::new_from_unsigned(scope, i);
        out.set_index(scope, i, v.into());
    }
    rv.set(out);
}

/// Bind `TouchList.prototype[Symbol.iterator] = Array.prototype[Symbol.iterator]`
/// in the current context (main window and child iframe realms).
fn bind_touch_list_iterator(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(arr_ctor) =
        get_prop(scope, global, "Array").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(arr_proto) = get_prop(scope, arr_ctor, "prototype")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::TouchList) else {
        return;
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    if let Some(arr_iter) = arr_proto.get(scope, sym_iter.into()) {
        let _ = proto.define_own_property(
            scope,
            sym_iter.into(),
            arr_iter,
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
}

// ---------------------------------------------------------------------------
// TouchEvent (inherits UIEvent)
// ---------------------------------------------------------------------------

fn parse_touch_list_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: Option<v8::Local<v8::Object>>,
    field: &str,
) -> Result<v8::Local<'s, v8::Object>, ()> {
    let Some(d) = dict else {
        return new_touch_list(scope, &[]).ok_or(());
    };
    let raw = try_get_prop(scope, d, field)?;
    if raw.is_undefined() {
        return new_touch_list(scope, &[]).ok_or(());
    }
    let ctx = format!(
        "Failed to construct 'TouchEvent': Failed to read the '{field}' property from 'TouchEventInit'"
    );
    let items = read_webidl_sequence(scope, raw, &ctx)?;
    for &item in &items {
        if !WebIdlStore::is_instance(scope, item, InterfaceId::Touch) {
            throw_type_error(
                scope,
                &format!("{ctx}: Failed to convert value to 'Touch'."),
            );
            return Err(());
        }
    }
    new_touch_list(scope, &items).ok_or(())
}

fn touch_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "TouchEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let this = args.this();
    if init_ui_event_fields(scope, this, dict, "TouchEvent").is_err() {
        return;
    }
    let Ok(mod_mask) = parse_modifier_mask(scope, dict) else {
        return;
    };
    let Ok(touches) = parse_touch_list_field(scope, dict, "touches") else {
        return;
    };
    let Ok(target_touches) = parse_touch_list_field(scope, dict, "targetTouches") else {
        return;
    };
    let Ok(changed_touches) = parse_touch_list_field(scope, dict, "changedTouches") else {
        return;
    };

    set_priv_u32(scope, this, PRIV_MOD_MASK, mod_mask);
    set_private(scope, this, PRIV_TE_TOUCHES, touches.into());
    set_private(scope, this, PRIV_TE_TARGET_TOUCHES, target_touches.into());
    set_private(scope, this, PRIV_TE_CHANGED_TOUCHES, changed_touches.into());
    wrap_event_state(
        scope,
        this,
        InterfaceId::TouchEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn te_get_touches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_TE_TOUCHES);
    rv.set(val);
}

fn te_get_target_touches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_TE_TARGET_TOUCHES);
    rv.set(val);
}

fn te_get_changed_touches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_TE_CHANGED_TOUCHES);
    rv.set(val);
}

fn te_get_alt_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_ALT) != 0);
}

fn te_get_meta_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_META) != 0);
}

fn te_get_ctrl_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_CTRL) != 0);
}

fn te_get_shift_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool((get_priv_u32(scope, args.this(), PRIV_MOD_MASK, 0) & MOD_SHIFT) != 0);
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Touch, touch_ctor, 1)
        .getter("identifier", touch_get_identifier)
        .getter("target", touch_get_target)
        .getter("screenX", touch_get_screen_x)
        .getter("screenY", touch_get_screen_y)
        .getter("clientX", touch_get_client_x)
        .getter("clientY", touch_get_client_y)
        .getter("pageX", touch_get_page_x)
        .getter("pageY", touch_get_page_y)
        .getter("radiusX", touch_get_radius_x)
        .getter("radiusY", touch_get_radius_y)
        .getter("rotationAngle", touch_get_rotation_angle)
        .getter("force", touch_get_force)
        .finish();

    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(tl_indexed_getter)
        .query(tl_indexed_query)
        .enumerator(tl_indexed_enumerator);

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::TouchList)
        .getter("length", tl_get_length)
        .method("item", tl_item, 1)
        .indexed_property_handler(indexed_cfg)
        .finish();

    bind_touch_list_iterator(scope);
    WebIdlStore::register_context_hook(scope, bind_touch_list_iterator);

    InterfaceBuilder::new(scope, InterfaceId::TouchEvent, touch_event_ctor, 1)
        .inherit(InterfaceId::UiEvent)
        .getter("touches", te_get_touches)
        .getter("targetTouches", te_get_target_touches)
        .getter("changedTouches", te_get_changed_touches)
        .getter("altKey", te_get_alt_key)
        .getter("metaKey", te_get_meta_key)
        .getter("ctrlKey", te_get_ctrl_key)
        .getter("shiftKey", te_get_shift_key)
        .finish();
}
