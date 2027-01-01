//! Instant, event-faithful native CDP keyboard & text editing
//! (`Input.dispatchKeyEvent`, `Input.insertText`), factored out of `input.rs`
//! to keep every file strictly under 800 lines.

use deno_core::v8;

use crate::cdp::input::{
    ModFlags, MouseEvSpec, PRIV_ELEMENT_TYPED, activate_default_click, call_noargs,
    construct_event, dispatch_mouse_ev, flush_dirty_input_change, is_default_prevented,
    is_disabled, mark_dirty_input, set_bool, set_i32, set_str, submit_form, tag_upper,
};
use crate::cdp::types::KeyEventParams;
use crate::dom::NodeId;
use crate::host::HostError;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::with_dom;
use crate::js_runtime::webidl::dom::wrapper::{get_scroll, set_scroll, try_node_id, wrap_node};
use crate::js_runtime::webidl::events::new_event;
use crate::js_runtime::webidl::window_env::{get_scroll_xy, set_scroll_xy};
use crate::page::Page;
use crate::stealth::humanize::events::dispatch_trusted;

const PRIV_CARET_EXPLICIT: &str = "__chromia_caret_explicit__";

/// Compile and attach inline HTML `on<type>="..."` attributes along the event
/// path if not already compiled or overridden by JS.
pub(super) fn hydrate_inline_handlers(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
    bubbles: bool,
) {
    let Some(start_raw) = try_node_id(scope, target.into()) else {
        return;
    };
    let ev_lower = ev_type.to_ascii_lowercase();
    let on_name = format!("on{ev_lower}");
    let candidates: Vec<(u32, String)> = with_dom(scope, |dom| {
        let mut out = Vec::new();
        let mut cur = Some(NodeId::from_raw(start_raw));
        let limit = if bubbles { 256 } else { 1 };
        for _ in 0..limit {
            let Some(nid) = cur else { break };
            let Some(node) = dom.get(nid) else { break };
            if let Some(el) = node.as_element()
                && let Some(attr) = el
                    .attrs
                    .iter()
                    .find(|a| a.name.local.eq_ignore_ascii_case(&on_name))
                && !attr.value.trim().is_empty()
            {
                out.push((nid.to_raw(), attr.value.to_string()));
            }
            cur = node.parent;
        }
        out
    })
    .unwrap_or_default();

    if candidates.is_empty() {
        return;
    }
    let src_key = format!("__cdp_inline_on_{ev_lower}__");
    for (nid, code) in candidates {
        let Some(el) = wrap_node(scope, nid) else {
            continue;
        };
        let prev_src = get_private(scope, el, &src_key).and_then(|v| to_rust_string(scope, v));
        if prev_src.as_deref() == Some(code.as_str()) {
            continue;
        }
        if prev_src.is_none() && get_prop(scope, el, &on_name).is_some_and(|v| v.is_function()) {
            continue;
        }
        let (Some(src_v8), Some(ev_arg), Some(on_key)) = (
            v8_str(scope, &code),
            v8_str(scope, "event"),
            v8_str(scope, &on_name),
        ) else {
            continue;
        };
        let mut source = v8::script_compiler::Source::new(src_v8, None);
        let compiled = {
            v8::tc_scope!(let tc, scope);
            v8::script_compiler::compile_function(
                tc,
                &mut source,
                &[ev_arg],
                &[],
                v8::script_compiler::CompileOptions::NoCompileOptions,
                v8::script_compiler::NoCacheReason::NoReason,
            )
        };
        if let Some(func) = compiled {
            let _ = el.set(scope, on_key.into(), func.into());
            set_private(scope, el, &src_key, src_v8.into());
        }
    }
}

pub(super) fn dispatch_cdp_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev: v8::Local<v8::Object>,
    ev_type: &str,
    bubbles: bool,
) {
    hydrate_inline_handlers(scope, target, ev_type, bubbles);
    dispatch_trusted(scope, target, ev);
}

fn is_overflow_scrollable(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, prop: &str) -> bool {
    let global = scope.get_current_context().global(scope);
    let Some(gcs) = get_prop(scope, global, "getComputedStyle")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return false;
    };
    let Some(prop_v8) = v8_str(scope, prop) else {
        return false;
    };
    v8::tc_scope!(let tc, scope);
    let Some(style) = gcs
        .call(tc, global.into(), &[el.into()])
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return false;
    };
    let Some(gpv) = get_prop(tc, style, "getPropertyValue")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return false;
    };
    let val = gpv
        .call(tc, style.into(), &[prop_v8.into()])
        .and_then(|v| to_rust_string(tc, v))
        .unwrap_or_default();
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "auto" | "scroll" | "overlay"
    )
}

/// Apply wheel scroll to the nearest CSS-scrollable container along `target`'s
/// ancestor chain (with scroll chaining), falling back to the window viewport.
pub(super) fn apply_wheel_scroll(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    dx: f64,
    dy: f64,
) {
    let mut cur = Some(target);
    for _ in 0..64 {
        let Some(el) = cur else { break };
        let tag = tag_upper(scope, el);
        if tag == "BODY" || tag == "HTML" {
            break;
        }
        let can_y = dy != 0.0 && is_overflow_scrollable(scope, el, "overflow-y");
        let can_x = dx != 0.0 && is_overflow_scrollable(scope, el, "overflow-x");
        if (can_y || can_x)
            && let Some(nid) = try_node_id(scope, el.into())
        {
            let sh = get_prop(scope, el, "scrollHeight")
                .and_then(|v| v.number_value(scope))
                .unwrap_or(0.0);
            let ch = get_prop(scope, el, "clientHeight")
                .and_then(|v| v.number_value(scope))
                .unwrap_or(0.0);
            let sw = get_prop(scope, el, "scrollWidth")
                .and_then(|v| v.number_value(scope))
                .unwrap_or(0.0);
            let cw = get_prop(scope, el, "clientWidth")
                .and_then(|v| v.number_value(scope))
                .unwrap_or(0.0);
            let (cur_top, cur_left) = get_scroll(scope, nid);
            let next_top = if can_y && sh > ch + 1.0 {
                (cur_top + dy).clamp(0.0, (sh - ch).max(0.0))
            } else {
                cur_top
            };
            let next_left = if can_x && sw > cw + 1.0 {
                (cur_left + dx).clamp(0.0, (sw - cw).max(0.0))
            } else {
                cur_left
            };
            if (next_top - cur_top).abs() > 0.01 || (next_left - cur_left).abs() > 0.01 {
                set_scroll(scope, nid, next_top, next_left);
                if let Some(ev) = new_event(scope, "scroll", false, false) {
                    dispatch_cdp_event(scope, el, ev, "scroll", false);
                }
                return;
            }
        }
        cur = get_prop(scope, el, "parentElement")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    }

    let (sx, sy) = get_scroll_xy(scope);
    set_scroll_xy(scope, (sx + dx).max(0.0), (sy + dy).max(0.0));
    let global = scope.get_current_context().global(scope);
    if let Some(ev) = new_event(scope, "scroll", false, false) {
        dispatch_trusted(scope, global, ev);
    }
}

fn dispatch_keyboard(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
    key: &str,
    code: &str,
    key_code: i32,
    mods: ModFlags,
    repeat: bool,
) -> bool {
    let init = v8::Object::new(scope);
    set_str(scope, init, "key", key);
    set_str(scope, init, "code", code);
    set_i32(scope, init, "keyCode", key_code);
    set_i32(scope, init, "which", key_code);
    if ev_type == "keypress" {
        set_i32(scope, init, "charCode", key_code);
    }
    set_bool(scope, init, "altKey", mods.alt);
    set_bool(scope, init, "ctrlKey", mods.ctrl);
    set_bool(scope, init, "metaKey", mods.meta);
    set_bool(scope, init, "shiftKey", mods.shift);
    set_bool(scope, init, "repeat", repeat);
    set_bool(scope, init, "bubbles", true);
    set_bool(scope, init, "cancelable", true);
    let Some(ev) = construct_event(scope, "KeyboardEvent", ev_type, init) else {
        return false;
    };
    dispatch_cdp_event(scope, target, ev, ev_type, true);
    is_default_prevented(scope, ev)
}

fn dispatch_input_ev(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
    input_type: &str,
    data: Option<&str>,
    cancelable: bool,
) -> bool {
    let init = v8::Object::new(scope);
    set_bool(scope, init, "bubbles", true);
    set_bool(scope, init, "cancelable", cancelable);
    set_str(scope, init, "inputType", input_type);
    if let Some(d) = data {
        set_str(scope, init, "data", d);
    }
    let ev = construct_event(scope, "InputEvent", ev_type, init)
        .or_else(|| new_event(scope, ev_type, true, cancelable));
    let Some(ev) = ev else { return false };
    dispatch_cdp_event(scope, target, ev, ev_type, true);
    is_default_prevented(scope, ev)
}

fn is_readonly(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    get_prop(scope, el, "readOnly").is_some_and(|v| v.boolean_value(scope))
}

fn is_content_editable(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    get_prop(scope, el, "isContentEditable").is_some_and(|v| v.boolean_value(scope))
}

fn is_text_editable(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, tag: &str) -> bool {
    if is_disabled(scope, el) || is_readonly(scope, el) {
        return false;
    }
    if tag == "TEXTAREA" || is_content_editable(scope, el) {
        return true;
    }
    if tag == "INPUT" {
        let ty = get_prop(scope, el, "type")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_else(|| "text".to_string())
            .to_ascii_lowercase();
        return !matches!(
            ty.as_str(),
            "checkbox" | "radio" | "submit" | "button" | "reset" | "file" | "image" | "hidden"
        );
    }
    false
}

fn active_key_target<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let doc = get_prop(scope, global, "document")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    get_prop(scope, doc, "activeElement")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .or_else(|| {
            get_prop(scope, doc, "body").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        })
        .or_else(|| {
            get_prop(scope, doc, "documentElement")
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        })
}

fn read_editable_value(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, tag: &str) -> String {
    if tag == "INPUT" || tag == "TEXTAREA" {
        return get_prop(scope, el, "value")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
    }
    if is_content_editable(scope, el) {
        return get_prop(scope, el, "textContent")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
    }
    String::new()
}

fn invoke_proto_value_setter(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    ctor_name: &str,
    next: &str,
) -> bool {
    let global = scope.get_current_context().global(scope);
    let Some(obj_ctor) =
        get_prop(scope, global, "Object").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return false;
    };
    let Some(get_desc) = get_prop(scope, obj_ctor, "getOwnPropertyDescriptor")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return false;
    };
    let Some(proto) = get_prop(scope, global, ctor_name)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|c| get_prop(scope, c, "prototype"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return false;
    };
    let (Some(vk), Some(nv)) = (v8_str(scope, "value"), v8_str(scope, next)) else {
        return false;
    };
    v8::tc_scope!(let tc, scope);
    let Some(desc) = get_desc
        .call(tc, obj_ctor.into(), &[proto.into(), vk.into()])
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return false;
    };
    let Some(setter) =
        get_prop(tc, desc, "set").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return false;
    };
    setter.call(tc, el.into(), &[nv.into()]).is_some() && !tc.has_caught()
}

fn set_editable_value(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, tag: &str, next: &str) {
    let ctor = match tag {
        "INPUT" => Some("HTMLInputElement"),
        "TEXTAREA" => Some("HTMLTextAreaElement"),
        _ => None,
    };
    if let Some(c) = ctor {
        if invoke_proto_value_setter(scope, el, c, next) {
            return;
        }
        set_str(scope, el, "value", next);
        return;
    }
    if is_content_editable(scope, el) {
        set_str(scope, el, "textContent", next);
    }
}

fn utf16_to_byte_idx(s: &str, utf16_pos: usize) -> usize {
    let mut acc = 0usize;
    for (b, ch) in s.char_indices() {
        if acc >= utf16_pos {
            return b;
        }
        acc += ch.len_utf16();
    }
    s.len()
}

fn read_caret_range(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    val: &str,
) -> (usize, usize) {
    let u16_len = val.encode_utf16().count();
    let explicit = get_private(scope, el, PRIV_CARET_EXPLICIT).is_some_and(|v| v.is_true());
    let s_opt = get_prop(scope, el, "selectionStart")
        .filter(|v| !v.is_null_or_undefined())
        .and_then(|v| v.uint32_value(scope))
        .map(|n| (n as usize).min(u16_len));
    let e_opt = get_prop(scope, el, "selectionEnd")
        .filter(|v| !v.is_null_or_undefined())
        .and_then(|v| v.uint32_value(scope))
        .map(|n| (n as usize).min(u16_len));
    match (s_opt, e_opt) {
        (Some(0), Some(0)) if !explicit && u16_len > 0 => (u16_len, u16_len),
        (Some(s), Some(e)) => (s.min(e), s.max(e)),
        _ => (u16_len, u16_len),
    }
}

fn set_caret_pos(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, pos: usize) {
    let yes = v8::Boolean::new(scope, true);
    set_private(scope, el, PRIV_CARET_EXPLICIT, yes.into());
    if let Some(f) = get_prop(scope, el, "setSelectionRange")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        let p = v8::Integer::new(scope, pos.min(i32::MAX as usize) as i32);
        v8::tc_scope!(let tc, scope);
        let _ = f.call(tc, el.into(), &[p.into(), p.into()]);
    }
}

fn edit_insert_text(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, tag: &str, text: &str) {
    if !is_text_editable(scope, el, tag) {
        return;
    }
    if dispatch_input_ev(scope, el, "beforeinput", "insertText", Some(text), true) {
        return;
    }
    let val = read_editable_value(scope, el, tag);
    let (s_u16, e_u16) = read_caret_range(scope, el, &val);
    let b0 = utf16_to_byte_idx(&val, s_u16);
    let b1 = utf16_to_byte_idx(&val, e_u16);
    let mut next = String::with_capacity(val.len() + text.len());
    next.push_str(&val[..b0]);
    next.push_str(text);
    next.push_str(&val[b1..]);
    let new_caret = s_u16 + text.encode_utf16().count();
    set_editable_value(scope, el, tag, &next);
    set_caret_pos(scope, el, new_caret);
    if let Some(nid) = try_node_id(scope, el.into()) {
        mark_dirty_input(scope, nid);
    }
    dispatch_input_ev(scope, el, "input", "insertText", Some(text), false);
}

fn edit_delete_char(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    tag: &str,
    backward: bool,
) {
    if !is_text_editable(scope, el, tag) {
        return;
    }
    let input_type = if backward {
        "deleteContentBackward"
    } else {
        "deleteContentForward"
    };
    if dispatch_input_ev(scope, el, "beforeinput", input_type, None, true) {
        return;
    }
    let val = read_editable_value(scope, el, tag);
    let (s_u16, e_u16) = read_caret_range(scope, el, &val);
    let (del_s, del_e, next_caret) = if s_u16 < e_u16 {
        (
            utf16_to_byte_idx(&val, s_u16),
            utf16_to_byte_idx(&val, e_u16),
            s_u16,
        )
    } else if backward {
        let b = utf16_to_byte_idx(&val, s_u16);
        let Some((prev_b, ch)) = val[..b].char_indices().next_back() else {
            set_caret_pos(scope, el, 0);
            return;
        };
        (prev_b, b, s_u16.saturating_sub(ch.len_utf16()))
    } else {
        let b = utf16_to_byte_idx(&val, s_u16);
        let Some(ch) = val[b..].chars().next() else {
            set_caret_pos(scope, el, s_u16);
            return;
        };
        (b, b + ch.len_utf8(), s_u16)
    };
    let mut next = String::with_capacity(val.len());
    next.push_str(&val[..del_s]);
    next.push_str(&val[del_e..]);
    set_editable_value(scope, el, tag, &next);
    set_caret_pos(scope, el, next_caret);
    if let Some(nid) = try_node_id(scope, el.into()) {
        mark_dirty_input(scope, nid);
    }
    dispatch_input_ev(scope, el, "input", input_type, None, false);
}

fn advance_tab_focus(scope: &mut v8::PinScope, current: v8::Local<v8::Object>, reverse: bool) {
    let global = scope.get_current_context().global(scope);
    let Some(doc) =
        get_prop(scope, global, "document").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(qsa) = get_prop(scope, doc, "querySelectorAll")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let sel = "a[href], button:not([disabled]), input:not([disabled]):not([type=\"hidden\"]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex=\"-1\"]), [contenteditable=\"true\"]";
    let Some(sel_v8) = v8_str(scope, sel) else {
        return;
    };
    let list = {
        v8::tc_scope!(let tc, scope);
        qsa.call(tc, doc.into(), &[sel_v8.into()])
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    };
    let Some(list) = list else { return };
    let len = get_prop(scope, list, "length")
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    let mut items = Vec::with_capacity(len as usize);
    let mut cur_idx = None;
    for i in 0..len {
        if let Some(item) = list
            .get_index(scope, i)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        {
            if item.strict_equals(current.into()) {
                cur_idx = Some(items.len());
            }
            items.push(item);
        }
    }
    if items.is_empty() {
        return;
    }
    let n = items.len();
    let next_idx = match (cur_idx, reverse) {
        (Some(i), false) => (i + 1) % n,
        (Some(i), true) => (i + n - 1) % n,
        (None, false) => 0,
        (None, true) => n - 1,
    };
    let next_el = items[next_idx];
    let next_id = try_node_id(scope, next_el.into());
    flush_dirty_input_change(scope, next_id);
    let yes = v8::Boolean::new(scope, true);
    set_private(scope, next_el, PRIV_ELEMENT_TYPED, yes.into());
    hydrate_inline_handlers(scope, next_el, "focus", false);
    call_noargs(scope, next_el, "focus");
}

fn infer_key_code(key: &str, explicit: Option<i32>) -> i32 {
    if let Some(vk) = explicit.filter(|&v| v > 0) {
        return vk;
    }
    match key {
        "Enter" => 13,
        "Tab" => 9,
        "Backspace" => 8,
        "Delete" => 46,
        "Escape" => 27,
        " " => 32,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Home" => 36,
        "End" => 35,
        s if s.chars().count() == 1 => s.chars().next().unwrap().to_ascii_uppercase() as i32,
        _ => 0,
    }
}

/// Instant native `Input.dispatchKeyEvent` (ZERO artificial sleeps).
pub fn dispatch_key_event(page: &mut Page, params: &KeyEventParams) -> Result<(), HostError> {
    page.pause_ambient_humanize();
    let mods = ModFlags::from_cdp(params.modifiers);
    let key = params
        .key
        .as_deref()
        .or(params.text.as_deref())
        .unwrap_or("");
    let code = params.code.as_deref().unwrap_or("");
    let key_code = infer_key_code(key, params.windows_virtual_key_code);
    let text = params
        .text
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| params.unmodified_text.as_deref().filter(|s| !s.is_empty()));

    page.event_loop.runtime_mut().with_scope(|scope| {
        let Some(target) = active_key_target(scope) else {
            return Ok(());
        };
        let tag = tag_upper(scope, target);

        match params.event_type.as_str() {
            "rawKeyDown" | "keyDown" => {
                let is_combined_keydown = params.event_type == "keyDown";
                let prevented = dispatch_keyboard(
                    scope,
                    target,
                    "keydown",
                    key,
                    code,
                    key_code,
                    mods,
                    params.auto_repeat,
                );
                if prevented {
                    return Ok(());
                }

                let select_all = params
                    .commands
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case("selectAll"))
                    || ((mods.ctrl || mods.meta) && !mods.alt && key.eq_ignore_ascii_case("a"));
                if select_all && (tag == "INPUT" || tag == "TEXTAREA") {
                    let yes = v8::Boolean::new(scope, true);
                    set_private(scope, target, PRIV_CARET_EXPLICIT, yes.into());
                    call_noargs(scope, target, "select");
                    return Ok(());
                }

                match key {
                    "Backspace" => edit_delete_char(scope, target, &tag, true),
                    "Delete" => edit_delete_char(scope, target, &tag, false),
                    "Tab" if !(mods.ctrl || mods.alt || mods.meta) => {
                        advance_tab_focus(scope, target, mods.shift);
                    }
                    "Home" if tag == "INPUT" || tag == "TEXTAREA" => {
                        set_caret_pos(scope, target, 0)
                    }
                    "End" if tag == "INPUT" || tag == "TEXTAREA" => {
                        let len = read_editable_value(scope, target, &tag)
                            .encode_utf16()
                            .count();
                        set_caret_pos(scope, target, len);
                    }
                    "Enter" if !(mods.ctrl || mods.alt || mods.meta) => {
                        if dispatch_keyboard(
                            scope, target, "keypress", "Enter", "Enter", 13, mods, false,
                        ) {
                            return Ok(());
                        }
                        if tag == "TEXTAREA" {
                            edit_insert_text(scope, target, &tag, "\n");
                        } else if tag == "INPUT" && !is_disabled(scope, target) {
                            flush_dirty_input_change(scope, None);
                            submit_form(scope, target, None);
                        } else if (tag == "BUTTON" || tag == "A") && !is_disabled(scope, target) {
                            let spec = MouseEvSpec::click_zero(mods);
                            if !dispatch_mouse_ev(scope, target, &spec) {
                                activate_default_click(scope, target, true);
                            }
                        }
                    }
                    " " if tag == "BUTTON" && !is_disabled(scope, target) => {
                        let spec = MouseEvSpec::click_zero(mods);
                        if !dispatch_mouse_ev(scope, target, &spec) {
                            activate_default_click(scope, target, true);
                        }
                    }
                    _ if is_combined_keydown && !(mods.ctrl || mods.alt || mods.meta) => {
                        if let Some(txt) = text.filter(|t| !t.chars().all(char::is_control))
                            && !dispatch_keyboard(
                                scope,
                                target,
                                "keypress",
                                key,
                                code,
                                key_code,
                                mods,
                                params.auto_repeat,
                            )
                        {
                            edit_insert_text(scope, target, &tag, txt);
                        }
                    }
                    _ => {}
                }
            }
            "char" => {
                if let Some(txt) = text {
                    if txt == "\r" || txt == "\n" {
                        return Ok(());
                    }
                    if !dispatch_keyboard(
                        scope,
                        target,
                        "keypress",
                        if key.is_empty() { txt } else { key },
                        code,
                        key_code,
                        mods,
                        params.auto_repeat,
                    ) && !txt.chars().all(char::is_control)
                    {
                        edit_insert_text(scope, target, &tag, txt);
                    }
                }
            }
            "keyUp" => {
                let _ = dispatch_keyboard(scope, target, "keyup", key, code, key_code, mods, false);
            }
            other => {
                return Err(HostError::InvalidConfig(format!(
                    "unsupported key event type '{other}'"
                )));
            }
        }
        Ok(())
    })
}

/// Instant native `Input.insertText` (replaces active selection on editable
/// elements and fires trusted `beforeinput` + `input` events).
pub fn insert_text(page: &mut Page, text: &str) -> Result<(), HostError> {
    page.pause_ambient_humanize();
    page.event_loop.runtime_mut().with_scope(|scope| {
        let Some(target) = active_key_target(scope) else {
            return Ok(());
        };
        let tag = tag_upper(scope, target);
        edit_insert_text(scope, target, &tag, text);
        Ok(())
    })
}
