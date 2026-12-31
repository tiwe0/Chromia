//! Native child `v8::Context` initialization for same-origin `<iframe>` realms.
//!
//! Architecture & safety invariants:
//! - **Zero per-iframe `v8::Global<v8::Context>` or `v8::Global<v8::Object>`**:
//!   returns `(child_global, child_doc, anchor)` as V8 `Local`s to be stored
//!   exclusively in `v8::Private` slots on the `HTMLIFrameElement` wrapper.
//! - **Zero per-iframe `v8::FunctionTemplate` leaks**: `Window`, `Screen`,
//!   `Navigator`, `Intl`/`Date`, and all Wave 1..9 WebIDL interfaces are
//!   installed natively via `webidl::install_in_current_context(cs)` from the
//!   isolate's shared `WebIdlStore` templates.

use super::super::arena_ops::{get_attr, has_attr, with_dom};
use super::super::document::iframe_doc::{
    create_iframe_document_in_current_context, install_window_document_accessor,
    set_iframe_document_html,
};
use super::super::spa_loader;
use super::super::wrapper::{PRIV_WIN_DOCUMENT, try_node_id};
use super::mirror_msg::{eval_html_scripts_in_child, install_bidirectional_post_message};
use super::register_nested_iframe;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{get_prop, set_private, to_rust_string, v8_str};
use crate::js_runtime::webidl::{self, navigation, window_env};
use deno_core::{JsRuntime, v8};

/// Snapshot of parent-window relationships & security metadata captured before
/// entering `child_ctx`.
struct ParentSnapshot<'s> {
    parent_win: v8::Local<'s, v8::Object>,
    top_win: v8::Local<'s, v8::Object>,
    parent_href: String,
    parent_origin: String,
    is_secure: bool,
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
            .filter(|s| !s.is_empty() && s != "null")
            .or_else(|| {
                get_prop(tc, parent_win, "origin")
                    .and_then(|v| to_rust_string(tc, v))
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "null".to_string());
        (href, origin)
    };

    let is_secure = {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        op_state
            .try_borrow::<StealthState>()
            .map(|s| s.is_secure_context)
            .unwrap_or(true)
    };

    ParentSnapshot {
        parent_win,
        top_win,
        parent_href,
        parent_origin,
        is_secure,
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
/// `<iframe>` element, optionally reusing `preloaded_html` for a same-origin
/// `src` iframe so Wave IV enumeration and async targeting never issue
/// duplicate synchronous HTTP fetches.
///
/// Returns `(child_global, child_document, anchor)` with ZERO
/// `v8::Global<v8::Context>` or per-iframe `v8::Global<v8::Object>` roots.
pub(super) fn create_same_origin_realm_with_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_win: v8::Local<'s, v8::Object>,
    iframe_el: v8::Local<'s, v8::Object>,
    initial_srcdoc: &str,
    same_origin_src: Option<&str>,
    preloaded_html: Option<&str>,
) -> Option<(
    v8::Local<'s, v8::Object>,
    v8::Local<'s, v8::Object>,
    v8::Local<'s, v8::Object>,
)> {
    let snap = capture_parent_snapshot(scope, parent_win);
    let iframe_node_id = try_node_id(scope, iframe_el.into());
    let iframe_name = iframe_node_id
        .and_then(|id| with_dom(scope, |dom| get_attr(dom, id, "name")).flatten())
        .unwrap_or_default();
    let has_srcdoc_attr = iframe_node_id
        .and_then(|id| with_dom(scope, |dom| has_attr(dom, id, "srcdoc")))
        .unwrap_or(false);

    let child_ctx = v8::Context::new(scope, v8::ContextOptions::default());
    let parent_tok = scope.get_current_context().get_security_token(scope);
    child_ctx.set_security_token(parent_tok);

    let (child_global, iframe_doc, anchor) = {
        let cs = &mut v8::ContextScope::new(scope, child_ctx);
        let anchor = v8::Object::new(cs);
        let child_global = child_ctx.global(cs);

        // 1. Install all registered native WebIDL interfaces & context hooks
        //    (Window -> WindowProperties -> EventTarget, Screen, Navigator,
        //    Intl/Date TZ wrappers, DOM, CSSOM, Canvas, WebGL, WebGPU,
        //    surface stubs, and native Function.prototype.toString).
        webidl::install_in_current_context(cs);
        webidl::apply_secure_context_to_new_realm(cs, snap.is_secure);
        webidl::stealth_cleanup::apply_ios_device_event_permissions(cs);
        webidl::stealth_cleanup::purge_internal_globals(cs);

        // 3. Wire iframe-specific frame-tree slots (`parent`, `top`, `frameElement`,
        //    `name`, `origin`) without redefining non-configurable `window`/`top`.
        set_private(
            cs,
            child_global,
            window_env::PRIV_WIN_PARENT,
            snap.parent_win.into(),
        );
        set_private(
            cs,
            child_global,
            window_env::PRIV_WIN_TOP,
            snap.top_win.into(),
        );
        set_private(
            cs,
            child_global,
            window_env::PRIV_WIN_FRAME_ELEMENT,
            iframe_el.into(),
        );
        if let (Some(k), Some(v)) = (v8_str(cs, "name"), v8_str(cs, &iframe_name)) {
            let _ = child_global.set(cs, k.into(), v.into());
        }

        // Inherit parent origin for `about:blank` / `srcdoc` iframes so
        // `cw.origin` matches Chrome 148 & `postMessage` targetOrigin checks.
        if same_origin_src.is_none()
            && snap.parent_origin != "null"
            && let Some(os) = v8_str(cs, &snap.parent_origin)
        {
            set_enum_prop(cs, child_global, "origin", os.into());
        }

        // 4. Standard `on*` event handler slots (null) & bidirectional postMessage.
        let null_v: v8::Local<v8::Value> = v8::null(cs).into();
        for &handler in WINDOW_ON_HANDLERS {
            if let Some(k) = v8_str(cs, handler)
                && child_global.has_own_property(cs, k.into()) != Some(true)
            {
                let _ = child_global.define_own_property(
                    cs,
                    k.into(),
                    null_v,
                    v8::PropertyAttribute::NONE,
                );
            }
        }
        install_bidirectional_post_message(cs, child_global, snap.parent_win);

        // 5. Native child-realm `Location` & `HTMLDocument`.
        let initial_url = same_origin_src.unwrap_or(if has_srcdoc_attr {
            "about:srcdoc"
        } else {
            "about:blank"
        });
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

        // 6. Same-origin `src` fetch (or preloaded HTML), DOM population, and script execution.
        if let Some(src_url) = same_origin_src {
            let owned_html;
            let doc_html = match preloaded_html {
                Some(pre) => pre,
                None => {
                    owned_html = spa_loader::sync_fetch_text(cs, src_url, &snap.parent_href);
                    owned_html.as_str()
                }
            };
            if !doc_html.is_empty() && doc_html.len() < 5_000_000 {
                set_iframe_document_html(cs, iframe_doc, doc_html);
                eval_html_scripts_in_child(cs, doc_html, Some(src_url));
            }
        }

        (child_global, iframe_doc, anchor)
    };

    Some((child_global, iframe_doc, anchor))
}
