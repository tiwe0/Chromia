//! Native V8 WHATWG HTML §6.12 Popover API on `HTMLElement`:
//! `popover` (getter/setter), `showPopover(options?)`, `hidePopover()`, and
//! `togglePopover(options?)`, wired to `ElementData.popover_open` for live
//! `:popover-open` / `:open` CSS selector matching.

use super::super::arena_ops::{get_attr, is_connected, mark_layout_dirty, with_dom, with_dom_mut};
use super::{remove_reflected_attr, require_html_id, set_reflected_attr};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{
    throw_dom_exception, to_rust_string, try_get_opt_bool, v8_str,
};
use crate::js_runtime::webidl::events::{dispatch_event_on, new_event};
use deno_core::v8;

/// Resolve the HTML §6.12.1 enumerated `popover` attribute value:
/// - absent -> `None`
/// - `""` or `"auto"` (ASCII case-insensitive) -> `Some("auto")`
/// - `"hint"` (ASCII case-insensitive) -> `Some("hint")`
/// - `"manual"` or any other invalid value -> `Some("manual")`
fn parse_popover_state(attr: Option<&str>) -> Option<&'static str> {
    match attr {
        None => None,
        Some(v) if v.is_empty() || v.eq_ignore_ascii_case("auto") => Some("auto"),
        Some(v) if v.eq_ignore_ascii_case("hint") => Some("hint"),
        Some(_) => Some("manual"),
    }
}

/// Read `(popover_state, is_connected, is_popover_open)` in a single scoped
/// `DomState` borrow (dropped before any JS execution or event dispatch).
fn read_popover_flags(scope: &v8::PinScope, id: u32) -> (Option<&'static str>, bool, bool) {
    with_dom(scope, |dom| {
        let attr = get_attr(dom, id, "popover");
        let state = parse_popover_state(attr.as_deref());
        let conn = is_connected(dom, id);
        let open = dom
            .get(NodeId::from_raw(id))
            .and_then(|n| n.as_element())
            .is_some_and(|e| e.popover_open);
        (state, conn, open)
    })
    .unwrap_or((None, false, false))
}

fn set_popover_open(scope: &v8::PinScope, id: u32, open: bool) {
    let _ = with_dom_mut(scope, |dom| {
        if let Some(el) = dom
            .get_mut(NodeId::from_raw(id))
            .and_then(|n| n.as_element_mut())
        {
            el.popover_open = open;
        }
    });
    mark_layout_dirty(scope);
}

/// Dispatch a `beforetoggle` or `toggle` event carrying `oldState` and
/// `newState` own read-only properties. Returns `true` if not canceled.
fn dispatch_toggle_event(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    event_type: &str,
    old_state: &str,
    new_state: &str,
    cancelable: bool,
) -> bool {
    let Some(ev) = new_event(scope, event_type, false, cancelable) else {
        return true;
    };
    if let (Some(k), Some(v)) = (v8_str(scope, "oldState"), v8_str(scope, old_state)) {
        let _ = ev.define_own_property(
            scope,
            k.into(),
            v.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
        );
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "newState"), v8_str(scope, new_state)) {
        let _ = ev.define_own_property(
            scope,
            k.into(),
            v.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
        );
    }
    dispatch_event_on(scope, el, ev).unwrap_or(true)
}

/// Show a popover per WHATWG HTML §6.12 (`showPopover`). Returns `false` if a
/// WebIDL exception was thrown.
fn show_popover_inner(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, id: u32) -> bool {
    let (state, conn, open) = read_popover_flags(scope, id);
    if state.is_none() {
        throw_dom_exception(
            scope,
            "Failed to execute 'showPopover' on 'HTMLElement': Not supported on elements that are not popovers.",
            "NotSupportedError",
        );
        return false;
    }
    if !conn {
        throw_dom_exception(
            scope,
            "Failed to execute 'showPopover' on 'HTMLElement': Invalid on disconnected popover elements.",
            "InvalidStateError",
        );
        return false;
    }
    if open {
        return true;
    }

    if !dispatch_toggle_event(scope, el, "beforetoggle", "closed", "open", true) {
        return true;
    }

    // Re-check post-`beforetoggle`: listener may have disconnected or mutated `popover`.
    let (state_after, conn_after, open_after) = read_popover_flags(scope, id);
    if state_after.is_none() || !conn_after || open_after {
        return true;
    }

    set_popover_open(scope, id, true);
    let _ = dispatch_toggle_event(scope, el, "toggle", "closed", "open", false);
    true
}

/// Hide a popover per WHATWG HTML §6.12 (`hidePopover`). Returns `false` if a
/// WebIDL exception was thrown.
fn hide_popover_inner(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, id: u32) -> bool {
    let (state, _conn, open) = read_popover_flags(scope, id);
    if state.is_none() {
        throw_dom_exception(
            scope,
            "Failed to execute 'hidePopover' on 'HTMLElement': Not supported on elements that are not popovers.",
            "NotSupportedError",
        );
        return false;
    }
    if !open {
        return true;
    }

    let _ = dispatch_toggle_event(scope, el, "beforetoggle", "open", "closed", false);
    set_popover_open(scope, id, false);
    let _ = dispatch_toggle_event(scope, el, "toggle", "open", "closed", false);
    true
}

pub(super) fn html_get_popover<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let state = with_dom(scope, |dom| {
        let attr = get_attr(dom, id, "popover");
        parse_popover_state(attr.as_deref())
    })
    .flatten();
    match state.and_then(|s| v8_str(scope, s)) {
        Some(v) => rv.set(v.into()),
        None => rv.set_null(),
    }
}

pub(super) fn html_set_popover<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let val = args.get(0);
    if val.is_null_or_undefined() {
        set_popover_open(scope, id, false);
        remove_reflected_attr(scope, this, id, "popover");
        return;
    }
    let Some(s) = to_rust_string(scope, val) else {
        return;
    };
    set_reflected_attr(scope, this, id, "popover", s);
}

pub(super) fn html_show_popover<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let _ = show_popover_inner(scope, this, id);
}

pub(super) fn html_hide_popover<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let _ = hide_popover_inner(scope, this, id);
}

pub(super) fn html_toggle_popover<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };

    let opt = args.get(0);
    let force: Option<bool> = if opt.is_undefined() || opt.is_null() {
        None
    } else if opt.is_boolean() {
        Some(opt.boolean_value(scope))
    } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(opt) {
        match try_get_opt_bool(scope, obj, "force") {
            Ok(b) => b,
            Err(()) => return,
        }
    } else {
        Some(opt.boolean_value(scope))
    };

    let (state, conn, is_open) = read_popover_flags(scope, id);
    if state.is_none() {
        throw_dom_exception(
            scope,
            "Failed to execute 'togglePopover' on 'HTMLElement': Not supported on elements that are not popovers.",
            "NotSupportedError",
        );
        return;
    }
    let currently_showing = is_open && conn;
    let should_open = force.unwrap_or(!currently_showing);
    let ok = if should_open {
        show_popover_inner(scope, this, id)
    } else {
        hide_popover_inner(scope, this, id)
    };
    if !ok {
        return;
    }
    let (final_state, final_conn, final_open) = read_popover_flags(scope, id);
    rv.set_bool(final_state.is_some() && final_conn && final_open);
}
