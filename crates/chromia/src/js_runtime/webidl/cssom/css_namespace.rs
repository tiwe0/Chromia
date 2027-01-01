//! Full Chrome 160 `window.CSS` namespace:
//! - `CSS.registerProperty(definition)` (CSS Properties & Values Level 1)
//! - `CSS.escape(ident)` (W3C CSSOM §2.1)
//! - `CSS.supports(conditionText)` & `CSS.supports(property, value)`
//! - All 63 Chrome CSS Typed OM unit factories (`CSS.px`, `CSS.percent`,
//!   `CSS.number`, `CSS.lh`, `CSS.cqw`, `CSS.Hz`, `CSS.dppx`, `CSS.fr`, ...)
//! - Lazy `[SameObject]` `CSS.highlights` (`HighlightRegistry` Map-like) &
//!   `CSS.paintWorklet` (`Worklet` with `addModule`)
//!
//! Zero `v8::Global` GC cycles: all per-context state (registered properties,
//! `highlights`, `paintWorklet`) lives in `v8::Private` slots on `globalThis`
//! or the instances themselves and clears cleanly in `reset_css_namespace`.

use super::css_highlights::{
    css_get_highlights, css_get_paint_worklet, reset_highlights_and_worklet,
};
use super::css_supports::{
    css_escape_ident, eval_css_supports_condition, eval_css_supports_pair,
    validate_custom_property_name, validate_property_initial_value, validate_property_syntax,
};
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{
    define_on_global, delete_private, get_or_create_global_private_map, get_private, get_prop,
    set_private, throw_dom_exception, throw_type_error, to_rust_string, try_get_opt_bool,
    try_get_opt_string, v8_str,
};
use deno_core::{JsRuntime, v8};

const PRIV_CSS_REGISTERED_PROPS: &str = "__bo_css_registered_props__";
const PRIV_UNIT_VALUE: &str = "__bo_css_unit_value__";
const PRIV_UNIT_NAME: &str = "__bo_css_unit_name__";
const PRIV_UNIT_PROTO_WIRED: &str = "__bo_css_unit_proto_wired__";

/// Registered custom property metadata stored by `CSS.registerProperty()`.
#[derive(Debug, Clone)]
pub(super) struct RegisteredPropDef {
    pub inherits: bool,
    pub initial_value: Option<String>,
}

/// All 63 Chrome CSS Typed OM unit factories `(method_name, canonical_unit)`.
const CSS_UNIT_FACTORIES: &[(&str, &str)] = &[
    ("Hz", "hz"),
    ("Q", "q"),
    ("cap", "cap"),
    ("ch", "ch"),
    ("cm", "cm"),
    ("cqb", "cqb"),
    ("cqh", "cqh"),
    ("cqi", "cqi"),
    ("cqmax", "cqmax"),
    ("cqmin", "cqmin"),
    ("cqw", "cqw"),
    ("deg", "deg"),
    ("dpcm", "dpcm"),
    ("dpi", "dpi"),
    ("dppx", "dppx"),
    ("dvb", "dvb"),
    ("dvh", "dvh"),
    ("dvi", "dvi"),
    ("dvmax", "dvmax"),
    ("dvmin", "dvmin"),
    ("dvw", "dvw"),
    ("em", "em"),
    ("ex", "ex"),
    ("fr", "fr"),
    ("grad", "grad"),
    ("ic", "ic"),
    ("in", "in"),
    ("kHz", "khz"),
    ("lh", "lh"),
    ("lvb", "lvb"),
    ("lvh", "lvh"),
    ("lvi", "lvi"),
    ("lvmax", "lvmax"),
    ("lvmin", "lvmin"),
    ("lvw", "lvw"),
    ("mm", "mm"),
    ("ms", "ms"),
    ("number", "number"),
    ("pc", "pc"),
    ("percent", "percent"),
    ("pt", "pt"),
    ("px", "px"),
    ("rad", "rad"),
    ("rcap", "rcap"),
    ("rch", "rch"),
    ("rem", "rem"),
    ("rex", "rex"),
    ("ric", "ric"),
    ("rlh", "rlh"),
    ("s", "s"),
    ("svb", "svb"),
    ("svh", "svh"),
    ("svi", "svi"),
    ("svmax", "svmax"),
    ("svmin", "svmin"),
    ("svw", "svw"),
    ("turn", "turn"),
    ("vb", "vb"),
    ("vh", "vh"),
    ("vi", "vi"),
    ("vmax", "vmax"),
    ("vmin", "vmin"),
    ("vw", "vw"),
    ("x", "dppx"),
];

// ---------------------------------------------------------------------------
// Per-context registered custom property registry (`CSS.registerProperty`)
// ---------------------------------------------------------------------------

pub(super) fn lookup_registered_property(
    scope: &mut v8::PinScope,
    name: &str,
) -> Option<RegisteredPropDef> {
    let global = scope.get_current_context().global(scope);
    let map = get_private(scope, global, PRIV_CSS_REGISTERED_PROPS)
        .and_then(|v| v8::Local::<v8::Map>::try_from(v).ok())?;
    let key = v8_str(scope, name)?;
    let entry = map.get(scope, key.into())?;
    let arr = v8::Local::<v8::Array>::try_from(entry).ok()?;
    let inherits = arr
        .get_index(scope, 0)
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    let initial_value = arr
        .get_index(scope, 1)
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(scope));
    Some(RegisteredPropDef {
        inherits,
        initial_value,
    })
}

pub(super) fn list_registered_property_names(scope: &mut v8::PinScope) -> Vec<String> {
    let global = scope.get_current_context().global(scope);
    let Some(map) = get_private(scope, global, PRIV_CSS_REGISTERED_PROPS)
        .and_then(|v| v8::Local::<v8::Map>::try_from(v).ok())
    else {
        return Vec::new();
    };
    let arr = map.as_array(scope);
    let len = arr.length();
    let mut names = Vec::with_capacity((len / 2) as usize);
    let mut i = 0;
    while i < len {
        if let Some(k) = arr.get_index(scope, i) {
            names.push(k.to_rust_string_lossy(scope));
        }
        i += 2;
    }
    names
}

fn css_register_property_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'registerProperty' on 'CSS': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(def) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'registerProperty' on 'CSS': parameter 1 is not of type 'PropertyDefinition'.",
        );
        return;
    };

    let Ok(name_opt) = try_get_opt_string(scope, def, "name") else {
        return;
    };
    let Some(name) = name_opt else {
        throw_type_error(
            scope,
            "Failed to execute 'registerProperty' on 'CSS': Failed to read the 'name' property from 'PropertyDefinition': Required member is undefined.",
        );
        return;
    };
    if !validate_custom_property_name(&name) {
        throw_dom_exception(
            scope,
            "Failed to execute 'registerProperty' on 'CSS': Custom property names must start with '--'.",
            "SyntaxError",
        );
        return;
    }

    let Ok(inherits_opt) = try_get_opt_bool(scope, def, "inherits") else {
        return;
    };
    let Some(inherits) = inherits_opt else {
        throw_type_error(
            scope,
            "Failed to execute 'registerProperty' on 'CSS': Failed to read the 'inherits' property from 'PropertyDefinition': Required member is undefined.",
        );
        return;
    };

    let Ok(syntax_opt) = try_get_opt_string(scope, def, "syntax") else {
        return;
    };
    let raw_syntax = syntax_opt.as_deref().unwrap_or("*");
    let syntax = match validate_property_syntax(raw_syntax) {
        Ok(s) => s,
        Err(msg) => {
            throw_dom_exception(
                scope,
                &format!("Failed to execute 'registerProperty' on 'CSS': {msg}"),
                "SyntaxError",
            );
            return;
        }
    };

    let Ok(initial_opt) = try_get_opt_string(scope, def, "initialValue") else {
        return;
    };
    if syntax != "*" && initial_opt.is_none() {
        throw_dom_exception(
            scope,
            "Failed to execute 'registerProperty' on 'CSS': An initial value must be provided if the syntax is not the universal syntax definition.",
            "SyntaxError",
        );
        return;
    }
    if let Some(ref iv) = initial_opt
        && !validate_property_initial_value(&syntax, iv)
    {
        throw_dom_exception(
            scope,
            "Failed to execute 'registerProperty' on 'CSS': The initial value provided does not parse for the given syntax.",
            "SyntaxError",
        );
        return;
    }

    let Some(map) = get_or_create_global_private_map(scope, PRIV_CSS_REGISTERED_PROPS) else {
        return;
    };
    let Some(name_v8) = v8_str(scope, &name) else {
        return;
    };
    if map.has(scope, name_v8.into()).unwrap_or(false) {
        throw_dom_exception(
            scope,
            "Failed to execute 'registerProperty' on 'CSS': The name provided has already been registered.",
            "InvalidModificationError",
        );
        return;
    }

    let inh_v = v8::Boolean::new(scope, inherits);
    let iv_v: v8::Local<v8::Value> = match initial_opt {
        Some(ref iv) => v8_str(scope, iv.trim())
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into()),
        None => v8::undefined(scope).into(),
    };
    let syn_v: v8::Local<v8::Value> = v8_str(scope, &syntax)
        .map(Into::into)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let entry = v8::Array::new_with_elements(scope, &[inh_v.into(), iv_v, syn_v]);
    let _ = map.set(scope, name_v8.into(), entry.into());
    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    if let Some(ds) = op_state.try_borrow_mut::<DomState>() {
        ds.bump_computed_style_epoch();
    }
}

// ---------------------------------------------------------------------------
// `CSS.escape` & `CSS.supports`
// ---------------------------------------------------------------------------

fn css_escape_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'escape' on 'CSS': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let escaped = css_escape_ident(&raw);
    if let Some(s) = v8_str(scope, &escaped) {
        rv.set(s.into());
    }
}

fn css_supports_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'supports' on 'CSS': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(first) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(second) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        rv.set_bool(eval_css_supports_pair(&first, &second));
    } else {
        rv.set_bool(eval_css_supports_condition(&first));
    }
}

// ---------------------------------------------------------------------------
// CSS Typed OM `CSSUnitValue` factories (63 Chrome units)
// ---------------------------------------------------------------------------

fn format_css_number(val: f64) -> String {
    if val == 0.0 {
        return "0".to_string();
    }
    if val.fract() == 0.0 && val.abs() < 1e15 {
        format!("{:.0}", val)
    } else {
        format!("{val}")
    }
}

fn css_unit_get_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(v) = get_private(scope, this, PRIV_UNIT_VALUE).filter(|v| v.is_number()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(v);
}

fn css_unit_set_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if !get_private(scope, this, PRIV_UNIT_VALUE).is_some_and(|v| v.is_number()) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    if !n.is_finite() {
        throw_type_error(
            scope,
            "Failed to set the 'value' property on 'CSSUnitValue': The provided double value is non-finite.",
        );
        return;
    }
    let num = v8::Number::new(scope, n);
    set_private(scope, this, PRIV_UNIT_VALUE, num.into());
}

fn css_unit_get_unit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(u) = get_private(scope, this, PRIV_UNIT_NAME).filter(|v| v.is_string()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(u);
}

fn css_unit_to_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(val) = get_private(scope, this, PRIV_UNIT_VALUE)
        .filter(|v| v.is_number())
        .and_then(|v| v.number_value(scope))
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let unit = get_private(scope, this, PRIV_UNIT_NAME)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let num_str = format_css_number(val);
    let formatted = match unit.as_str() {
        "number" => num_str,
        "percent" => format!("{num_str}%"),
        other => format!("{num_str}{other}"),
    };
    if let Some(s) = v8_str(scope, &formatted) {
        rv.set(s.into());
    }
}

fn ensure_css_unit_value_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let ctor = get_prop(scope, global, "CSSUnitValue")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let proto = get_prop(scope, ctor, "prototype")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    if !get_private(scope, proto, PRIV_UNIT_PROTO_WIRED).is_some_and(|v| v.is_true()) {
        define_getter_setter(
            scope,
            proto,
            "value",
            css_unit_get_value,
            css_unit_set_value,
        );
        define_getter(scope, proto, "unit", css_unit_get_unit);
        define_obj_method(scope, proto, "toString", 0, css_unit_to_string);
        let mark = v8::Boolean::new(scope, true);
        set_private(scope, proto, PRIV_UNIT_PROTO_WIRED, mark.into());
    }
    Some(proto)
}

fn css_unit_factory_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let unit = args.data().to_rust_string_lossy(scope);
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{unit}' on 'CSS': 1 argument required, but only 0 present."
            ),
        );
        return;
    }
    let Some(num) = args.get(0).number_value(scope) else {
        return;
    };
    if !num.is_finite() {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{unit}' on 'CSS': The provided double value is non-finite."
            ),
        );
        return;
    }
    let obj = v8::Object::new(scope);
    if let Some(proto) = ensure_css_unit_value_proto(scope) {
        let _ = obj.set_prototype(scope, proto.into());
    }
    let num_v = v8::Number::new(scope, num);
    set_private(scope, obj, PRIV_UNIT_VALUE, num_v.into());
    if let Some(unit_v) = v8_str(scope, &unit) {
        set_private(scope, obj, PRIV_UNIT_NAME, unit_v.into());
    }
    rv.set(obj.into());
}

// ---------------------------------------------------------------------------
// Property definition helpers & namespace installer
// ---------------------------------------------------------------------------

pub(super) fn define_obj_method(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    name: &str,
    length: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(func) = v8::Function::builder(cb)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(k) = v8_str(scope, name) {
        func.set_name(k);
        let _ =
            target.define_own_property(scope, k.into(), func.into(), v8::PropertyAttribute::NONE);
    }
}

pub(super) fn define_getter(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    name: &str,
    get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(getter) = v8::Function::builder(get_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gn) = v8_str(scope, &format!("get {name}")) {
        getter.set_name(gn);
    }
    if let Some(k) = v8_str(scope, name) {
        let mut desc =
            v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
        desc.set_enumerable(true);
        desc.set_configurable(true);
        let _ = target.define_property(scope, k.into(), &desc);
    }
}

fn define_getter_setter(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    name: &str,
    get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    set_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(getter) = v8::Function::builder(get_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gn) = v8_str(scope, &format!("get {name}")) {
        getter.set_name(gn);
    }
    let Some(setter) = v8::Function::builder(set_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(sn) = v8_str(scope, &format!("set {name}")) {
        setter.set_name(sn);
    }
    if let Some(k) = v8_str(scope, name) {
        let mut desc = v8::PropertyDescriptor::new_from_get_set(getter.into(), setter.into());
        desc.set_enumerable(true);
        desc.set_configurable(true);
        let _ = target.define_property(scope, k.into(), &desc);
    }
}

/// Install the complete Chrome 160 `window.CSS` namespace on the current realm.
pub(crate) fn install_css_namespace(scope: &mut v8::PinScope) {
    let css = v8::Object::new(scope);
    let tag_sym = v8::Symbol::get_to_string_tag(scope);
    if let Some(tag) = v8_str(scope, "CSS") {
        let _ = css.define_own_property(
            scope,
            tag_sym.into(),
            tag.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }

    define_obj_method(scope, css, "registerProperty", 1, css_register_property_cb);
    define_obj_method(scope, css, "escape", 1, css_escape_cb);
    define_obj_method(scope, css, "supports", 1, css_supports_cb);
    define_getter(scope, css, "highlights", css_get_highlights);
    define_getter(scope, css, "paintWorklet", css_get_paint_worklet);

    for &(method_name, unit_name) in CSS_UNIT_FACTORIES {
        let Some(unit_v) = v8_str(scope, unit_name) else {
            continue;
        };
        let Some(func) = v8::Function::builder(css_unit_factory_cb)
            .length(1)
            .data(unit_v.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        else {
            continue;
        };
        if let Some(k) = v8_str(scope, method_name) {
            func.set_name(k);
            let _ =
                css.define_own_property(scope, k.into(), func.into(), v8::PropertyAttribute::NONE);
        }
    }

    define_on_global(scope, "CSS", css.into());
}

/// Reset per-context `CSS.registerProperty`, `CSS.highlights`, and
/// `CSS.paintWorklet` caches on warm page reuse (`Page::reset_for_reuse`).
pub(super) fn reset_css_namespace(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_CSS_REGISTERED_PROPS);
    reset_highlights_and_worklet(scope);
    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    if let Some(ds) = op_state.try_borrow_mut::<DomState>() {
        ds.bump_computed_style_epoch();
    }
}
