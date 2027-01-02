//! Native Rust/V8 keyboard shortcut chord parsing, modifier dispatch, and
//! default key-action execution for Wave I `Page::press`.
//!
//! Pure-Rust V8 execution (zero `eval`, zero `unsafe`, zero `#[allow(`, zero
//! `v8::Global`, zero JS-visible globals). Every synthetic event is minted with
//! `isTrusted === true`.

use super::PRIV_ELEMENT_TYPED;
use super::actions::{ActionError, query_selector};
use super::actions_dom::{
    KeyModFlags, PointerMouseSpec, call_method_noargs, dispatch_input_event,
    dispatch_keyboard_event_ex, dispatch_pm, is_content_editable, is_control_disabled,
    is_control_readonly, perform_default_click_activation, read_editable_value, set_editable_value,
    submit_enclosing_form,
};
use super::events::record_key_entry;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::page_interact_advanced::KeyModifier;
use deno_core::v8;

const PRIV_CARET_EXPLICIT: &str = "__chromia_caret_explicit__";

/// Normalized descriptor for a single key parsed from a `PressOptions.key` chord.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedKey {
    pub(crate) key: String,
    pub(crate) code: String,
    pub(crate) key_code: i32,
    pub(crate) is_printable: bool,
    pub(crate) sends_keypress: bool,
}

/// Parsed shortcut chord: canonical deduplicated modifiers + main key descriptor.
#[derive(Debug, Clone)]
pub(crate) struct ParsedChord {
    pub(crate) modifiers: Vec<KeyModifier>,
    pub(crate) main: ResolvedKey,
}

fn parse_modifier_token(tok: &str) -> Option<KeyModifier> {
    match tok.trim().to_ascii_lowercase().as_str() {
        "control" | "ctrl" => Some(KeyModifier::Control),
        "shift" => Some(KeyModifier::Shift),
        "alt" | "option" => Some(KeyModifier::Alt),
        "meta" | "cmd" | "command" => Some(KeyModifier::Meta),
        _ => None,
    }
}

fn modifier_key_info(m: KeyModifier) -> (&'static str, &'static str, i32) {
    match m {
        KeyModifier::Control => ("Control", "ControlLeft", 17),
        KeyModifier::Shift => ("Shift", "ShiftLeft", 16),
        KeyModifier::Alt => ("Alt", "AltLeft", 18),
        KeyModifier::Meta => ("Meta", "MetaLeft", 91),
    }
}

fn apply_modifier_flag(flags: &mut KeyModFlags, m: KeyModifier, on: bool) {
    match m {
        KeyModifier::Control => flags.ctrl = on,
        KeyModifier::Shift => flags.shift = on,
        KeyModifier::Alt => flags.alt = on,
        KeyModifier::Meta => flags.meta = on,
    }
}

fn canonical_modifiers(mods: &[KeyModifier]) -> Vec<KeyModifier> {
    let mut out = Vec::with_capacity(4);
    for candidate in [
        KeyModifier::Control,
        KeyModifier::Shift,
        KeyModifier::Alt,
        KeyModifier::Meta,
    ] {
        if mods.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

fn resolve_single_char_key(ch: char, shift_held: bool) -> ResolvedKey {
    let eff = if shift_held && ch.is_ascii_lowercase() {
        ch.to_ascii_uppercase()
    } else {
        ch
    };
    let (code, key_code) = match eff {
        'a'..='z' | 'A'..='Z' => {
            let up = eff.to_ascii_uppercase();
            (format!("Key{up}"), up as i32)
        }
        '0'..='9' => (format!("Digit{eff}"), eff as i32),
        ' ' => ("Space".to_string(), 32),
        '-' | '_' => ("Minus".to_string(), 189),
        '=' | '+' => ("Equal".to_string(), 187),
        '[' | '{' => ("BracketLeft".to_string(), 219),
        ']' | '}' => ("BracketRight".to_string(), 221),
        '\\' | '|' => ("Backslash".to_string(), 220),
        ';' | ':' => ("Semicolon".to_string(), 186),
        '\'' | '"' => ("Quote".to_string(), 222),
        ',' | '<' => ("Comma".to_string(), 188),
        '.' | '>' => ("Period".to_string(), 190),
        '/' | '?' => ("Slash".to_string(), 191),
        '`' | '~' => ("Backquote".to_string(), 192),
        '!' => ("Digit1".to_string(), 49),
        '@' => ("Digit2".to_string(), 50),
        '#' => ("Digit3".to_string(), 51),
        '$' => ("Digit4".to_string(), 52),
        '%' => ("Digit5".to_string(), 53),
        '^' => ("Digit6".to_string(), 54),
        '&' => ("Digit7".to_string(), 55),
        '*' => ("Digit8".to_string(), 56),
        '(' => ("Digit9".to_string(), 57),
        ')' => ("Digit0".to_string(), 48),
        _ => ("Unidentified".to_string(), eff as i32),
    };
    ResolvedKey {
        key: eff.to_string(),
        code,
        key_code,
        is_printable: !eff.is_control(),
        sends_keypress: !eff.is_control(),
    }
}

fn resolve_named_key(raw: &str, shift_held: bool) -> Result<ResolvedKey, String> {
    if raw == " " {
        return Ok(resolve_single_char_key(' ', shift_held));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("key must be non-empty".to_string());
    }
    let mut chars = trimmed.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        return Ok(resolve_single_char_key(ch, shift_held));
    }

    let named = match trimmed.to_ascii_lowercase().as_str() {
        "enter" | "return" => Some(("Enter", "Enter", 13, false, true)),
        "escape" | "esc" => Some(("Escape", "Escape", 27, false, false)),
        "tab" => Some(("Tab", "Tab", 9, false, false)),
        "backspace" => Some(("Backspace", "Backspace", 8, false, false)),
        "delete" | "del" => Some(("Delete", "Delete", 46, false, false)),
        "insert" | "ins" => Some(("Insert", "Insert", 45, false, false)),
        "space" | "spacebar" => Some((" ", "Space", 32, true, true)),
        "arrowup" | "up" => Some(("ArrowUp", "ArrowUp", 38, false, false)),
        "arrowdown" | "down" => Some(("ArrowDown", "ArrowDown", 40, false, false)),
        "arrowleft" | "left" => Some(("ArrowLeft", "ArrowLeft", 37, false, false)),
        "arrowright" | "right" => Some(("ArrowRight", "ArrowRight", 39, false, false)),
        "home" => Some(("Home", "Home", 36, false, false)),
        "end" => Some(("End", "End", 35, false, false)),
        "pageup" => Some(("PageUp", "PageUp", 33, false, false)),
        "pagedown" => Some(("PageDown", "PageDown", 34, false, false)),
        "control" | "ctrl" => Some(("Control", "ControlLeft", 17, false, false)),
        "shift" => Some(("Shift", "ShiftLeft", 16, false, false)),
        "alt" | "option" => Some(("Alt", "AltLeft", 18, false, false)),
        "meta" | "cmd" | "command" => Some(("Meta", "MetaLeft", 91, false, false)),
        _ => None,
    };
    if let Some((key, code, key_code, is_printable, sends_keypress)) = named {
        return Ok(ResolvedKey {
            key: key.to_string(),
            code: code.to_string(),
            key_code,
            is_printable,
            sends_keypress,
        });
    }

    if let Some(rest) = trimmed
        .strip_prefix('F')
        .or_else(|| trimmed.strip_prefix('f'))
        && let Ok(n) = rest.parse::<u8>()
        && (1..=12).contains(&n)
    {
        let label = format!("F{n}");
        return Ok(ResolvedKey {
            key: label.clone(),
            code: label,
            key_code: 111 + i32::from(n),
            is_printable: false,
            sends_keypress: false,
        });
    }

    Err(format!("unsupported key '{trimmed}'"))
}

/// Parse a Playwright-style shortcut chord (e.g. `"Control+Shift+K"`, `"Enter"`,
/// `"Control++"`) and merge with explicit `extra_modifiers`.
pub(crate) fn parse_key_chord(
    raw_key: &str,
    extra_modifiers: &[KeyModifier],
) -> Result<ParsedChord, String> {
    if raw_key.is_empty() || (raw_key.trim().is_empty() && raw_key != " ") {
        return Err("key must be non-empty".to_string());
    }
    let mut mods: Vec<KeyModifier> = extra_modifiers.to_vec();
    let main_token: &str = if raw_key == "+" || !raw_key.contains('+') {
        raw_key
    } else if let Some(prefix) = raw_key.strip_suffix("++") {
        for part in prefix.split('+') {
            let m = parse_modifier_token(part)
                .ok_or_else(|| format!("unknown key modifier '{part}' in '{raw_key}'"))?;
            mods.push(m);
        }
        "+"
    } else {
        let parts: Vec<&str> = raw_key.split('+').collect();
        for &part in &parts[..parts.len() - 1] {
            let m = parse_modifier_token(part)
                .ok_or_else(|| format!("unknown key modifier '{part}' in '{raw_key}'"))?;
            mods.push(m);
        }
        parts[parts.len() - 1]
    };

    let merged = canonical_modifiers(&mods);
    let main = resolve_named_key(main_token, merged.contains(&KeyModifier::Shift))?;
    Ok(ParsedChord {
        modifiers: merged,
        main,
    })
}

/// Focus `selector` if provided, returning the target element's tagName.
pub(crate) fn prepare_press_target(
    scope: &mut v8::PinScope,
    selector: Option<&str>,
) -> Result<String, ActionError> {
    let target = resolve_press_target(scope, selector, true)?;
    Ok(get_prop(scope, target, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default())
}

fn resolve_press_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selector: Option<&str>,
    focus_explicit: bool,
) -> Result<v8::Local<'s, v8::Object>, ActionError> {
    if let Some(sel) = selector {
        let el = query_selector(scope, sel)?;
        if focus_explicit {
            let yes = v8::Boolean::new(scope, true);
            set_private(scope, el, PRIV_ELEMENT_TYPED, yes.into());
            call_method_noargs(scope, el, "focus");
        }
        return Ok(el);
    }
    let global = scope.get_current_context().global(scope);
    let doc = get_prop(scope, global, "document")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .ok_or_else(|| ActionError::Engine("document unavailable".to_string()))?;
    if let Some(ae) = get_prop(scope, doc, "activeElement")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        return Ok(ae);
    }
    get_prop(scope, doc, "body")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .or_else(|| {
            get_prop(scope, doc, "documentElement")
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        })
        .ok_or_else(|| ActionError::Engine("document.body unavailable".to_string()))
}

/// Dispatch trusted modifier `keydown` events in order.
pub(crate) fn dispatch_modifiers_down(
    scope: &mut v8::PinScope,
    selector: Option<&str>,
    modifiers: &[KeyModifier],
) -> Result<(), ActionError> {
    if modifiers.is_empty() {
        return Ok(());
    }
    let target = resolve_press_target(scope, selector, false)?;
    let mut flags = KeyModFlags::default();
    for &m in modifiers {
        apply_modifier_flag(&mut flags, m, true);
        let (key, code, kc) = modifier_key_info(m);
        let _ = dispatch_keyboard_event_ex(scope, target, "keydown", key, code, kc, flags);
        record_key_entry(scope, code, 0);
    }
    Ok(())
}

/// Dispatch trusted modifier `keyup` events in reverse order.
pub(crate) fn dispatch_modifiers_up(
    scope: &mut v8::PinScope,
    selector: Option<&str>,
    modifiers: &[KeyModifier],
) -> Result<(), ActionError> {
    if modifiers.is_empty() {
        return Ok(());
    }
    let target = resolve_press_target(scope, selector, false)?;
    let mut flags = KeyModFlags::default();
    for &m in modifiers {
        apply_modifier_flag(&mut flags, m, true);
    }
    for &m in modifiers.iter().rev() {
        apply_modifier_flag(&mut flags, m, false);
        let (key, code, kc) = modifier_key_info(m);
        let _ = dispatch_keyboard_event_ex(scope, target, "keyup", key, code, kc, flags);
        record_key_entry(scope, code, 1);
    }
    Ok(())
}

/// Dispatch one press iteration (`keydown` → optional `keypress` → native
/// default action → `keyup`) for `chord`, returning `(submitted, target_tag)`.
pub(crate) fn dispatch_press_step(
    scope: &mut v8::PinScope,
    selector: Option<&str>,
    chord: &ParsedChord,
    is_repeat: bool,
) -> Result<(bool, String), ActionError> {
    let target = resolve_press_target(scope, selector, false)?;
    let tag_name = get_prop(scope, target, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let mut flags = KeyModFlags {
        repeat: is_repeat,
        ..Default::default()
    };
    for &m in &chord.modifiers {
        apply_modifier_flag(&mut flags, m, true);
    }

    let kd_prevented = dispatch_keyboard_event_ex(
        scope,
        target,
        "keydown",
        &chord.main.key,
        &chord.main.code,
        chord.main.key_code,
        flags,
    );
    record_key_entry(scope, &chord.main.code, 0);

    let mut submitted = false;
    if !kd_prevented {
        let has_cmd_mod = flags.ctrl || flags.alt || flags.meta;
        if chord.main.sends_keypress && !has_cmd_mod {
            let _ = dispatch_keyboard_event_ex(
                scope,
                target,
                "keypress",
                &chord.main.key,
                &chord.main.code,
                chord.main.key_code,
                flags,
            );
        }
        submitted = perform_key_default_action(scope, target, &tag_name, &chord.main, flags);
    }

    flags.repeat = false;
    let _ = dispatch_keyboard_event_ex(
        scope,
        target,
        "keyup",
        &chord.main.key,
        &chord.main.code,
        chord.main.key_code,
        flags,
    );
    record_key_entry(scope, &chord.main.code, 1);

    Ok((submitted, tag_name))
}

fn is_text_selectable(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    tag_upper: &str,
) -> bool {
    if is_control_disabled(scope, el) {
        return false;
    }
    if tag_upper == "TEXTAREA" || is_content_editable(scope, el) {
        return true;
    }
    if tag_upper == "INPUT" {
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

fn is_text_editable(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, tag_upper: &str) -> bool {
    is_text_selectable(scope, el, tag_upper) && !is_control_readonly(scope, el)
}

fn utf16_to_byte_idx(s: &str, utf16_pos: usize) -> usize {
    let mut u16_acc = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if u16_acc >= utf16_pos {
            return byte_idx;
        }
        u16_acc += ch.len_utf16();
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
    let start_opt = get_prop(scope, el, "selectionStart")
        .filter(|v| !v.is_null_or_undefined())
        .and_then(|v| v.uint32_value(scope))
        .map(|n| (n as usize).min(u16_len));
    let end_opt = get_prop(scope, el, "selectionEnd")
        .filter(|v| !v.is_null_or_undefined())
        .and_then(|v| v.uint32_value(scope))
        .map(|n| (n as usize).min(u16_len));
    match (start_opt, end_opt) {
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

/// Position an editable element's caret at the end of `val` after `type_text`.
pub(crate) fn sync_caret_to_end(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, val: &str) {
    set_caret_pos(scope, el, val.encode_utf16().count());
}

fn perform_key_default_action<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    tag_name: &str,
    key: &ResolvedKey,
    flags: KeyModFlags,
) -> bool {
    let upper = tag_name.to_ascii_uppercase();
    let has_cmd = flags.ctrl || flags.alt || flags.meta;

    // Control+A / Meta+A select-all on editable inputs/textareas.
    if (flags.ctrl || flags.meta)
        && !flags.alt
        && !flags.shift
        && key.code == "KeyA"
        && (upper == "INPUT" || upper == "TEXTAREA")
    {
        let yes = v8::Boolean::new(scope, true);
        set_private(scope, target, PRIV_CARET_EXPLICIT, yes.into());
        call_method_noargs(scope, target, "select");
        return false;
    }

    if has_cmd {
        return false;
    }

    match key.key.as_str() {
        "Tab" => {
            advance_focus_tab(scope, target, flags.shift);
            false
        }
        "Enter" => {
            if upper == "TEXTAREA"
                && !is_control_disabled(scope, target)
                && !is_control_readonly(scope, target)
            {
                edit_insert_text(scope, target, "\n");
                return false;
            }
            if upper == "INPUT" && !is_control_disabled(scope, target) {
                return submit_enclosing_form(scope, target, None);
            }
            if (upper == "BUTTON" || upper == "A") && !is_control_disabled(scope, target) {
                let global = scope.get_current_context().global(scope);
                let spec = PointerMouseSpec {
                    ctor: "MouseEvent",
                    ev_type: "click",
                    cx: 0,
                    cy: 0,
                    button: 0,
                    buttons: 0,
                    detail: 1,
                    bubbles: true,
                    cancelable: true,
                };
                let prevented = dispatch_pm(scope, global, target, &spec);
                if !prevented {
                    if upper == "BUTTON" {
                        let btn_type = get_prop(scope, target, "type")
                            .and_then(|v| to_rust_string(scope, v))
                            .unwrap_or_else(|| "submit".to_string())
                            .to_ascii_lowercase();
                        if btn_type.is_empty() || btn_type == "submit" {
                            return submit_enclosing_form(scope, target, Some(target));
                        }
                    } else {
                        perform_default_click_activation(scope, target, &upper);
                    }
                }
            }
            false
        }
        "Backspace" if is_text_editable(scope, target, &upper) => {
            edit_delete_char(scope, target, true);
            false
        }
        "Delete" if is_text_editable(scope, target, &upper) => {
            edit_delete_char(scope, target, false);
            false
        }
        "Home" if is_text_selectable(scope, target, &upper) => {
            set_caret_pos(scope, target, 0);
            false
        }
        "End" if is_text_selectable(scope, target, &upper) => {
            let len = read_editable_value(scope, target).encode_utf16().count();
            set_caret_pos(scope, target, len);
            false
        }
        " " if upper == "BUTTON" && !is_control_disabled(scope, target) => {
            let global = scope.get_current_context().global(scope);
            let spec = PointerMouseSpec {
                ctor: "MouseEvent",
                ev_type: "click",
                cx: 0,
                cy: 0,
                button: 0,
                buttons: 0,
                detail: 1,
                bubbles: true,
                cancelable: true,
            };
            let prevented = dispatch_pm(scope, global, target, &spec);
            if !prevented {
                perform_default_click_activation(scope, target, &upper);
            }
            false
        }
        _ if key.is_printable && is_text_editable(scope, target, &upper) => {
            edit_insert_text(scope, target, &key.key);
            false
        }
        _ => false,
    }
}

fn edit_insert_text(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, insert: &str) {
    if dispatch_input_event(scope, el, "beforeinput", "insertText", Some(insert), true) {
        return;
    }
    let val = read_editable_value(scope, el);
    let (s_u16, e_u16) = read_caret_range(scope, el, &val);
    let b0 = utf16_to_byte_idx(&val, s_u16);
    let b1 = utf16_to_byte_idx(&val, e_u16);
    let mut next = String::with_capacity(val.len() + insert.len());
    next.push_str(&val[..b0]);
    next.push_str(insert);
    next.push_str(&val[b1..]);
    let new_caret = s_u16 + insert.encode_utf16().count();
    set_editable_value(scope, el, &next);
    set_caret_pos(scope, el, new_caret);
    dispatch_input_event(scope, el, "input", "insertText", Some(insert), false);
}

fn edit_delete_char(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, backward: bool) {
    let input_type = if backward {
        "deleteContentBackward"
    } else {
        "deleteContentForward"
    };
    if dispatch_input_event(scope, el, "beforeinput", input_type, None, true) {
        return;
    }
    let val = read_editable_value(scope, el);
    let (s_u16, e_u16) = read_caret_range(scope, el, &val);
    let (del_start, del_end, next_caret) = if s_u16 < e_u16 {
        (
            utf16_to_byte_idx(&val, s_u16),
            utf16_to_byte_idx(&val, e_u16),
            s_u16,
        )
    } else if backward {
        let b = utf16_to_byte_idx(&val, s_u16);
        let Some((prev_b, prev_ch)) = val[..b].char_indices().next_back() else {
            set_caret_pos(scope, el, 0);
            return;
        };
        (prev_b, b, s_u16.saturating_sub(prev_ch.len_utf16()))
    } else {
        let b = utf16_to_byte_idx(&val, s_u16);
        let Some(next_ch) = val[b..].chars().next() else {
            set_caret_pos(scope, el, s_u16);
            return;
        };
        (b, b + next_ch.len_utf8(), s_u16)
    };
    let mut next = String::with_capacity(val.len());
    next.push_str(&val[..del_start]);
    next.push_str(&val[del_end..]);
    set_editable_value(scope, el, &next);
    set_caret_pos(scope, el, next_caret);
    dispatch_input_event(scope, el, "input", input_type, None, false);
}

fn advance_focus_tab(scope: &mut v8::PinScope, current: v8::Local<v8::Object>, reverse: bool) {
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
    let sel_str = ":any-link, button:not([disabled]), input:not([disabled]):not([type=\"hidden\"]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex=\"-1\"]), [contenteditable=\"true\"]";
    let Some(sel_v8) = v8_str(scope, sel_str) else {
        return;
    };
    let list = {
        v8::tc_scope!(let tc, scope);
        qsa.call(tc, doc.into(), &[sel_v8.into()])
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    };
    let Some(list) = list else {
        return;
    };
    let len = get_prop(scope, list, "length")
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    if len == 0 {
        return;
    }
    let mut items = Vec::with_capacity(len as usize);
    let mut cur_idx: Option<usize> = None;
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
    let yes = v8::Boolean::new(scope, true);
    set_private(scope, next_el, PRIV_ELEMENT_TYPED, yes.into());
    call_method_noargs(scope, next_el, "focus");
}
