//! Compact table-driven HTML/SVG IDL attribute reflection on [`InterfaceBuilder`].
//!
//! Replaces per-attribute boilerplate callbacks with a single set of generic
//! V8 `FunctionTemplate` getter/setter callbacks parameterized via template
//! `data` (`v8::String`), preserving genuine V8 `[native code]`, `v8::Signature`
//! receiver brand checks (`Illegal invocation`), and zero `v8::Global` roots.

use super::{
    get_private, get_prop, set_private, throw_type_error, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::collections::new_dom_token_list;
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, has_attr, with_dom, with_dom_state};
use crate::js_runtime::webidl::dom::element_attrs::{
    remove_attribute_internal, set_attribute_internal,
};
use crate::js_runtime::webidl::dom::try_node_id;
use deno_core::v8;

/// Reflection semantics for a reflected HTML/SVG IDL attribute (WHATWG HTML §2.6.10).
#[derive(Debug, Clone, Copy)]
pub enum ReflectKind {
    /// String reflection: `getAttribute(attr) ?? ""`.
    Str,
    /// String reflection with fallback when attribute is missing.
    StrDefault(&'static str),
    /// URL reflection: resolves non-empty attribute against current base URL.
    Url,
    /// Boolean attribute reflection: `hasAttribute(attr)` / `setAttribute(attr, "")` / `removeAttribute`.
    Bool,
    /// Nullable string reflection: `getAttribute(attr)` (`null` if missing; setting `null`/`undefined` removes).
    NullableStr,
    /// Signed 32-bit integer reflection (`long`) with fallback default.
    Long(i32),
    /// Non-negative 32-bit integer reflection (`unsigned long`, negative clamped to `0`) with default.
    ULong(u32),
    /// Positive 32-bit integer reflection (`unsigned long`, limited to `> 0`) with default.
    PosULong(u32),
    /// Finite `f64` reflection (`double`) with default.
    Double(f64),
    /// `[SameObject, PutForwards=value]` `DOMTokenList` reflection cached in a `v8::Private` slot.
    TokenList,
}

/// Declarative entry describing one reflected IDL attribute on a native DOM element.
#[derive(Debug, Clone, Copy)]
pub struct ReflectAttr {
    pub prop: &'static str,
    pub attr: &'static str,
    pub kind: ReflectKind,
}

impl ReflectAttr {
    pub const fn str(prop: &'static str) -> Self {
        Self {
            prop,
            attr: prop,
            kind: ReflectKind::Str,
        }
    }

    pub const fn str_attr(prop: &'static str, attr: &'static str) -> Self {
        Self {
            prop,
            attr,
            kind: ReflectKind::Str,
        }
    }

    pub const fn str_default(prop: &'static str, attr: &'static str, dflt: &'static str) -> Self {
        Self {
            prop,
            attr,
            kind: ReflectKind::StrDefault(dflt),
        }
    }

    pub const fn url(prop: &'static str) -> Self {
        Self {
            prop,
            attr: prop,
            kind: ReflectKind::Url,
        }
    }

    pub const fn url_attr(prop: &'static str, attr: &'static str) -> Self {
        Self {
            prop,
            attr,
            kind: ReflectKind::Url,
        }
    }

    pub const fn bool(prop: &'static str) -> Self {
        Self {
            prop,
            attr: prop,
            kind: ReflectKind::Bool,
        }
    }

    pub const fn bool_attr(prop: &'static str, attr: &'static str) -> Self {
        Self {
            prop,
            attr,
            kind: ReflectKind::Bool,
        }
    }

    pub const fn nullable_str(prop: &'static str, attr: &'static str) -> Self {
        Self {
            prop,
            attr,
            kind: ReflectKind::NullableStr,
        }
    }

    pub const fn long(prop: &'static str, attr: &'static str, dflt: i32) -> Self {
        Self {
            prop,
            attr,
            kind: ReflectKind::Long(dflt),
        }
    }

    pub const fn ulong(prop: &'static str, attr: &'static str, dflt: u32) -> Self {
        Self {
            prop,
            attr,
            kind: ReflectKind::ULong(dflt),
        }
    }

    pub const fn pos_ulong(prop: &'static str, attr: &'static str, dflt: u32) -> Self {
        Self {
            prop,
            attr,
            kind: ReflectKind::PosULong(dflt),
        }
    }

    pub const fn double(prop: &'static str, attr: &'static str, dflt: f64) -> Self {
        Self {
            prop,
            attr,
            kind: ReflectKind::Double(dflt),
        }
    }

    pub const fn token_list(prop: &'static str, attr: &'static str) -> Self {
        Self {
            prop,
            attr,
            kind: ReflectKind::TokenList,
        }
    }
}

/// Resolve an attribute URL string against the current context's `location.href`
/// (falling back to `DomState.base_url`), returning `""` when empty.
pub fn resolve_reflected_url(scope: &mut v8::PinScope, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let global = scope.get_current_context().global(scope);
    let base_href = {
        v8::tc_scope!(let tc, scope);
        get_prop(tc, global, "location")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .and_then(|loc| get_prop(tc, loc, "href"))
            .and_then(|v| v.to_string(tc))
            .map(|s| s.to_rust_string_lossy(tc))
            .filter(|s| !s.is_empty() && s != "about:blank")
    }
    .or_else(|| with_dom_state(scope, |ds| ds.base_url.as_ref().map(|u| u.to_string())).flatten());

    if let Some(base) = base_href {
        if let Ok(base_url) = url::Url::parse(&base) {
            if let Ok(joined) = base_url.join(trimmed) {
                return joined.into();
            }
        }
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        return parsed.into();
    }
    raw.to_string()
}

/// Parse an HTML signed integer per WHATWG HTML §2.4.4.2.
pub fn parse_html_i32(raw: &str) -> Option<i32> {
    let s = raw.trim_start();
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let val = digits.parse::<i64>().ok()?;
    let signed = if neg { -val } else { val };
    i32::try_from(signed).ok()
}

/// Parse an HTML non-negative integer per WHATWG HTML §2.4.4.2.
pub fn parse_html_u32(raw: &str) -> Option<u32> {
    let s = raw.trim_start();
    let rest = s.strip_prefix('+').unwrap_or(s);
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok()
}

/// Parse a leading HTML floating-point number.
pub fn parse_html_f64(raw: &str) -> Option<f64> {
    raw.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

fn data_str(scope: &v8::PinScope, data: v8::Local<v8::Value>) -> String {
    data.to_rust_string_lossy(scope)
}

fn split_attr_default(encoded: &str) -> (&str, &str) {
    encoded.split_once('\0').unwrap_or((encoded, ""))
}

fn reflect_get_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let attr = data_str(scope, args.data());
    let val = with_dom(scope, |dom| get_attr(dom, id, &attr))
        .flatten()
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn reflect_set_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let attr = data_str(scope, args.data());
    set_attribute_internal(scope, this, id, &attr, val);
}

fn reflect_get_str_default<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let encoded = data_str(scope, args.data());
    let (attr, dflt) = split_attr_default(&encoded);
    let val = with_dom(scope, |dom| get_attr(dom, id, attr))
        .flatten()
        .unwrap_or_else(|| dflt.to_string());
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn reflect_get_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let attr = data_str(scope, args.data());
    let raw = with_dom(scope, |dom| get_attr(dom, id, &attr))
        .flatten()
        .unwrap_or_default();
    let resolved = resolve_reflected_url(scope, &raw);
    if let Some(s) = v8_str(scope, &resolved) {
        rv.set(s.into());
    }
}

fn reflect_get_bool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let attr = data_str(scope, args.data());
    let present = with_dom(scope, |dom| has_attr(dom, id, &attr)).unwrap_or(false);
    rv.set_bool(present);
}

fn reflect_set_bool<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let attr = data_str(scope, args.data());
    if args.get(0).boolean_value(scope) {
        set_attribute_internal(scope, this, id, &attr, String::new());
    } else {
        let _ = remove_attribute_internal(scope, this, id, &attr);
    }
}

fn reflect_get_nullable_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let attr = data_str(scope, args.data());
    match with_dom(scope, |dom| get_attr(dom, id, &attr)).flatten() {
        Some(v) => {
            if let Some(s) = v8_str(scope, &v) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

fn reflect_set_nullable_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let attr = data_str(scope, args.data());
    let v = args.get(0);
    if v.is_null_or_undefined() {
        let _ = remove_attribute_internal(scope, this, id, &attr);
    } else if let Some(s) = to_rust_string(scope, v) {
        set_attribute_internal(scope, this, id, &attr, s);
    }
}

fn reflect_get_long<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let encoded = data_str(scope, args.data());
    let (attr, dflt_s) = split_attr_default(&encoded);
    let dflt = dflt_s.parse::<i32>().unwrap_or(0);
    let val = with_dom(scope, |dom| get_attr(dom, id, attr))
        .flatten()
        .as_deref()
        .and_then(parse_html_i32)
        .unwrap_or(dflt);
    rv.set_int32(val);
}

fn reflect_set_long<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(n) = args.get(0).int32_value(scope) else {
        return;
    };
    let encoded = data_str(scope, args.data());
    let (attr, _) = split_attr_default(&encoded);
    set_attribute_internal(scope, this, id, attr, n.to_string());
}

fn reflect_get_ulong<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let encoded = data_str(scope, args.data());
    let (attr, dflt_s) = split_attr_default(&encoded);
    let dflt = dflt_s.parse::<u32>().unwrap_or(0);
    let val = with_dom(scope, |dom| get_attr(dom, id, attr))
        .flatten()
        .as_deref()
        .and_then(parse_html_u32)
        .unwrap_or(dflt);
    rv.set_uint32(val);
}

fn reflect_set_ulong<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(raw) = args.get(0).number_value(scope) else {
        return;
    };
    let encoded = data_str(scope, args.data());
    let (attr, _) = split_attr_default(&encoded);
    let n = if raw.is_finite() && raw >= 0.0 {
        (raw.trunc() as u64).min(u32::MAX as u64) as u32
    } else {
        0
    };
    set_attribute_internal(scope, this, id, attr, n.to_string());
}

fn reflect_get_pos_ulong<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let encoded = data_str(scope, args.data());
    let (attr, dflt_s) = split_attr_default(&encoded);
    let dflt = dflt_s.parse::<u32>().unwrap_or(1).max(1);
    let val = with_dom(scope, |dom| get_attr(dom, id, attr))
        .flatten()
        .as_deref()
        .and_then(parse_html_u32)
        .filter(|&v| v > 0)
        .unwrap_or(dflt);
    rv.set_uint32(val);
}

fn reflect_set_pos_ulong<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(raw) = args.get(0).number_value(scope) else {
        return;
    };
    let encoded = data_str(scope, args.data());
    let (attr, dflt_s) = split_attr_default(&encoded);
    let dflt = dflt_s.parse::<u32>().unwrap_or(1).max(1);
    let n = if raw.is_finite() && raw >= 1.0 {
        (raw.trunc() as u64).min(u32::MAX as u64) as u32
    } else {
        dflt
    };
    set_attribute_internal(scope, this, id, attr, n.to_string());
}

fn reflect_get_double<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let encoded = data_str(scope, args.data());
    let (attr, dflt_s) = split_attr_default(&encoded);
    let dflt = dflt_s.parse::<f64>().unwrap_or(0.0);
    let val = with_dom(scope, |dom| get_attr(dom, id, attr))
        .flatten()
        .as_deref()
        .and_then(parse_html_f64)
        .unwrap_or(dflt);
    rv.set_double(val);
}

fn reflect_set_double<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    if !v.is_finite() {
        throw_type_error(scope, "The provided double value is non-finite.");
        return;
    }
    let encoded = data_str(scope, args.data());
    let (attr, _) = split_attr_default(&encoded);
    set_attribute_internal(scope, this, id, attr, v.to_string());
}

fn reflect_get_token_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let attr = data_str(scope, args.data());
    let priv_key = format!("__bo_dtl_{attr}__");
    if let Some(existing) = get_private(scope, this, &priv_key) {
        if !existing.is_undefined() {
            rv.set(existing);
            return;
        }
    }
    if let Some(list) = new_dom_token_list(scope, id, &attr) {
        set_private(scope, this, &priv_key, list.into());
        rv.set(list.into());
    }
}

impl<'s, 'p, 'i> InterfaceBuilder<'s, 'p, 'i> {
    /// Register a slice of declarative reflected HTML/SVG IDL attributes onto
    /// this interface's prototype with genuine V8 `FunctionTemplate` +
    /// `v8::Signature` receiver brand checks and Chrome-exact `get`/`set` names.
    pub fn reflect_attrs(mut self, specs: &[ReflectAttr]) -> Self {
        for spec in specs {
            self = match spec.kind {
                ReflectKind::Str => self.getter_setter_with_data(
                    spec.prop,
                    spec.attr,
                    reflect_get_str,
                    reflect_set_str,
                ),
                ReflectKind::StrDefault(d) => {
                    let enc = format!("{}\0{d}", spec.attr);
                    self.getter_setter_with_data(
                        spec.prop,
                        &enc,
                        reflect_get_str_default,
                        reflect_set_str_encoded,
                    )
                }
                ReflectKind::Url => self.getter_setter_with_data(
                    spec.prop,
                    spec.attr,
                    reflect_get_url,
                    reflect_set_str,
                ),
                ReflectKind::Bool => self.getter_setter_with_data(
                    spec.prop,
                    spec.attr,
                    reflect_get_bool,
                    reflect_set_bool,
                ),
                ReflectKind::NullableStr => self.getter_setter_with_data(
                    spec.prop,
                    spec.attr,
                    reflect_get_nullable_str,
                    reflect_set_nullable_str,
                ),
                ReflectKind::Long(d) => {
                    let enc = format!("{}\0{d}", spec.attr);
                    self.getter_setter_with_data(
                        spec.prop,
                        &enc,
                        reflect_get_long,
                        reflect_set_long,
                    )
                }
                ReflectKind::ULong(d) => {
                    let enc = format!("{}\0{d}", spec.attr);
                    self.getter_setter_with_data(
                        spec.prop,
                        &enc,
                        reflect_get_ulong,
                        reflect_set_ulong,
                    )
                }
                ReflectKind::PosULong(d) => {
                    let enc = format!("{}\0{d}", spec.attr);
                    self.getter_setter_with_data(
                        spec.prop,
                        &enc,
                        reflect_get_pos_ulong,
                        reflect_set_pos_ulong,
                    )
                }
                ReflectKind::Double(d) => {
                    let enc = format!("{}\0{d}", spec.attr);
                    self.getter_setter_with_data(
                        spec.prop,
                        &enc,
                        reflect_get_double,
                        reflect_set_double,
                    )
                }
                ReflectKind::TokenList => self.getter_setter_with_data(
                    spec.prop,
                    spec.attr,
                    reflect_get_token_list,
                    reflect_set_str,
                ),
            };
        }
        self
    }

    fn getter_setter_with_data(
        self,
        name: &str,
        data_text: &str,
        get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
        set_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    ) -> Self {
        let Some(data_v) = v8::String::new(self.scope, data_text) else {
            return self;
        };
        let getter = v8::FunctionTemplate::builder(get_cb)
            .length(0)
            .data(data_v.into())
            .signature(self.sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(gname) = v8::String::new(self.scope, &format!("get {name}")) {
            getter.set_class_name(gname);
        }
        let setter = v8::FunctionTemplate::builder(set_cb)
            .length(1)
            .data(data_v.into())
            .signature(self.sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(sname) = v8::String::new(self.scope, &format!("set {name}")) {
            setter.set_class_name(sname);
        }
        if let Some(key) = v8::String::new(self.scope, name) {
            self.tmpl
                .prototype_template(self.scope)
                .set_accessor_property(
                    key.into(),
                    Some(getter),
                    Some(setter),
                    v8::PropertyAttribute::NONE,
                );
        }
        self
    }
}

fn reflect_set_str_encoded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let encoded = data_str(scope, args.data());
    let (attr, _) = split_attr_default(&encoded);
    set_attribute_internal(scope, this, id, attr, val);
}
