//! Native V8 `window.chrome` (`app`, `csi()`, `loadTimes()`), dynamic
//! `window.length` / `WindowProperties` indexed iframe accessors (`window[0..N]`),
//! missing Window `on*` event handler slots (`onerror`, `ondevicemotion`,
//! `ondeviceorientation`, `ondeviceorientationabsolute`), and modern Window
//! methods (`moveTo`, `moveBy`, `resizeTo`, `resizeBy`, `event`,
//! `getScreenDetails`, `queryLocalFonts`, `showOpenFilePicker`,
//! `showSaveFilePicker`, `showDirectoryPicker`).

use super::{
    define_global_accessor, define_global_fn, get_handler_slot, make_rejected_dom_error,
    set_handler_slot, set_method,
};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::with_dom;
use crate::js_runtime::webidl::dom::iframe_realm;
use crate::js_runtime::webidl::dom::{PRIV_WIN_DOCUMENT, try_node_id, wrap_node};
use deno_core::v8;

const PRIV_CHROME_NAV_START_MS: &str = "__chromia_chrome_nav_start_ms__";
const PRIV_WIN_EVENT_OVERRIDE: &str = "__chromia_win_event_override__";
const PRIV_WIN_ONERROR: &str = "__chromia_win_onerror__";
const PRIV_WIN_ONDEVICEMOTION: &str = "__chromia_win_ondevicemotion__";
const PRIV_WIN_ONDEVICEORIENTATION: &str = "__chromia_win_ondeviceorientation__";
const PRIV_WIN_ONDEVICEORIENTATIONABS: &str = "__chromia_win_ondeviceorientationabs__";

/// Isolate-level cached `v8::ObjectTemplate` for `WindowProperties` carrying
/// the dynamic indexed iframe getter (`window[0..N]`).
struct WindowPropertiesTemplate(v8::Global<v8::ObjectTemplate>);

fn win_noop<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn win_null<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn win_false<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

// ---------------------------------------------------------------------------
// Dynamic `window.length` & `WindowProperties` indexed iframe accessors
// ---------------------------------------------------------------------------

fn doc_node_id_for_window(scope: &mut v8::PinScope, win: v8::Local<v8::Object>) -> u32 {
    if let Some(doc_val) = get_private(scope, win, PRIV_WIN_DOCUMENT)
        && let Some(id) = try_node_id(scope, doc_val)
    {
        return id;
    }
    NodeId::DOCUMENT.to_raw()
}

fn connected_iframe_ids(scope: &mut v8::PinScope, win: v8::Local<v8::Object>) -> Vec<u32> {
    let doc_id = doc_node_id_for_window(scope, win);
    with_dom(scope, |dom| {
        dom.get_elements_by_tag_name(NodeId::from_raw(doc_id), "iframe")
            .into_iter()
            .map(NodeId::to_raw)
            .collect()
    })
    .unwrap_or_default()
}

fn holder_owner_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::PropertyCallbackArguments<'s>,
) -> v8::Local<'s, v8::Object> {
    args.holder()
        .get_creation_context(scope)
        .map(|c| c.global(scope))
        .unwrap_or_else(|| scope.get_current_context().global(scope))
}

fn win_frame_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let win = holder_owner_window(scope, &args);
    let ids = connected_iframe_ids(scope, win);
    let Some(&iframe_id) = ids.get(index as usize) else {
        return v8::Intercepted::kNo;
    };
    let Some(iframe_el) = wrap_node(scope, iframe_id) else {
        return v8::Intercepted::kNo;
    };
    if let Some(cw) = iframe_realm::get_iframe_content_window(scope, iframe_el) {
        rv.set(cw);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn win_frame_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let win = holder_owner_window(scope, &args);
    let count = connected_iframe_ids(scope, win).len();
    if (index as usize) < count {
        rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

/// Construct a `WindowProperties` object backed by an isolate-cached
/// `v8::ObjectTemplate` that exposes live `window[0..N]` child iframe realms.
pub(super) fn create_window_properties_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    et_proto: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let tmpl = if let Some(cached) = scope.get_slot::<WindowPropertiesTemplate>() {
        v8::Local::new(scope, &cached.0)
    } else {
        let t = v8::ObjectTemplate::new(scope);
        let cfg = v8::IndexedPropertyHandlerConfiguration::new()
            .getter(win_frame_indexed_getter)
            .query(win_frame_indexed_query);
        t.set_indexed_property_handler(cfg);
        let g = v8::Global::new(scope, t);
        scope.set_slot(WindowPropertiesTemplate(g));
        t
    };
    let win_props = tmpl.new_instance(scope)?;
    let _ = win_props.set_prototype(scope, et_proto.into());
    let tag_sym = v8::Symbol::get_to_string_tag(scope);
    if let Some(tag_val) = v8_str(scope, "WindowProperties") {
        let _ = win_props.define_own_property(
            scope,
            tag_sym.into(),
            tag_val.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    Some(win_props)
}

pub(super) fn win_length_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(connected_iframe_ids(scope, args.this()).len() as u32);
}

/// Install live `window.length` accessor on `globalThis` (non-configurable so
/// frame-registration helpers cannot replace the live getter with a stale number).
pub(super) fn install_window_length(scope: &mut v8::PinScope) {
    let (Some(getter), Some(setter), Some(key)) = (
        v8::Function::builder(win_length_get)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8::Function::builder(win_noop)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8_str(scope, "length"),
    ) else {
        return;
    };
    if let Some(gn) = v8_str(scope, "get length") {
        getter.set_name(gn);
    }
    if let Some(sn) = v8_str(scope, "set length") {
        setter.set_name(sn);
    }
    let global = scope.get_current_context().global(scope);
    let mut desc = v8::PropertyDescriptor::new_from_get_set(getter.into(), setter.into());
    desc.set_enumerable(true);
    desc.set_configurable(false);
    let _ = global.define_property(scope, key.into(), &desc);
}

// ---------------------------------------------------------------------------
// `window.chrome` (Desktop & Android Chrome ONLY; absent on Firefox/MobileIOS)
// ---------------------------------------------------------------------------

fn now_unix_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(1_700_000_000_000.0)
}

fn nav_start_ms(scope: &mut v8::PinScope) -> f64 {
    let global = scope.get_current_context().global(scope);
    if let Some(v) = get_private(scope, global, PRIV_CHROME_NAV_START_MS)
        && let Some(n) = v.number_value(scope)
        && n.is_finite()
        && n > 0.0
    {
        return n;
    }
    let start = now_unix_ms().floor();
    let num = v8::Number::new(scope, start);
    set_private(scope, global, PRIV_CHROME_NAV_START_MS, num.into());
    start
}

fn set_num(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: f64) {
    if let Some(key) = v8_str(scope, k) {
        let num = v8::Number::new(scope, v);
        let _ = obj.set(scope, key.into(), num.into());
    }
}

fn set_str(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: &str) {
    if let (Some(key), Some(val)) = (v8_str(scope, k), v8_str(scope, v)) {
        let _ = obj.set(scope, key.into(), val.into());
    }
}

fn set_bool(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: bool) {
    if let Some(key) = v8_str(scope, k) {
        let val = v8::Boolean::new(scope, v);
        let _ = obj.set(scope, key.into(), val.into());
    }
}

fn chrome_csi_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let start_e = nav_start_ms(scope);
    let now = now_unix_ms();
    let elapsed = (now - start_e).max(0.0);
    // Real Chrome `pageT` is elapsed ms since navigation start (~10..500ms, NOT unix epoch).
    let page_t = (elapsed + 14.37).max(1.0);
    // `onloadT` is an integer unix ms timestamp >= `startE`.
    let onload_t = (start_e + elapsed.clamp(12.0, 250.0)).floor().max(start_e);
    let obj = v8::Object::new(scope);
    set_num(scope, obj, "startE", start_e);
    set_num(scope, obj, "onloadT", onload_t);
    set_num(scope, obj, "pageT", page_t);
    set_num(scope, obj, "tran", 15.0);
    rv.set(obj.into());
}

fn chrome_load_times_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    let protocol = get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|l| get_prop(scope, l, "protocol"))
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default()
        .to_ascii_lowercase();

    let (conn_info, npn_proto, spdy, npn_neg, alt_avail) = match protocol.as_str() {
        "https:" => ("h2", "h2", true, true, true),
        "http:" => ("http/1.1", "http/1.1", false, false, false),
        _ => ("", "", false, false, false),
    };

    let t0 = nav_start_ms(scope) / 1000.0;
    let request_time = t0;
    let start_load_time = t0 + 0.002;
    let commit_load_time = t0 + 0.015;
    let finish_doc_load_time = t0 + 0.039;
    let first_paint_time = t0 + 0.044;
    let finish_load_time = t0 + 0.052;

    let obj = v8::Object::new(scope);
    set_num(scope, obj, "commitLoadTime", commit_load_time);
    set_str(scope, obj, "connectionInfo", conn_info);
    set_num(scope, obj, "finishDocumentLoadTime", finish_doc_load_time);
    set_num(scope, obj, "finishLoadTime", finish_load_time);
    set_num(scope, obj, "firstPaintAfterLoadTime", 0.0);
    set_num(scope, obj, "firstPaintTime", first_paint_time);
    set_str(scope, obj, "navigationType", "Other");
    set_str(scope, obj, "npnNegotiatedProtocol", npn_proto);
    set_num(scope, obj, "requestTime", request_time);
    set_num(scope, obj, "startLoadTime", start_load_time);
    set_bool(scope, obj, "wasAlternateProtocolAvailable", alt_avail);
    set_bool(scope, obj, "wasFetchedViaSpdy", spdy);
    set_bool(scope, obj, "wasNpnNegotiated", npn_neg);
    rv.set(obj.into());
}

fn chrome_running_state_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "cannot_run") {
        rv.set(s.into());
    }
}

fn chrome_install_state_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        return;
    };
    fn invoke<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        args: v8::FunctionCallbackArguments<'s>,
        _rv: v8::ReturnValue,
    ) {
        if let (Ok(f), Some(arg)) = (
            v8::Local::<v8::Function>::try_from(args.data()),
            v8_str(scope, "not_installed"),
        ) {
            let u = v8::undefined(scope);
            v8::tc_scope!(let tc, scope);
            let _ = f.call(tc, u.into(), &[arg.into()]);
        }
    }
    if let Some(task) = v8::Function::builder(invoke)
        .length(0)
        .data(cb.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        scope.enqueue_microtask(task);
    }
}

/// Install `window.chrome` with `configurable: false` (matching real Chrome).
pub(super) fn install_chrome_object(scope: &mut v8::PinScope) {
    let _ = nav_start_ms(scope);
    let global = scope.get_current_context().global(scope);
    let chrome = v8::Object::new(scope);
    let app = v8::Object::new(scope);
    set_bool(scope, app, "isInstalled", false);

    let install_state = v8::Object::new(scope);
    set_str(scope, install_state, "DISABLED", "disabled");
    set_str(scope, install_state, "INSTALLED", "installed");
    set_str(scope, install_state, "NOT_INSTALLED", "not_installed");
    if let Some(k) = v8_str(scope, "InstallState") {
        let _ = app.set(scope, k.into(), install_state.into());
    }

    let running_state = v8::Object::new(scope);
    set_str(scope, running_state, "CANNOT_RUN", "cannot_run");
    set_str(scope, running_state, "READY_TO_RUN", "ready_to_run");
    set_str(scope, running_state, "RUNNING", "running");
    if let Some(k) = v8_str(scope, "RunningState") {
        let _ = app.set(scope, k.into(), running_state.into());
    }

    set_method(scope, app, "getDetails", 0, win_null);
    set_method(scope, app, "getIsInstalled", 0, win_false);
    set_method(scope, app, "installState", 1, chrome_install_state_cb);
    set_method(scope, app, "runningState", 0, chrome_running_state_cb);

    if let Some(k) = v8_str(scope, "app") {
        let _ = chrome.set(scope, k.into(), app.into());
    }
    set_method(scope, chrome, "csi", 0, chrome_csi_cb);
    set_method(scope, chrome, "loadTimes", 0, chrome_load_times_cb);

    if let Some(k) = v8_str(scope, "chrome") {
        let _ = global.define_own_property(
            scope,
            k.into(),
            chrome.into(),
            v8::PropertyAttribute::DONT_DELETE,
        );
    }
}

// ---------------------------------------------------------------------------
// Missing Window `on*` handlers & modern Window methods
// ---------------------------------------------------------------------------

macro_rules! win_handler_pair {
    ($get:ident, $set:ident, $slot:ident) => {
        fn $get<'s>(
            s: &mut v8::PinScope<'s, '_>,
            _a: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let g = s.get_current_context().global(s);
            rv.set(get_handler_slot(s, g, $slot));
        }
        fn $set<'s>(
            s: &mut v8::PinScope<'s, '_>,
            a: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            let g = s.get_current_context().global(s);
            set_handler_slot(s, g, $slot, a.get(0));
        }
    };
}

win_handler_pair!(win_onerror_get, win_onerror_set, PRIV_WIN_ONERROR);
win_handler_pair!(
    win_ondevicemotion_get,
    win_ondevicemotion_set,
    PRIV_WIN_ONDEVICEMOTION
);
win_handler_pair!(
    win_ondeviceorientation_get,
    win_ondeviceorientation_set,
    PRIV_WIN_ONDEVICEORIENTATION
);
win_handler_pair!(
    win_ondeviceorientationabs_get,
    win_ondeviceorientationabs_set,
    PRIV_WIN_ONDEVICEORIENTATIONABS
);

fn win_event_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(v) = get_private(scope, global, PRIV_WIN_EVENT_OVERRIDE) {
        rv.set(v);
    } else {
        rv.set_undefined();
    }
}

fn win_event_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    set_private(scope, global, PRIV_WIN_EVENT_OVERRIDE, a.get(0));
}

fn win_get_screen_details_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = make_rejected_dom_error(
        scope,
        "Window management permission denied.",
        "NotAllowedError",
    ) {
        rv.set(p.into());
    }
}

fn win_query_local_fonts_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = make_rejected_dom_error(
        scope,
        "Local font access permission denied.",
        "NotAllowedError",
    ) {
        rv.set(p.into());
    }
}

fn win_file_picker_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = make_rejected_dom_error(
        scope,
        "Must be handling a user gesture to show a file picker.",
        "SecurityError",
    ) {
        rv.set(p.into());
    }
}

/// Install `onerror`, device-motion/orientation handlers, geometry methods,
/// legacy `window.event`, and modern picker/screen/font methods on `globalThis`.
pub(super) fn install_modern_window_apis(scope: &mut v8::PinScope) {
    define_global_accessor(scope, "onerror", win_onerror_get, win_onerror_set, true);
    define_global_accessor(
        scope,
        "ondevicemotion",
        win_ondevicemotion_get,
        win_ondevicemotion_set,
        true,
    );
    define_global_accessor(
        scope,
        "ondeviceorientation",
        win_ondeviceorientation_get,
        win_ondeviceorientation_set,
        true,
    );
    define_global_accessor(
        scope,
        "ondeviceorientationabsolute",
        win_ondeviceorientationabs_get,
        win_ondeviceorientationabs_set,
        true,
    );
    define_global_accessor(scope, "event", win_event_get, win_event_set, true);

    define_global_fn(scope, "moveTo", 2, win_noop);
    define_global_fn(scope, "moveBy", 2, win_noop);
    define_global_fn(scope, "resizeTo", 2, win_noop);
    define_global_fn(scope, "resizeBy", 2, win_noop);
    define_global_fn(scope, "getScreenDetails", 0, win_get_screen_details_cb);
    define_global_fn(scope, "queryLocalFonts", 0, win_query_local_fonts_cb);
    define_global_fn(scope, "showOpenFilePicker", 0, win_file_picker_cb);
    define_global_fn(scope, "showSaveFilePicker", 0, win_file_picker_cb);
    define_global_fn(scope, "showDirectoryPicker", 0, win_file_picker_cb);
}

/// Reset per-document timestamps and handler slots on warm page reuse.
pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    for slot in [
        PRIV_CHROME_NAV_START_MS,
        PRIV_WIN_EVENT_OVERRIDE,
        PRIV_WIN_ONERROR,
        PRIV_WIN_ONDEVICEMOTION,
        PRIV_WIN_ONDEVICEORIENTATION,
        PRIV_WIN_ONDEVICEORIENTATIONABS,
    ] {
        delete_private(scope, global, slot);
    }
}
