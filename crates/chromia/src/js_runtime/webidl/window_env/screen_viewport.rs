//! Native V8 `Screen`, `ScreenOrientation`, `VisualViewport`, `BarProp`,
//! `External`, `LaunchQueue`, `Viewport`, `CrashReportContext`,
//! `window.styleMedia`, and `window.webkitURL` (`426..=430`, `451..=453`).

use super::{
    define_global_accessor, define_global_getter, get_handler_slot, make_rejected_dom_error,
    read_profile_i32, set_handler_slot,
};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_WIN_SCREEN: &str = "__chromia_win_screen__";
const PRIV_SCREEN_ORIENTATION: &str = "__chromia_screen_orientation__";
const PRIV_WIN_VV: &str = "__chromia_win_vv__";
const PRIV_WIN_EXTERNAL: &str = "__chromia_win_external__";
const PRIV_WIN_LAUNCH_QUEUE: &str = "__chromia_win_launch_queue__";
const PRIV_WIN_VIEWPORT: &str = "__chromia_win_viewport__";
const PRIV_WIN_CRASH_REPORT: &str = "__chromia_win_crash_report__";
const PRIV_WIN_STYLE_MEDIA: &str = "__chromia_win_style_media__";
const PRIV_ON_CHANGE: &str = "__chromia_on_change__";
const PRIV_ON_RESIZE: &str = "__chromia_on_resize__";
const PRIV_ON_SCROLL: &str = "__chromia_on_scroll__";
const PRIV_ON_SCROLLEND: &str = "__chromia_on_scrollend__";

const BAR_PROPS: &[(&str, &str)] = &[
    ("locationbar", "__chromia_bar_location__"),
    ("menubar", "__chromia_bar_menu__"),
    ("personalbar", "__chromia_bar_personal__"),
    ("scrollbars", "__chromia_bar_scrollbars__"),
    ("statusbar", "__chromia_bar_status__"),
    ("toolbar", "__chromia_bar_toolbar__"),
];

struct EmptyState;

// ---------------------------------------------------------------------------
// Screen & ScreenOrientation
// ---------------------------------------------------------------------------

fn screen_width_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(read_profile_i32(scope, |p| p.screen_width as i32, 1920));
}

fn screen_height_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(read_profile_i32(scope, |p| p.screen_height as i32, 1080));
}

fn screen_avail_width_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(read_profile_i32(
        scope,
        |p| p.screen_avail_width as i32,
        1920,
    ));
}

fn screen_avail_height_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(read_profile_i32(
        scope,
        |p| p.screen_avail_height as i32,
        1040,
    ));
}

fn screen_avail_left_get<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(0);
}

fn screen_avail_top_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(read_profile_i32(scope, |p| p.screen_avail_top as i32, 0));
}

fn screen_color_depth_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(read_profile_i32(scope, |p| p.screen_color_depth as i32, 24));
}

fn screen_is_extended_get<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

fn screen_orientation_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(existing) = get_private(scope, this, PRIV_SCREEN_ORIENTATION) {
        if WebIdlStore::is_instance(scope, existing, InterfaceId::ScreenOrientation) {
            rv.set(existing);
            return;
        }
    }
    if let Some(obj) = WebIdlStore::new_instance(scope, InterfaceId::ScreenOrientation, EmptyState)
    {
        set_private(scope, this, PRIV_SCREEN_ORIENTATION, obj.into());
        rv.set(obj.into());
    }
}

fn orient_type_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let w = read_profile_i32(scope, |p| p.screen_width as i32, 1920);
    let h = read_profile_i32(scope, |p| p.screen_height as i32, 1080);
    let orient = if h > w {
        "portrait-primary"
    } else {
        "landscape-primary"
    };
    if let Some(s) = v8_str(scope, orient) {
        rv.set(s.into());
    }
}

fn orient_angle_get<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(0);
}

fn orient_lock_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = make_rejected_dom_error(
        scope,
        "screen.orientation.lock() is not available on this device.",
        "NotSupportedError",
    ) {
        rv.set(p.into());
    }
}

fn orient_unlock_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn onchange_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_handler_slot(scope, args.this(), PRIV_ON_CHANGE));
}

fn onchange_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(scope, args.this(), PRIV_ON_CHANGE, args.get(0));
}

// ---------------------------------------------------------------------------
// VisualViewport
// ---------------------------------------------------------------------------

fn vv_zero_get<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(0.0);
}

fn vv_scale_get<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(1.0);
}

fn vv_width_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(read_profile_i32(scope, |p| p.inner_width as i32, 1920) as f64);
}

fn vv_height_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(read_profile_i32(scope, |p| p.inner_height as i32, 1080) as f64);
}

fn onresize_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_handler_slot(scope, args.this(), PRIV_ON_RESIZE));
}

fn onresize_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(scope, args.this(), PRIV_ON_RESIZE, args.get(0));
}

fn onscroll_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_handler_slot(scope, args.this(), PRIV_ON_SCROLL));
}

fn onscroll_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(scope, args.this(), PRIV_ON_SCROLL, args.get(0));
}

fn onscrollend_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_handler_slot(scope, args.this(), PRIV_ON_SCROLLEND));
}

fn onscrollend_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(scope, args.this(), PRIV_ON_SCROLLEND, args.get(0));
}

// ---------------------------------------------------------------------------
// BarProp, External, LaunchQueue, Viewport, CrashReportContext, styleMedia
// ---------------------------------------------------------------------------

fn bar_visible_get<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(true);
}

fn ext_add_search_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn ext_is_installed_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(0);
}

fn launch_set_consumer_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn viewport_segments_get<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn style_media_match_medium_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(q) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let matched = get_prop(scope, global, "matchMedia")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .and_then(|mm| {
            let qs = v8_str(scope, &q)?;
            v8::tc_scope!(let tc, scope);
            let mql = mm.call(tc, global.into(), &[qs.into()])?;
            let mql_obj = v8::Local::<v8::Object>::try_from(mql).ok()?;
            get_prop(tc, mql_obj, "matches").map(|v| v.boolean_value(tc))
        })
        .unwrap_or(false);
    rv.set_bool(matched);
}

fn get_or_create_singleton<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    slot: &str,
    id: InterfaceId,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, slot) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            if WebIdlStore::is_instance(scope, obj.into(), id) {
                return Some(obj);
            }
        }
    }
    let obj = WebIdlStore::new_instance(scope, id, EmptyState)?;
    set_private(scope, global, slot, obj.into());
    Some(obj)
}

fn win_noop_set<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn win_screen_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(o) = get_or_create_singleton(scope, PRIV_WIN_SCREEN, InterfaceId::Screen) {
        rv.set(o.into());
    }
}

fn win_vv_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(o) = get_or_create_singleton(scope, PRIV_WIN_VV, InterfaceId::VisualViewport) {
        rv.set(o.into());
    }
}

fn win_external_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(o) = get_or_create_singleton(scope, PRIV_WIN_EXTERNAL, InterfaceId::External) {
        rv.set(o.into());
    }
}

fn win_launch_queue_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(o) = get_or_create_singleton(scope, PRIV_WIN_LAUNCH_QUEUE, InterfaceId::LaunchQueue)
    {
        rv.set(o.into());
    }
}

fn win_viewport_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(o) = get_or_create_singleton(scope, PRIV_WIN_VIEWPORT, InterfaceId::Viewport) {
        rv.set(o.into());
    }
}

fn win_crash_report_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(o) = get_or_create_singleton(
        scope,
        PRIV_WIN_CRASH_REPORT,
        InterfaceId::CrashReportContext,
    ) {
        rv.set(o.into());
    }
}

fn win_style_media_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_STYLE_MEDIA) {
        if existing.is_object() {
            rv.set(existing);
            return;
        }
    }
    let sm = v8::Object::new(scope);
    let tag_sym = v8::Symbol::get_to_string_tag(scope);
    if let Some(tag) = v8_str(scope, "StyleMedia") {
        let _ = sm.define_own_property(
            scope,
            tag_sym.into(),
            tag.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "type"), v8_str(scope, "screen")) {
        let _ = sm.set(scope, k.into(), v.into());
    }
    if let (Some(k), Some(f)) = (
        v8_str(scope, "matchMedium"),
        v8::Function::builder(style_media_match_medium_cb)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        f.set_name(k);
        let _ = sm.set(scope, k.into(), f.into());
    }
    set_private(scope, global, PRIV_WIN_STYLE_MEDIA, sm.into());
    rv.set(sm.into());
}

fn bar_prop_getter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let idx = args.data().uint32_value(scope).unwrap_or(0) as usize;
    let slot = BAR_PROPS
        .get(idx)
        .map(|(_, s)| *s)
        .unwrap_or("__chromia_bar_location__");
    if let Some(o) = get_or_create_singleton(scope, slot, InterfaceId::BarProp) {
        rv.set(o.into());
    }
}

pub(super) fn install_templates(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Screen)
        .inherit(InterfaceId::EventTarget)
        .getter("width", screen_width_get)
        .getter("height", screen_height_get)
        .getter("availWidth", screen_avail_width_get)
        .getter("availHeight", screen_avail_height_get)
        .getter("availLeft", screen_avail_left_get)
        .getter("availTop", screen_avail_top_get)
        .getter("colorDepth", screen_color_depth_get)
        .getter("pixelDepth", screen_color_depth_get)
        .getter("orientation", screen_orientation_get)
        .getter("isExtended", screen_is_extended_get)
        .getter_setter("onchange", onchange_get, onchange_set)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ScreenOrientation)
        .inherit(InterfaceId::EventTarget)
        .getter("type", orient_type_get)
        .getter("angle", orient_angle_get)
        .getter_setter("onchange", onchange_get, onchange_set)
        .method("lock", orient_lock_cb, 1)
        .method("unlock", orient_unlock_cb, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::VisualViewport)
        .inherit(InterfaceId::EventTarget)
        .getter("offsetLeft", vv_zero_get)
        .getter("offsetTop", vv_zero_get)
        .getter("pageLeft", vv_zero_get)
        .getter("pageTop", vv_zero_get)
        .getter("width", vv_width_get)
        .getter("height", vv_height_get)
        .getter("scale", vv_scale_get)
        .getter_setter("onresize", onresize_get, onresize_set)
        .getter_setter("onscroll", onscroll_get, onscroll_set)
        .getter_setter("onscrollend", onscrollend_get, onscrollend_set)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::BarProp)
        .getter("visible", bar_visible_get)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::External)
        .method("AddSearchProvider", ext_add_search_cb, 0)
        .method("IsSearchProviderInstalled", ext_is_installed_cb, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::LaunchQueue)
        .method("setConsumer", launch_set_consumer_cb, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Viewport)
        .getter("segments", viewport_segments_get)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CrashReportContext).finish();
}

pub(super) fn install_window_singletons(scope: &mut v8::PinScope) {
    define_global_accessor(scope, "screen", win_screen_get, win_noop_set, true);
    define_global_accessor(scope, "visualViewport", win_vv_get, win_noop_set, true);
    define_global_accessor(scope, "external", win_external_get, win_noop_set, true);
    define_global_getter(scope, "launchQueue", win_launch_queue_get, true);
    define_global_accessor(scope, "viewport", win_viewport_get, win_noop_set, true);
    define_global_getter(scope, "crashReport", win_crash_report_get, true);
    define_global_getter(scope, "styleMedia", win_style_media_get, true);

    let global = scope.get_current_context().global(scope);
    for (idx, &(prop_name, _)) in BAR_PROPS.iter().enumerate() {
        let idx_v = v8::Integer::new_from_unsigned(scope, idx as u32);
        let Some(getter) = v8::Function::builder(bar_prop_getter_cb)
            .length(0)
            .data(idx_v.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        else {
            continue;
        };
        let Some(setter) = v8::Function::builder(win_noop_set)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        else {
            continue;
        };
        if let Some(gn) = v8_str(scope, &format!("get {prop_name}")) {
            getter.set_name(gn);
        }
        if let Some(sn) = v8_str(scope, &format!("set {prop_name}")) {
            setter.set_name(sn);
        }
        if let Some(k) = v8_str(scope, prop_name) {
            let mut desc = v8::PropertyDescriptor::new_from_get_set(getter.into(), setter.into());
            desc.set_enumerable(true);
            desc.set_configurable(true);
            let _ = global.define_property(scope, k.into(), &desc);
        }
    }

    // `window.webkitURL` aliases native `URL` constructor (non-enumerable, matches Chrome 148).
    if let (Some(url_ctor), Some(k)) = (
        WebIdlStore::get_constructor(scope, InterfaceId::Url),
        v8_str(scope, "webkitURL"),
    ) {
        let _ = global.define_own_property(
            scope,
            k.into(),
            url_ctor.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
}

pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let Some(scr) = get_private(scope, global, PRIV_WIN_SCREEN)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        delete_private(scope, scr, PRIV_ON_CHANGE);
        if let Some(ori) = get_private(scope, scr, PRIV_SCREEN_ORIENTATION)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        {
            delete_private(scope, ori, PRIV_ON_CHANGE);
        }
    }
    if let Some(vv) = get_private(scope, global, PRIV_WIN_VV)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        delete_private(scope, vv, PRIV_ON_RESIZE);
        delete_private(scope, vv, PRIV_ON_SCROLL);
        delete_private(scope, vv, PRIV_ON_SCROLLEND);
    }
}
