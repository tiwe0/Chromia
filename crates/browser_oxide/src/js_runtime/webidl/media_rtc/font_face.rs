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

use super::shared::make_rejected_type_error;
use crate::js_runtime::webidl::builder::{
    get_private, make_resolved_promise, require_construct_call, set_private, throw_type_error,
    to_rust_string, try_get_opt_bool, try_get_opt_string, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::events::{current_timestamp, EventExtra, EventState};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const MAX_FONT_BUFFER_BYTES: usize = 32 * 1024 * 1024;
pub(super) const MAX_FONT_FACES: usize = 4_096;

const PRIV_FF_LOADED_PROM: &str = "__bo_ff_loaded_prom__";
const PRIV_FFSLE_FACES: &str = "__bo_ffsle_faces__";

/// Internal mutable state backing a native `FontFace` instance.
pub(super) struct FontFaceState {
    pub(super) family: String,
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
    pub(super) fn new(family: String, status: &'static str) -> Self {
        Self {
            family,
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
    } else if to_rust_string(scope, source).is_none() {
        return;
    }

    let mut st = FontFaceState::new(family, if is_binary { "loaded" } else { "unloaded" });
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

fn ff_get_or_create_loaded_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    if let Some(existing) = get_private(scope, this, PRIV_FF_LOADED_PROM) {
        if existing.is_promise() {
            return Some(existing);
        }
    }
    let p = make_resolved_promise(scope, this.into())?;
    set_private(scope, this, PRIV_FF_LOADED_PROM, p.into());
    Some(p.into())
}

fn ff_get_loaded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = ff_get_or_create_loaded_promise(scope, args.this()) {
        rv.set(p);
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
    if let Some(rc) =
        WebIdlStore::clone_rc::<FontFaceState>(scope, this.into(), InterfaceId::FontFace)
    {
        rc.borrow_mut().status = "loaded";
    }
    if let Some(p) = ff_get_or_create_loaded_promise(scope, this) {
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
    if let Some(v) = get_private(scope, args.this(), PRIV_FFSLE_FACES) {
        if v.is_array() {
            rv.set(v);
            return;
        }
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
