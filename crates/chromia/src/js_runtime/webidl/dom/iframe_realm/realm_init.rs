//! Native child `v8::Context` initialization for same-origin `<iframe>` realms.
//!
//! Architecture & safety invariants:
//! - **Zero per-iframe `v8::Global<v8::Context>` or `v8::Global<v8::Object>`**:
//!   returns `(child_global, child_doc, anchor)` as V8 `Local`s to be stored
//!   exclusively in `v8::Private` slots on the `HTMLIFrameElement` wrapper.
//! - **Zero per-iframe `v8::FunctionTemplate` leaks**: caches exactly 3
//!   isolate-level templates (`Window`, `Navigator`, `Screen`) in
//!   [`IframeRealmTemplates`]; all per-realm delegators live in `mirror_msg.rs`
//!   and use GC-collectable `v8::Function::builder`.

use super::super::arena_ops::{get_attr, with_dom};
use super::super::document::iframe_doc::{
    create_iframe_document_in_current_context, install_window_document_accessor,
    set_iframe_document_html,
};
use super::super::spa_loader;
use super::super::wrapper::{try_node_id, PRIV_WIN_DOCUMENT};
use super::mirror_msg::{
    eval_html_scripts_in_child, install_bidirectional_post_message, install_dpr_accessor,
    install_mirrored_singleton,
};
use super::register_nested_iframe;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::native_fns::{install_native_fp_tostring, IframeRealmStore};
use crate::js_runtime::webidl::builder::{
    define_on_global, get_prop, set_private, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::{self, navigation};
use deno_core::{v8, JsRuntime};

/// Per-isolate cached `FunctionTemplate`s for child-realm `Window`,
/// `Navigator`, and `Screen` (allocated ONCE per isolate — zero per-iframe
/// template growth).
struct IframeRealmTemplates {
    window_tmpl: v8::Global<v8::FunctionTemplate>,
    navigator_tmpl: v8::Global<v8::FunctionTemplate>,
    screen_tmpl: v8::Global<v8::FunctionTemplate>,
}

fn illegal_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(scope, "Illegal constructor");
}

fn build_singleton_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
    inherit_event_target: bool,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let tmpl = v8::FunctionTemplate::builder(illegal_ctor_cb)
        .length(0)
        .build(scope);
    if let Some(n) = v8_str(scope, name) {
        tmpl.set_class_name(n);
        let tag_sym = v8::Symbol::get_to_string_tag(scope);
        tmpl.prototype_template(scope).set_with_attr(
            tag_sym.into(),
            n.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    tmpl.read_only_prototype();
    if inherit_event_target {
        if let Some(et) = WebIdlStore::get_template(scope, InterfaceId::EventTarget) {
            tmpl.inherit(et);
        }
    }
    tmpl
}

impl IframeRealmTemplates {
    fn ensure(scope: &mut v8::PinScope) {
        if scope.get_slot::<Self>().is_some() {
            return;
        }
        let win = build_singleton_template(scope, "Window", true);
        let nav = build_singleton_template(scope, "Navigator", false);
        let scr = build_singleton_template(scope, "Screen", false);
        let entry = Self {
            window_tmpl: v8::Global::new(scope, win),
            navigator_tmpl: v8::Global::new(scope, nav),
            screen_tmpl: v8::Global::new(scope, scr),
        };
        scope.set_slot(entry);
    }

    fn get_all<'s>(
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<(
        v8::Local<'s, v8::FunctionTemplate>,
        v8::Local<'s, v8::FunctionTemplate>,
        v8::Local<'s, v8::FunctionTemplate>,
    )> {
        Self::ensure(scope);
        let slot = scope.get_slot::<Self>()?;
        Some((
            v8::Local::new(scope, &slot.window_tmpl),
            v8::Local::new(scope, &slot.navigator_tmpl),
            v8::Local::new(scope, &slot.screen_tmpl),
        ))
    }
}

/// Snapshot of parent-window metrics and objects collected before entering
/// `child_ctx` so child initialization stays fast and deterministic.
struct ParentSnapshot<'s> {
    parent_win: v8::Local<'s, v8::Object>,
    top_win: v8::Local<'s, v8::Object>,
    parent_href: String,
    parent_origin: String,
    inner_width: f64,
    inner_height: f64,
    outer_width: f64,
    outer_height: f64,
    screen_x: f64,
    screen_y: f64,
    dpr: f64,
    nav_obj: Option<v8::Local<'s, v8::Object>>,
    nav_proto: Option<v8::Local<'s, v8::Object>>,
    screen_obj: Option<v8::Local<'s, v8::Object>>,
    screen_proto: Option<v8::Local<'s, v8::Object>>,
    visual_viewport: Option<v8::Local<'s, v8::Value>>,
    is_secure: bool,
    cross_origin_isolated: bool,
    orig_fp_tostring: Option<v8::Global<v8::Function>>,
    native_tag_sym: Option<v8::Global<v8::Symbol>>,
}

fn read_num_prop(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
    dflt: f64,
) -> f64 {
    v8::tc_scope!(let tc, scope);
    get_prop(tc, obj, key)
        .and_then(|v| v.number_value(tc))
        .filter(|v| v.is_finite())
        .unwrap_or(dflt)
}

fn resolve_top_window<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    start: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let mut cur = start;
    for _ in 0..32 {
        let Some(next) =
            get_prop(scope, cur, "parent").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        else {
            break;
        };
        if next.strict_equals(cur.into()) {
            break;
        }
        cur = next;
    }
    cur
}

fn capture_parent_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_win: v8::Local<'s, v8::Object>,
) -> ParentSnapshot<'s> {
    let top_win = resolve_top_window(scope, parent_win);
    let (parent_href, parent_origin) = {
        v8::tc_scope!(let tc, scope);
        let loc = get_prop(tc, parent_win, "location")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
        let href = loc
            .and_then(|l| get_prop(tc, l, "href"))
            .and_then(|v| to_rust_string(tc, v))
            .unwrap_or_default();
        let origin = loc
            .and_then(|l| get_prop(tc, l, "origin"))
            .and_then(|v| to_rust_string(tc, v))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "null".to_string());
        (href, origin)
    };

    let nav_obj = get_prop(scope, parent_win, "navigator")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let nav_proto = get_prop(scope, parent_win, "Navigator")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|c| get_prop(scope, c, "prototype"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let screen_obj = get_prop(scope, parent_win, "screen")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let screen_proto = get_prop(scope, parent_win, "Screen")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|c| get_prop(scope, c, "prototype"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let visual_viewport =
        get_prop(scope, parent_win, "visualViewport").filter(|v| !v.is_undefined());

    let (is_secure, cross_origin_isolated, orig_fp_tostring, native_tag_sym) = {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        let (sec, coi) = op_state
            .try_borrow::<StealthState>()
            .map(|s| (s.is_secure_context, s.cross_origin_isolated))
            .unwrap_or((true, false));
        let (orig, sym) = op_state
            .try_borrow::<IframeRealmStore>()
            .map(|st| {
                let o = st
                    .orig_fp_tostring
                    .as_ref()
                    .map(|g| v8::Global::new(scope, v8::Local::new(scope, g)));
                let s = st
                    .native_tag_sym
                    .as_ref()
                    .map(|g| v8::Global::new(scope, v8::Local::new(scope, g)));
                (o, s)
            })
            .unwrap_or((None, None));
        (sec, coi, orig, sym)
    };

    ParentSnapshot {
        parent_win,
        top_win,
        parent_href,
        parent_origin,
        inner_width: read_num_prop(scope, parent_win, "innerWidth", 1920.0),
        inner_height: read_num_prop(scope, parent_win, "innerHeight", 1080.0),
        outer_width: read_num_prop(scope, parent_win, "outerWidth", 1920.0),
        outer_height: read_num_prop(scope, parent_win, "outerHeight", 1080.0),
        screen_x: read_num_prop(scope, parent_win, "screenX", 0.0),
        screen_y: read_num_prop(scope, parent_win, "screenY", 0.0),
        dpr: read_num_prop(scope, parent_win, "devicePixelRatio", 1.0),
        nav_obj,
        nav_proto,
        screen_obj,
        screen_proto,
        visual_viewport,
        is_secure,
        cross_origin_isolated,
        orig_fp_tostring,
        native_tag_sym,
    }
}

const WINDOW_ON_HANDLERS: &[&str] = &[
    "onabort",
    "onafterprint",
    "onanimationcancel",
    "onanimationend",
    "onanimationiteration",
    "onanimationstart",
    "onappinstalled",
    "onauxclick",
    "onbeforeinput",
    "onbeforeinstallprompt",
    "onbeforematch",
    "onbeforeprint",
    "onbeforetoggle",
    "onbeforeunload",
    "onbeforexrselect",
    "onblur",
    "oncancel",
    "oncanplay",
    "oncanplaythrough",
    "onchange",
    "onclick",
    "onclose",
    "oncommand",
    "oncontentvisibilityautostatechange",
    "oncontextlost",
    "oncontextmenu",
    "oncontextrestored",
    "oncuechange",
    "ondblclick",
    "ondrag",
    "ondragend",
    "ondragenter",
    "ondragleave",
    "ondragover",
    "ondragstart",
    "ondrop",
    "ondurationchange",
    "onemptied",
    "onended",
    "onfocus",
    "onformdata",
    "ongamepadconnected",
    "ongamepaddisconnected",
    "ongotpointercapture",
    "onhashchange",
    "oninput",
    "oninvalid",
    "onkeydown",
    "onkeypress",
    "onkeyup",
    "onlanguagechange",
    "onload",
    "onloadeddata",
    "onloadedmetadata",
    "onloadstart",
    "onlostpointercapture",
    "onmessage",
    "onmessageerror",
    "onmousedown",
    "onmouseenter",
    "onmouseleave",
    "onmousemove",
    "onmouseout",
    "onmouseover",
    "onmouseup",
    "onmousewheel",
    "onoffline",
    "ononline",
    "onpagehide",
    "onpagereveal",
    "onpageshow",
    "onpageswap",
    "onpause",
    "onplay",
    "onplaying",
    "onpointercancel",
    "onpointerdown",
    "onpointerenter",
    "onpointerleave",
    "onpointermove",
    "onpointerout",
    "onpointerover",
    "onpointerrawupdate",
    "onpointerup",
    "onpopstate",
    "onprogress",
    "onratechange",
    "onrejectionhandled",
    "onreset",
    "onresize",
    "onscroll",
    "onscrollend",
    "onscrollsnapchange",
    "onscrollsnapchanging",
    "onsearch",
    "onsecuritypolicyviolation",
    "onseeked",
    "onseeking",
    "onselect",
    "onselectionchange",
    "onselectstart",
    "onslotchange",
    "onstalled",
    "onstorage",
    "onsubmit",
    "onsuspend",
    "ontimeupdate",
    "ontoggle",
    "ontransitioncancel",
    "ontransitionend",
    "ontransitionrun",
    "ontransitionstart",
    "onunhandledrejection",
    "onunload",
    "onvolumechange",
    "onwaiting",
    "onwebkitanimationend",
    "onwebkitanimationiteration",
    "onwebkitanimationstart",
    "onwebkittransitionend",
    "onwheel",
];

fn set_enum_prop(
    cs: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    val: v8::Local<v8::Value>,
) {
    if let Some(k) = v8_str(cs, name) {
        let _ = obj.define_own_property(cs, k.into(), val, v8::PropertyAttribute::NONE);
    }
}

/// Create and initialize a full native child `v8::Context` for a same-origin
/// `<iframe>` element. Returns `(child_global, child_document, anchor)` with
/// ZERO `v8::Global<v8::Context>` or per-iframe `v8::Global<v8::Object>` roots.
pub(super) fn create_same_origin_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_win: v8::Local<'s, v8::Object>,
    iframe_el: v8::Local<'s, v8::Object>,
    initial_srcdoc: &str,
    same_origin_src: Option<&str>,
) -> Option<(
    v8::Local<'s, v8::Object>,
    v8::Local<'s, v8::Object>,
    v8::Local<'s, v8::Object>,
)> {
    let (win_tmpl, nav_tmpl, scr_tmpl) = IframeRealmTemplates::get_all(scope)?;
    let snap = capture_parent_snapshot(scope, parent_win);
    let iframe_name = try_node_id(scope, iframe_el.into())
        .and_then(|id| with_dom(scope, |dom| get_attr(dom, id, "name")).flatten())
        .unwrap_or_default();

    let child_ctx = v8::Context::new(scope, v8::ContextOptions::default());
    let parent_tok = scope.get_current_context().get_security_token(scope);
    child_ctx.set_security_token(parent_tok);

    let (child_global, iframe_doc, anchor) = {
        let cs = &mut v8::ContextScope::new(scope, child_ctx);
        let anchor = v8::Object::new(cs);
        let child_global = child_ctx.global(cs);

        // 1. Install all registered native WebIDL interfaces & context hooks.
        webidl::install_in_current_context(cs);
        webidl::apply_secure_context(cs, snap.is_secure);

        if !snap.cross_origin_isolated {
            if let Some(sab_k) = v8_str(cs, "SharedArrayBuffer") {
                if child_global.delete(cs, sab_k.into()) != Some(true) {
                    let _ = child_global.define_own_property(
                        cs,
                        sab_k.into(),
                        v8::undefined(cs).into(),
                        v8::PropertyAttribute::DONT_ENUM,
                    );
                }
            }
        }

        // 2. Genuine-native Function.prototype.toString in child realm.
        if let Some(ref orig) = snap.orig_fp_tostring {
            install_native_fp_tostring(cs, orig, snap.native_tag_sym.as_ref());
        }

        // 3. Realm-distinct `Window` constructor + `child_global.[[Prototype]]`.
        if let Some(win_fn) = win_tmpl.get_function(cs) {
            if let Some(n) = v8_str(cs, "Window") {
                win_fn.set_name(n);
            }
            if let Some(et_ctor) = WebIdlStore::get_constructor(cs, InterfaceId::EventTarget) {
                win_fn.set_prototype(cs, et_ctor.into());
            }
            define_on_global(cs, "Window", win_fn.into());
            if let Some(proto_val) = get_prop(cs, win_fn.into(), "prototype") {
                child_global.set_prototype(cs, proto_val);
            }
        }

        // 4. Realm-distinct `Navigator` / `Screen` constructors & singletons.
        install_mirrored_singleton(
            cs,
            child_global,
            nav_tmpl,
            "Navigator",
            "navigator",
            snap.nav_proto,
            snap.nav_obj,
        );
        install_mirrored_singleton(
            cs,
            child_global,
            scr_tmpl,
            "Screen",
            "screen",
            snap.screen_proto,
            snap.screen_obj,
        );

        // 5. Frame tree, viewport, and Window metadata properties.
        for key in ["window", "self", "globalThis", "frames"] {
            set_enum_prop(cs, child_global, key, child_global.into());
        }
        set_enum_prop(cs, child_global, "parent", snap.parent_win.into());
        set_enum_prop(cs, child_global, "top", snap.top_win.into());
        set_enum_prop(cs, child_global, "frameElement", iframe_el.into());
        let null_val: v8::Local<v8::Value> = v8::null(cs).into();
        let zero_val: v8::Local<v8::Value> = v8::Integer::new(cs, 0).into();
        let false_val: v8::Local<v8::Value> = v8::Boolean::new(cs, false).into();
        let secure_val: v8::Local<v8::Value> = v8::Boolean::new(cs, snap.is_secure).into();
        let coi_val: v8::Local<v8::Value> = v8::Boolean::new(cs, snap.cross_origin_isolated).into();
        set_enum_prop(cs, child_global, "opener", null_val);
        set_enum_prop(cs, child_global, "length", zero_val);
        set_enum_prop(cs, child_global, "closed", false_val);
        set_enum_prop(cs, child_global, "isSecureContext", secure_val);
        set_enum_prop(cs, child_global, "crossOriginIsolated", coi_val);
        if let Some(s) = v8_str(cs, &iframe_name) {
            set_enum_prop(cs, child_global, "name", s.into());
        }
        if let Some(empty) = v8_str(cs, "") {
            set_enum_prop(cs, child_global, "status", empty.into());
            set_enum_prop(cs, child_global, "defaultStatus", empty.into());
        }
        let origin_str = same_origin_src
            .and_then(|u| url::Url::parse(u).ok())
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_else(|| snap.parent_origin.clone());
        if let Some(os) = v8_str(cs, &origin_str) {
            set_enum_prop(cs, child_global, "origin", os.into());
        }
        for (k, v) in [
            ("innerWidth", snap.inner_width),
            ("innerHeight", snap.inner_height),
            ("outerWidth", snap.outer_width),
            ("outerHeight", snap.outer_height),
            ("screenX", snap.screen_x),
            ("screenY", snap.screen_y),
            ("screenLeft", snap.screen_x),
            ("screenTop", snap.screen_y),
        ] {
            let num_val: v8::Local<v8::Value> = v8::Number::new(cs, v).into();
            set_enum_prop(cs, child_global, k, num_val);
        }
        let zero = v8::Integer::new(cs, 0);
        for key in ["scrollX", "scrollY", "pageXOffset", "pageYOffset"] {
            set_enum_prop(cs, child_global, key, zero.into());
        }
        if let Some(vv) = snap.visual_viewport {
            set_enum_prop(cs, child_global, "visualViewport", vv);
        }
        install_dpr_accessor(cs, child_global, snap.dpr);

        // 6. Standard `on*` event handler slots (null) & bidirectional postMessage.
        let null_v: v8::Local<v8::Value> = v8::null(cs).into();
        for &handler in WINDOW_ON_HANDLERS {
            set_enum_prop(cs, child_global, handler, null_v);
        }
        install_bidirectional_post_message(cs, child_global, snap.parent_win);

        // 7. Native child-realm `Location` & `HTMLDocument`.
        let initial_url = same_origin_src.unwrap_or("about:blank");
        navigation::set_context_location_url(cs, initial_url);

        let iframe_doc =
            create_iframe_document_in_current_context(cs, Some(child_global), initial_srcdoc)?;
        set_private(cs, child_global, PRIV_WIN_DOCUMENT, iframe_doc.into());
        install_window_document_accessor(cs);

        // Register any nested iframes already present in initial `srcdoc`.
        if !initial_srcdoc.is_empty() {
            register_nested_iframe(cs, iframe_doc, iframe_doc);
            eval_html_scripts_in_child(cs, initial_srcdoc, None);
        }

        // 8. Same-origin `src` fetch, DOM population, and script execution.
        if let Some(src_url) = same_origin_src {
            let doc_html = spa_loader::sync_fetch_text(cs, src_url, &snap.parent_href);
            if !doc_html.is_empty() && doc_html.len() < 5_000_000 {
                set_iframe_document_html(cs, iframe_doc, &doc_html);
                eval_html_scripts_in_child(cs, &doc_html, Some(src_url));
            }
        }

        (child_global, iframe_doc, anchor)
    };

    Some((child_global, iframe_doc, anchor))
}
