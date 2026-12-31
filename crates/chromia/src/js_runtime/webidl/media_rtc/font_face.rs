//! Native V8 `FontFace` (`200`, `[Exposed=(Window,Worker)]`, ctor len 2) and
//! `FontFaceSetLoadEvent` (`202`, `[Exposed=Window]`, ctor len 1, parent
//! `Event`).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - `FontFace.loaded` promise and `FontFaceSetLoadEvent.fontfaces` array live
//!   in `v8::Private` slots traced directly by V8's GC.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::font_face_set::is_system_font_installed;
use super::shared::{make_rejected_dom_error, make_rejected_type_error, read_os_name};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, delete_private, get_private, get_prop, make_resolved_promise,
    require_construct_call, set_private, throw_type_error, to_rust_string, try_get_opt_bool,
    try_get_opt_string, try_get_prop, v8_str,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::events::{EventExtra, EventState, current_timestamp};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const MAX_FONT_BUFFER_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_FONT_FACES: usize = 4_096;

const PRIV_FF_LOADED_PROM: &str = "__bo_ff_loaded_prom__";
const PRIV_FF_LOADED_RESOLVER: &str = "__bo_ff_loaded_resolver__";
const PRIV_FFSLE_FACES: &str = "__bo_ffsle_faces__";

/// Internal mutable state backing a native `FontFace` instance.
pub(super) struct FontFaceState {
    pub(super) family: String,
    /// CSS font `src` descriptor string (`None` when constructed from binary
    /// `ArrayBuffer` / `ArrayBufferView`).
    pub(super) source: Option<String>,
    pub(super) style: String,
    pub(super) weight: String,
    pub(super) stretch: String,
    pub(super) unicode_range: String,
    pub(super) variant: String,
    pub(super) feature_settings: String,
    pub(super) variation_settings: String,
    pub(super) display: String,
    pub(super) ascent_override: String,
    pub(super) descent_override: String,
    pub(super) line_gap_override: String,
    pub(super) size_adjust: String,
    pub(super) status: &'static str,
}

impl FontFaceState {
    pub(super) fn new(family: String, source: Option<String>, status: &'static str) -> Self {
        Self {
            family,
            source,
            style: "normal".to_string(),
            weight: "normal".to_string(),
            stretch: "normal".to_string(),
            unicode_range: "U+0-10FFFF".to_string(),
            variant: "normal".to_string(),
            feature_settings: "normal".to_string(),
            variation_settings: "normal".to_string(),
            display: "auto".to_string(),
            ascent_override: "normal".to_string(),
            descent_override: "normal".to_string(),
            line_gap_override: "normal".to_string(),
            size_adjust: "100%".to_string(),
            status,
        }
    }
}

enum FontSourceKind {
    UrlOrBinary,
    LocalOnly(Vec<String>),
    Invalid,
}

fn parse_font_source(raw: &str) -> FontSourceKind {
    let mut locals = Vec::new();
    let mut has_url = false;
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes.get(i..i + 2) == Some(b"/*") {
            i += 2;
            while i < bytes.len() {
                if bytes.get(i..i + 2) == Some(b"*/") {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        let (is_local, fn_len) = if bytes
            .get(i..i + 6)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"local("))
        {
            (true, 6)
        } else if bytes
            .get(i..i + 4)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"url("))
        {
            (false, 4)
        } else {
            i += 1;
            continue;
        };
        if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'-') {
            i += 1;
            continue;
        }
        // `start` immediately follows ASCII `'('` and `bytes[j] == b')'`, so
        // both indices are guaranteed UTF-8 char boundaries.
        let start = i + fn_len;
        let mut j = start;
        let mut quote: Option<u8> = None;
        let mut escaped = false;
        while j < bytes.len() {
            let b = bytes[j];
            if escaped {
                escaped = false;
                j += 1;
                continue;
            }
            if b == b'\\' && quote.is_some() {
                escaped = true;
                j += 1;
                continue;
            }
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b')' {
                break;
            }
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b')' {
            let inner = raw[start..j]
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .trim();
            if is_local {
                if !inner.is_empty() {
                    locals.push(inner.to_string());
                }
            } else if !inner.is_empty() {
                has_url = true;
            }
            i = j + 1;
        } else {
            i += fn_len;
        }
    }
    if has_url {
        FontSourceKind::UrlOrBinary
    } else if !locals.is_empty() {
        FontSourceKind::LocalOnly(locals)
    } else {
        FontSourceKind::Invalid
    }
}

fn ff_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "FontFace") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'FontFace': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(family) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let source = args.get(1);
    let mut is_binary = false;
    let mut source_str: Option<String> = None;
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(source) {
        if ab.byte_length() > MAX_FONT_BUFFER_BYTES {
            throw_type_error(
                scope,
                "Failed to construct 'FontFace': Font binary source exceeds size limit.",
            );
            return;
        }
        is_binary = true;
    } else if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(source) {
        if view.byte_length() > MAX_FONT_BUFFER_BYTES {
            throw_type_error(
                scope,
                "Failed to construct 'FontFace': Font binary source exceeds size limit.",
            );
            return;
        }
        is_binary = true;
    } else {
        let Some(s) = to_rust_string(scope, source) else {
            return;
        };
        source_str = Some(s);
    }

    let mut st = FontFaceState::new(
        family,
        source_str,
        if is_binary { "loaded" } else { "unloaded" },
    );
    let desc_val = args.get(2);
    if !desc_val.is_undefined() && !desc_val.is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(desc_val) else {
            throw_type_error(
                scope,
                "Failed to construct 'FontFace': The provided value is not of type 'FontFaceDescriptors'.",
            );
            return;
        };
        let fields: [(&str, &mut String); 12] = [
            ("style", &mut st.style),
            ("weight", &mut st.weight),
            ("stretch", &mut st.stretch),
            ("unicodeRange", &mut st.unicode_range),
            ("variant", &mut st.variant),
            ("featureSettings", &mut st.feature_settings),
            ("variationSettings", &mut st.variation_settings),
            ("display", &mut st.display),
            ("ascentOverride", &mut st.ascent_override),
            ("descentOverride", &mut st.descent_override),
            ("lineGapOverride", &mut st.line_gap_override),
            ("sizeAdjust", &mut st.size_adjust),
        ];
        for (key, slot) in fields {
            let Ok(opt) = try_get_opt_string(scope, dict, key) else {
                return;
            };
            if let Some(v) = opt {
                *slot = v;
            }
        }
    }

    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::FontFace,
        Rc::new(RefCell::new(st)),
    );
}

macro_rules! ff_str_accessor {
    ($get_fn:ident, $set_fn:ident, $field:ident) => {
        fn $get_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let val = WebIdlStore::clone_rc::<FontFaceState>(
                scope,
                args.this().into(),
                InterfaceId::FontFace,
            )
            .map(|rc| rc.borrow().$field.clone())
            .unwrap_or_default();
            if let Some(s) = v8_str(scope, &val) {
                rv.set(s.into());
            }
        }
        fn $set_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            let Some(val) = to_rust_string(scope, args.get(0)) else {
                return;
            };
            if let Some(rc) = WebIdlStore::clone_rc::<FontFaceState>(
                scope,
                args.this().into(),
                InterfaceId::FontFace,
            ) {
                rc.borrow_mut().$field = val;
            }
        }
    };
}

ff_str_accessor!(ff_get_family, ff_set_family, family);
ff_str_accessor!(ff_get_style, ff_set_style, style);
ff_str_accessor!(ff_get_weight, ff_set_weight, weight);
ff_str_accessor!(ff_get_stretch, ff_set_stretch, stretch);
ff_str_accessor!(ff_get_unicode_range, ff_set_unicode_range, unicode_range);
ff_str_accessor!(ff_get_variant, ff_set_variant, variant);
ff_str_accessor!(
    ff_get_feature_settings,
    ff_set_feature_settings,
    feature_settings
);
ff_str_accessor!(
    ff_get_variation_settings,
    ff_set_variation_settings,
    variation_settings
);
ff_str_accessor!(ff_get_display, ff_set_display, display);
ff_str_accessor!(
    ff_get_ascent_override,
    ff_set_ascent_override,
    ascent_override
);
ff_str_accessor!(
    ff_get_descent_override,
    ff_set_descent_override,
    descent_override
);
ff_str_accessor!(
    ff_get_line_gap_override,
    ff_set_line_gap_override,
    line_gap_override
);
ff_str_accessor!(ff_get_size_adjust, ff_set_size_adjust, size_adjust);

fn ff_get_status<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let status =
        WebIdlStore::clone_rc::<FontFaceState>(scope, args.this().into(), InterfaceId::FontFace)
            .map(|rc| rc.borrow().status)
            .unwrap_or("unloaded");
    if let Some(s) = v8_str(scope, status) {
        rv.set(s.into());
    }
}

fn ff_capture_resolvers_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(tuple) = v8::Local::<v8::Array>::try_from(args.data()) {
        let _ = tuple.set_index(scope, 1, args.get(0));
        let _ = tuple.set_index(scope, 2, args.get(1));
    }
}

fn ff_make_deferred<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Array>> {
    let global = scope.get_current_context().global(scope);
    let p_ctor = v8::Local::<v8::Function>::try_from(get_prop(scope, global, "Promise")?).ok()?;
    let tuple = v8::Array::new(scope, 3);
    let exec = v8::Function::builder(ff_capture_resolvers_cb)
        .data(tuple.into())
        .build(scope)?;
    let prom_obj = p_ctor.new_instance(scope, &[exec.into()])?;
    let _ = tuple.set_index(scope, 0, prom_obj.into());
    Some(tuple)
}

fn ff_settle_loaded_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
    ok: bool,
) -> Option<v8::Local<'s, v8::Value>> {
    if let Some(res_val) = get_private(scope, this, PRIV_FF_LOADED_RESOLVER)
        && let Ok(tuple) = v8::Local::<v8::Array>::try_from(res_val)
    {
        delete_private(scope, this, PRIV_FF_LOADED_RESOLVER);
        let undef = v8::undefined(scope).into();
        if ok {
            if let Some(fval) = tuple.get_index(scope, 1)
                && let Ok(resolve_fn) = v8::Local::<v8::Function>::try_from(fval)
            {
                let _ = resolve_fn.call(scope, undef, &[this.into()]);
            }
        } else {
            let reason: v8::Local<v8::Value> =
                new_dom_exception(scope, "A network error occurred.", "NetworkError")
                    .map(Into::into)
                    .or_else(|| {
                        v8_str(scope, "A network error occurred.")
                            .map(|s| v8::Exception::error(scope, s))
                    })?;
            if let Some(fval) = tuple.get_index(scope, 2)
                && let Ok(reject_fn) = v8::Local::<v8::Function>::try_from(fval)
            {
                let _ = reject_fn.call(scope, undef, &[reason]);
            }
        }
        if let Some(prom) = tuple.get_index(scope, 0) {
            set_private(scope, this, PRIV_FF_LOADED_PROM, prom);
            return Some(prom);
        }
    }
    if let Some(existing) = get_private(scope, this, PRIV_FF_LOADED_PROM)
        && existing.is_promise()
    {
        return Some(existing);
    }
    let p = if ok {
        make_resolved_promise(scope, this.into())?
    } else {
        make_rejected_dom_error(scope, "A network error occurred.", "NetworkError")?
    };
    set_private(scope, this, PRIV_FF_LOADED_PROM, p.into());
    Some(p.into())
}

fn ff_get_loaded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(existing) = get_private(scope, this, PRIV_FF_LOADED_PROM)
        && existing.is_promise()
    {
        rv.set(existing);
        return;
    }
    let status = WebIdlStore::clone_rc::<FontFaceState>(scope, this.into(), InterfaceId::FontFace)
        .map(|rc| rc.borrow().status)
        .unwrap_or("unloaded");
    match status {
        "loaded" => {
            if let Some(p) = ff_settle_loaded_promise(scope, this, true) {
                rv.set(p);
            }
        }
        "error" => {
            if let Some(p) = ff_settle_loaded_promise(scope, this, false) {
                rv.set(p);
            }
        }
        _ => {
            if let Some(tuple) = ff_make_deferred(scope)
                && let Some(prom) = tuple.get_index(scope, 0)
            {
                set_private(scope, this, PRIV_FF_LOADED_RESOLVER, tuple.into());
                set_private(scope, this, PRIV_FF_LOADED_PROM, prom);
                rv.set(prom);
            }
        }
    }
}

fn ff_load<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::FontFace) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let Some(rc) =
        WebIdlStore::clone_rc::<FontFaceState>(scope, this.into(), InterfaceId::FontFace)
    else {
        return;
    };
    let (status, source) = {
        let st = rc.borrow();
        (st.status, st.source.clone())
    };
    let ok = match status {
        "loaded" => true,
        "error" => false,
        _ => match source {
            None => true,
            Some(ref src) => match parse_font_source(src) {
                FontSourceKind::UrlOrBinary => true,
                FontSourceKind::LocalOnly(names) => {
                    let os_name = read_os_name(scope);
                    names
                        .iter()
                        .any(|name| is_system_font_installed(&os_name, name))
                }
                FontSourceKind::Invalid => false,
            },
        },
    };
    rc.borrow_mut().status = if ok { "loaded" } else { "error" };
    if let Some(p) = ff_settle_loaded_promise(scope, this, ok) {
        rv.set(p);
    }
}

// ============================================================================
// FontFaceSetLoadEvent (`[Exposed=Window]`, ctor len 1, parent Event)
// ============================================================================

fn ffsle_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "FontFaceSetLoadEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'FontFaceSetLoadEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut bubbles = false;
    let mut cancelable = false;
    let mut composed = false;
    let mut faces: Vec<v8::Local<v8::Value>> = Vec::new();

    let init_val = args.get(1);
    if !init_val.is_undefined() && !init_val.is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(init_val) else {
            throw_type_error(
                scope,
                "Failed to construct 'FontFaceSetLoadEvent': The provided value is not of type 'FontFaceSetLoadEventInit'.",
            );
            return;
        };
        let Ok(b) = try_get_opt_bool(scope, dict, "bubbles") else {
            return;
        };
        let Ok(c) = try_get_opt_bool(scope, dict, "cancelable") else {
            return;
        };
        let Ok(cm) = try_get_opt_bool(scope, dict, "composed") else {
            return;
        };
        bubbles = b.unwrap_or(false);
        cancelable = c.unwrap_or(false);
        composed = cm.unwrap_or(false);

        let Ok(ff_raw) = try_get_prop(scope, dict, "fontfaces") else {
            return;
        };
        if !ff_raw.is_undefined() {
            let Ok(arr) = v8::Local::<v8::Array>::try_from(ff_raw) else {
                throw_type_error(
                    scope,
                    "Failed to construct 'FontFaceSetLoadEvent': 'fontfaces' must be a sequence of FontFace.",
                );
                return;
            };
            let len = (arr.length() as usize).min(MAX_FONT_FACES);
            for i in 0..len {
                let Some(el) = arr.get_index(scope, i as u32) else {
                    return;
                };
                if !WebIdlStore::is_instance(scope, el, InterfaceId::FontFace) {
                    throw_type_error(
                        scope,
                        "Failed to construct 'FontFaceSetLoadEvent': element in 'fontfaces' is not a FontFace.",
                    );
                    return;
                }
                faces.push(el);
            }
        }
    }

    let this = args.this();
    let arr = v8::Array::new_with_elements(scope, &faces);
    set_private(scope, this, PRIV_FFSLE_FACES, arr.into());
    let ts = current_timestamp(scope);
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::FontFaceSetLoadEvent,
        Rc::new(RefCell::new(EventState::new(
            ev_type,
            bubbles,
            cancelable,
            composed,
            ts,
            EventExtra::Base,
        ))),
    );
}

fn ffsle_get_fontfaces<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_FFSLE_FACES)
        && v.is_array()
    {
        rv.set(v);
        return;
    }
    rv.set(v8::Array::new(scope, 0).into());
}

/// Register native `FontFace` (`[Exposed=(Window,Worker)]`) and Window-only
/// `FontFaceSetLoadEvent`.
pub(super) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    InterfaceBuilder::new(scope, InterfaceId::FontFace, ff_ctor, 2)
        .getter_setter("family", ff_get_family, ff_set_family)
        .getter_setter("style", ff_get_style, ff_set_style)
        .getter_setter("weight", ff_get_weight, ff_set_weight)
        .getter_setter("stretch", ff_get_stretch, ff_set_stretch)
        .getter_setter("unicodeRange", ff_get_unicode_range, ff_set_unicode_range)
        .getter_setter("variant", ff_get_variant, ff_set_variant)
        .getter_setter(
            "featureSettings",
            ff_get_feature_settings,
            ff_set_feature_settings,
        )
        .getter_setter(
            "variationSettings",
            ff_get_variation_settings,
            ff_set_variation_settings,
        )
        .getter_setter("display", ff_get_display, ff_set_display)
        .getter_setter(
            "ascentOverride",
            ff_get_ascent_override,
            ff_set_ascent_override,
        )
        .getter_setter(
            "descentOverride",
            ff_get_descent_override,
            ff_set_descent_override,
        )
        .getter_setter(
            "lineGapOverride",
            ff_get_line_gap_override,
            ff_set_line_gap_override,
        )
        .getter_setter("sizeAdjust", ff_get_size_adjust, ff_set_size_adjust)
        .getter("status", ff_get_status)
        .getter("loaded", ff_get_loaded)
        .method_unchecked("load", ff_load, 0)
        .finish();

    if !is_worker {
        InterfaceBuilder::new(scope, InterfaceId::FontFaceSetLoadEvent, ffsle_ctor, 1)
            .inherit(InterfaceId::Event)
            .getter("fontfaces", ffsle_get_fontfaces)
            .finish();
    }
}
