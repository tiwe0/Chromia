//! Native Rust/V8 Σ-Λ interaction action drivers for `Page::{click, type_text, scroll}`.
//!
//! Pure-Rust V8 execution (zero `eval`, zero `unsafe`, zero `#[allow(`, zero
//! `v8::Global`, zero JS-visible globals). Every synthetic event is minted with
//! `isTrusted === true` via [`super::events::dispatch_trusted`] and recorded
//! into the humanizer's private behavioral tap using Plamondon Sigma-Lognormal
//! mouse trajectories, CMU+Buffalo bigram keystroke timings, and
//! inertia-curved wheel bursts.

use super::PRIV_ELEMENT_TYPED;
use super::actions_dom::{
    PointerMouseSpec, call_method_noargs, char_to_keycode, dispatch_input_event,
    dispatch_keyboard_event, dispatch_pm, focus_if_focusable, is_active_element, num_prop,
    perform_default_click_activation, read_bounding_rect, read_editable_value,
    read_scroll_metrics_for, set_editable_value, set_num_prop, submit_enclosing_form,
};
use super::ensure_humanize_state;
use super::events::{
    char_to_code, construct_event, dispatch_trusted, elapsed_rel_ms, fire_move_pair,
    fire_scroll_step_xy, record_key_entry, record_mouse_entry, record_scroll_entry, set_bool,
    set_f64, set_i32, set_val, sync_last_pos, viewport_size,
};
use crate::js_runtime::webidl::builder::{get_prop, set_private, to_rust_string, v8_str};
use crate::js_runtime::webidl::events::new_event;
use crate::stealth::behavior::{keystroke_timings, mouse_trajectory, wheel_burst};
use deno_core::v8;

/// Maximum wall-clock pacing budget (ms) for a single mouse click trajectory.
const MAX_CLICK_MOVE_PACING_MS: f64 = 220.0;
/// Maximum number of move points dispatched per click stroke.
const MAX_CLICK_TRAJECTORY_POINTS: usize = 24;
/// Maximum wall-clock pacing budget (ms) for a single `type_text` call.
const MAX_TYPE_PACING_MS: f64 = 1_500.0;
/// Maximum wall-clock pacing budget (ms) for a single `scroll` call.
const MAX_SCROLL_PACING_MS: f64 = 240.0;
/// Maximum wheel steps dispatched per `scroll` call.
const MAX_SCROLL_STEPS: usize = 12;

/// Low-level error returned by V8 action helpers.
#[derive(Debug, Clone)]
pub(crate) enum ActionError {
    InvalidSelector(String),
    NotFound(String),
    Engine(String),
}

/// Resolved target element geometry and metadata for click/type actions.
#[derive(Debug, Clone)]
pub(crate) struct TargetGeometry {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) already_focused: bool,
}

/// One mouse trajectory step: `(x, y, movement_x, movement_y, sleep_ms)`.
pub(crate) type MoveStep = (f64, f64, i32, i32, u64);
/// One keystroke step: `(ch, pre_delay_ms, hold_ms)`.
pub(crate) type KeyStep = (char, u64, u64);
/// One scroll step: `(delta_x, delta_y, sleep_ms)`.
pub(crate) type ScrollStep = (f64, f64, u64);

/// Current scroll coordinates and vertical scroll range.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ScrollMetrics {
    pub(crate) scroll_x: f64,
    pub(crate) scroll_y: f64,
    pub(crate) max_scroll_y: f64,
}

/// Query `document.querySelector(selector)` safely via V8 without JS `eval`.
pub(crate) fn query_selector<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selector: &str,
) -> Result<v8::Local<'s, v8::Object>, ActionError> {
    let global = scope.get_current_context().global(scope);
    let doc = get_prop(scope, global, "document")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .ok_or_else(|| ActionError::Engine("document unavailable".to_string()))?;
    let qs = get_prop(scope, doc, "querySelector")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .ok_or_else(|| ActionError::Engine("document.querySelector unavailable".to_string()))?;
    let sel_v8 = v8_str(scope, selector)
        .ok_or_else(|| ActionError::Engine("failed to allocate selector string".to_string()))?;

    v8::tc_scope!(let tc, scope);
    let Some(res) = qs.call(tc, doc.into(), &[sel_v8.into()]) else {
        let msg = tc
            .exception()
            .and_then(|e| to_rust_string(tc, e))
            .unwrap_or_else(|| format!("invalid selector '{selector}'"));
        return Err(ActionError::InvalidSelector(msg));
    };
    if res.is_null_or_undefined() {
        return Err(ActionError::NotFound(format!(
            "element not found for selector '{selector}'"
        )));
    }
    v8::Local::<v8::Object>::try_from(res)
        .map_err(|_| ActionError::NotFound(format!("element not found for selector '{selector}'")))
}

/// Scroll `el` into the viewport when any edge lies outside the visible
/// viewport, returning `(scrolled, final_rect)`.
pub(crate) fn scroll_element_into_view_if_needed(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> (bool, (f64, f64, f64, f64)) {
    let (vw, vh) = viewport_size(scope);
    let rect = read_bounding_rect(scope, el);
    let offscreen = rect.1 < 0.0 || rect.1 + rect.3 > vh || rect.0 < 0.0 || rect.0 + rect.2 > vw;
    if offscreen {
        call_method_noargs(scope, el, "scrollIntoView");
        let after = read_bounding_rect(scope, el);
        let moved = (after.0 - rect.0).abs() > 0.5 || (after.1 - rect.1).abs() > 0.5;
        return (moved || offscreen, after);
    }
    (false, rect)
}

/// Return `true` iff form control `el` is disabled (direct attribute or
/// disabled ancestor `<fieldset>`).
pub(crate) fn is_element_disabled(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    super::actions_dom::is_control_disabled(scope, el)
}

/// Resolve `el` directly (already queried), scroll it into viewport if
/// off-screen, and return its center target coordinates.
pub(crate) fn resolve_target_geometry_on_element(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    humanize: bool,
) -> TargetGeometry {
    let (vw, vh) = viewport_size(scope);
    let mut rect = read_bounding_rect(scope, el);

    if rect.3 > 0.0
        && (rect.1 < 0.0 || rect.1 + rect.3 > vh || rect.0 < 0.0 || rect.0 + rect.2 > vw)
    {
        call_method_noargs(scope, el, "scrollIntoView");
        rect = read_bounding_rect(scope, el);
    }

    let (rx, ry, rw, rh) = rect;
    let width = if rw > 1.0 { rw } else { 40.0 };
    let height = if rh > 1.0 { rh } else { 20.0 };
    let (jx, jy) = if humanize {
        ensure_humanize_state(scope)
            .map(|rc| {
                let mut st = rc.borrow_mut();
                let ox = (st.next_unit() - 0.5) * (width * 0.28).min(12.0);
                let oy = (st.next_unit() - 0.5) * (height * 0.28).min(8.0);
                (ox, oy)
            })
            .unwrap_or((0.0, 0.0))
    } else {
        (0.0, 0.0)
    };

    TargetGeometry {
        x: (rx + width * 0.5 + jx).clamp(0.0, vw),
        y: (ry + height * 0.5 + jy).clamp(0.0, vh),
        width,
        already_focused: is_active_element(scope, el),
    }
}

/// Resolve `selector`, scroll it into viewport if off-screen, and return its
/// center target coordinates (with subtle Σ-Λ jitter when `humanize` is true).
pub(crate) fn resolve_target_geometry(
    scope: &mut v8::PinScope,
    selector: &str,
    humanize: bool,
) -> Result<TargetGeometry, ActionError> {
    let el = query_selector(scope, selector)?;
    Ok(resolve_target_geometry_on_element(scope, el, humanize))
}

/// Plan a Sigma-Lognormal mouse trajectory from `HumanizeState.last_pos` to
/// `(to_x, to_y)`, subsampled and scaled so total pacing stays ≤ 220 ms.
pub(crate) fn plan_mouse_stroke(
    scope: &mut v8::PinScope,
    to_x: f64,
    to_y: f64,
    target_width: f64,
) -> Vec<MoveStep> {
    let (vw, vh) = viewport_size(scope);
    let Some(rc) = ensure_humanize_state(scope) else {
        return vec![(to_x, to_y, 0, 0, 0)];
    };
    let (from, traj) = {
        let mut st = rc.borrow_mut();
        let start = st.last_pos.unwrap_or((vw * 0.5, vh * 0.45));
        let profile = st.next_profile(60.0);
        let pts = mouse_trajectory(
            (start.0 as f32, start.1 as f32),
            (to_x as f32, to_y as f32),
            target_width.max(8.0) as f32,
            &profile,
        );
        (start, pts)
    };

    if traj.is_empty() {
        return vec![(to_x, to_y, 0, 0, 0)];
    }
    let raw_total = traj.last().map(|p| p.t_ms as f64).unwrap_or(0.0);
    let scale = if raw_total > MAX_CLICK_MOVE_PACING_MS {
        MAX_CLICK_MOVE_PACING_MS / raw_total
    } else {
        1.0
    };
    let stride = traj.len().div_ceil(MAX_CLICK_TRAJECTORY_POINTS).max(1);
    let mut out = Vec::with_capacity(MAX_CLICK_TRAJECTORY_POINTS + 1);
    let mut prev = from;
    let mut prev_t = 0.0_f64;

    for (idx, pt) in traj.iter().enumerate() {
        if idx % stride != 0 && idx + 1 != traj.len() {
            continue;
        }
        let is_last = idx + 1 == traj.len();
        let px = if is_last {
            to_x
        } else {
            (pt.x as f64).clamp(0.0, vw)
        };
        let py = if is_last {
            to_y
        } else {
            (pt.y as f64).clamp(0.0, vh)
        };
        let mx = (px - prev.0).round() as i32;
        let my = (py - prev.1).round() as i32;
        let scaled_t = (pt.t_ms as f64) * scale;
        let delay = (scaled_t - prev_t).max(0.0).round() as u64;
        out.push((px, py, mx, my, delay));
        prev = (px, py);
        prev_t = scaled_t;
    }
    out
}

/// Dispatch one trusted `mousemove` + `pointermove` pair and update `last_pos`.
pub(crate) fn dispatch_move_step(scope: &mut v8::PinScope, x: f64, y: f64, mx: i32, my: i32) {
    fire_move_pair(scope, x, y, mx, my, true);
    sync_last_pos(scope, x, y);
}

/// Dispatch the trusted hover → pointer/mouse press → focus → release → click
/// (+ `dblclick` / `contextmenu` / default activation) sequence on an already
/// resolved `el`.
pub(crate) fn dispatch_click_sequence_on_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    x: f64,
    y: f64,
    button: i32,
    click_count: u8,
) -> String {
    let tag_name = get_prop(scope, el, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let global = scope.get_current_context().global(scope);
    let (cx, cy) = (x.round() as i32, y.round() as i32);
    let buttons = match button {
        1 => 4,
        2 => 2,
        _ => 1,
    };

    super::actions_advanced::apply_hover_transition(scope, global, el, cx, cy, false);

    let count = click_count.clamp(1, 3);
    for detail in 1..=(count as i32) {
        let mut spec = PointerMouseSpec {
            ctor: "PointerEvent",
            ev_type: "pointerdown",
            cx,
            cy,
            button,
            buttons,
            detail,
            bubbles: true,
            cancelable: true,
        };
        let _ = dispatch_pm(scope, global, el, &spec);

        spec.ctor = "MouseEvent";
        spec.ev_type = "mousedown";
        let mdown_prevented = dispatch_pm(scope, global, el, &spec);
        let t_now = elapsed_rel_ms(scope);
        record_mouse_entry(scope, cx, cy, t_now, 1, button);

        if button == 0 && detail == 1 && !mdown_prevented {
            // Suppress background humanizer's passive `"hi"` focusin burst.
            let yes = v8::Boolean::new(scope, true);
            set_private(scope, el, PRIV_ELEMENT_TYPED, yes.into());
            focus_if_focusable(scope, el, &tag_name);
        }

        spec.buttons = 0;
        spec.ctor = "PointerEvent";
        spec.ev_type = "pointerup";
        let _ = dispatch_pm(scope, global, el, &spec);

        spec.ctor = "MouseEvent";
        spec.ev_type = "mouseup";
        let _ = dispatch_pm(scope, global, el, &spec);
        let t_up = elapsed_rel_ms(scope);
        record_mouse_entry(scope, cx, cy, t_up, 2, button);

        if button == 0 {
            spec.ev_type = "click";
            let click_prevented = dispatch_pm(scope, global, el, &spec);
            if !click_prevented && detail == 1 {
                perform_default_click_activation(scope, el, &tag_name);
            }
            if detail == 2 {
                spec.ev_type = "dblclick";
                let _ = dispatch_pm(scope, global, el, &spec);
            }
        } else if button == 2 && detail == 1 {
            spec.ev_type = "contextmenu";
            let _ = dispatch_pm(scope, global, el, &spec);
        }
    }

    sync_last_pos(scope, x, y);
    tag_name
}

/// Dispatch the trusted hover → pointer/mouse press → focus → release → click
/// (+ `dblclick` / `contextmenu` / default activation) sequence on `selector`.
pub(crate) fn dispatch_click_sequence(
    scope: &mut v8::PinScope,
    selector: &str,
    x: f64,
    y: f64,
    button: i32,
    click_count: u8,
) -> Result<String, ActionError> {
    let el = query_selector(scope, selector)?;
    Ok(dispatch_click_sequence_on_element(
        scope,
        el,
        x,
        y,
        button,
        click_count,
    ))
}

/// Focus an already-resolved element and optionally clear its editable value.
pub(crate) fn prepare_type_target_on_element(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    clear: bool,
) -> usize {
    let yes = v8::Boolean::new(scope, true);
    set_private(scope, el, PRIV_ELEMENT_TYPED, yes.into());
    call_method_noargs(scope, el, "focus");

    if clear {
        let existing = read_editable_value(scope, el);
        if !existing.is_empty() {
            set_editable_value(scope, el, "");
            super::actions_advanced::sync_caret_to_end(scope, el, "");
            dispatch_input_event(scope, el, "input", "deleteContentBackward", None, false);
        }
    }
    read_editable_value(scope, el).chars().count()
}

/// Focus target element (suppressing the passive humanizer `focusin` demo burst)
/// and optionally clear its current value / content.
pub(crate) fn prepare_type_target(
    scope: &mut v8::PinScope,
    selector: &str,
    clear: bool,
) -> Result<usize, ActionError> {
    let el = query_selector(scope, selector)?;
    Ok(prepare_type_target_on_element(scope, el, clear))
}

/// Plan CMU+Buffalo bigram-modulated keystroke timings for `text`, scaled so
/// total wall-clock pacing stays bounded within [`MAX_TYPE_PACING_MS`].
pub(crate) fn plan_keystrokes(
    scope: &mut v8::PinScope,
    text: &str,
    wpm: Option<f32>,
    humanize: bool,
) -> Vec<KeyStep> {
    if !humanize || text.is_empty() {
        return text.chars().map(|ch| (ch, 0, 0)).collect();
    }
    let clamped_wpm = wpm.unwrap_or(65.0).clamp(15.0, 240.0);
    let timings = ensure_humanize_state(scope)
        .map(|rc| {
            let profile = rc.borrow_mut().next_profile(clamped_wpm);
            keystroke_timings(text, &profile)
        })
        .unwrap_or_default();
    if timings.is_empty() {
        return text.chars().map(|ch| (ch, 0, 0)).collect();
    }
    let raw_total: f64 = timings
        .iter()
        .map(|k| (k.flight_ms as f64).max(0.0) + (k.dwell_ms as f64).max(0.0))
        .sum();
    let scale = if raw_total > MAX_TYPE_PACING_MS {
        MAX_TYPE_PACING_MS / raw_total
    } else {
        1.0
    };
    let mut cum_raw = 0.0_f64;
    let mut prev_ms = 0_u64;
    let mut out = Vec::with_capacity(timings.len());
    for k in timings {
        cum_raw += (k.flight_ms as f64).max(0.0);
        let t_down = (cum_raw * scale).round() as u64;
        let pre = t_down.saturating_sub(prev_ms);
        prev_ms = t_down;
        cum_raw += (k.dwell_ms as f64).max(0.0);
        let t_up = (cum_raw * scale).round() as u64;
        let hold = t_up.saturating_sub(prev_ms);
        prev_ms = t_up;
        out.push((k.ch, pre, hold));
    }
    out
}

/// Dispatch one bulk chunk on an already-resolved editable element.
pub(crate) fn dispatch_type_chunk_on_element(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    chunk: &str,
) -> usize {
    let bi_prevented =
        dispatch_input_event(scope, el, "beforeinput", "insertText", Some(chunk), true);
    if !bi_prevented {
        let mut next = read_editable_value(scope, el);
        next.push_str(chunk);
        set_editable_value(scope, el, &next);
        super::actions_advanced::sync_caret_to_end(scope, el, &next);
        dispatch_input_event(scope, el, "input", "insertText", Some(chunk), false);
    }
    if let Some(last_ch) = chunk.chars().last() {
        let code = char_to_code(last_ch);
        record_key_entry(scope, &code, 0);
        record_key_entry(scope, &code, 1);
    }
    read_editable_value(scope, el).chars().count()
}

/// Dispatch one bulk chunk (`beforeinput` → native React-compatible value
/// append → trusted `InputEvent('input')`) for large text payloads without
/// per-character quadratic string thrashing.
pub(crate) fn dispatch_type_chunk(
    scope: &mut v8::PinScope,
    selector: &str,
    chunk: &str,
) -> Result<usize, ActionError> {
    let el = query_selector(scope, selector)?;
    Ok(dispatch_type_chunk_on_element(scope, el, chunk))
}

/// Dispatch trusted keystroke + editable value update for one character on an
/// already-resolved element.
pub(crate) fn dispatch_type_char_on_element(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    ch: char,
) -> usize {
    let key_str = if ch == '\n' {
        "Enter".to_string()
    } else if ch == '\t' {
        "Tab".to_string()
    } else {
        ch.to_string()
    };
    let code_str = char_to_code(ch);
    let key_code = char_to_keycode(ch);

    let kd_prevented = dispatch_keyboard_event(scope, el, "keydown", &key_str, &code_str, key_code);
    record_key_entry(scope, &code_str, 0);

    if !kd_prevented {
        let data_s = ch.to_string();
        let bi_prevented =
            dispatch_input_event(scope, el, "beforeinput", "insertText", Some(&data_s), true);
        if !bi_prevented {
            if !ch.is_control() || ch == '\n' {
                let _ =
                    dispatch_keyboard_event(scope, el, "keypress", &key_str, &code_str, key_code);
            }
            let mut next = read_editable_value(scope, el);
            next.push(ch);
            set_editable_value(scope, el, &next);
            super::actions_advanced::sync_caret_to_end(scope, el, &next);
            dispatch_input_event(scope, el, "input", "insertText", Some(&data_s), false);
        }
    }

    let _ = dispatch_keyboard_event(scope, el, "keyup", &key_str, &code_str, key_code);
    record_key_entry(scope, &code_str, 1);

    read_editable_value(scope, el).chars().count()
}

/// Dispatch trusted `keydown` → `beforeinput` → `keypress` → value update
/// (React controlled-input compatible) → `input` (`InputEvent`) → `keyup` for
/// one character.
pub(crate) fn dispatch_type_char(
    scope: &mut v8::PinScope,
    selector: &str,
    ch: char,
) -> Result<usize, ActionError> {
    let el = query_selector(scope, selector)?;
    Ok(dispatch_type_char_on_element(scope, el, ch))
}

/// Dispatch trusted `Enter` + optional enclosing form submit on an already
/// resolved element.
pub(crate) fn dispatch_enter_and_submit_on_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
) -> bool {
    let kd_prevented = dispatch_keyboard_event(scope, el, "keydown", "Enter", "Enter", 13);
    record_key_entry(scope, "Enter", 0);
    if !kd_prevented {
        let _ = dispatch_keyboard_event(scope, el, "keypress", "Enter", "Enter", 13);
    }
    let _ = dispatch_keyboard_event(scope, el, "keyup", "Enter", "Enter", 13);
    record_key_entry(scope, "Enter", 1);

    if kd_prevented {
        return false;
    }
    let tag = get_prop(scope, el, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    if tag.eq_ignore_ascii_case("input") {
        return submit_enclosing_form(scope, el, None);
    }
    false
}

/// Dispatch trusted `Enter` keydown/keypress/keyup and submit enclosing `<form>`
/// when applicable (respecting `preventDefault()`).
pub(crate) fn dispatch_enter_and_submit(
    scope: &mut v8::PinScope,
    selector: &str,
) -> Result<bool, ActionError> {
    let el = query_selector(scope, selector)?;
    Ok(dispatch_enter_and_submit_on_element(scope, el))
}

/// Read current scroll metrics for either the window (`selector: None`) or a
/// container element (`selector: Some(sel)`).
pub(crate) fn read_scroll_metrics(
    scope: &mut v8::PinScope,
    selector: Option<&str>,
) -> Result<ScrollMetrics, ActionError> {
    let target = match selector {
        Some(sel) => Some(query_selector(scope, sel)?),
        None => None,
    };
    Ok(read_scroll_metrics_for(scope, target))
}

/// Plan inertia-curved wheel scroll steps summing to `(target_dx, target_dy)`.
pub(crate) fn plan_scroll_steps(
    scope: &mut v8::PinScope,
    target_dx: f64,
    target_dy: f64,
    humanize: bool,
) -> Vec<ScrollStep> {
    if target_dx.abs() < 0.01 && target_dy.abs() < 0.01 {
        return Vec::new();
    }
    if !humanize {
        return vec![(target_dx, target_dy, 0)];
    }

    let primary = if target_dy.abs() >= target_dx.abs() {
        target_dy
    } else {
        target_dx
    };
    let ticks = ensure_humanize_state(scope)
        .map(|rc| {
            let profile = rc.borrow_mut().next_profile(60.0);
            wheel_burst(primary as f32, &profile)
        })
        .unwrap_or_default();

    let n = ticks.len().clamp(3, MAX_SCROLL_STEPS);
    let weights: Vec<f64> = if ticks.len() >= 2 {
        let stride = ticks.len().div_ceil(n).max(1);
        let sampled: Vec<f64> = ticks
            .iter()
            .step_by(stride)
            .take(n)
            .map(|t| (t.delta_y.abs() as f64).max(0.5))
            .collect();
        if sampled.is_empty() {
            vec![1.0; 4]
        } else {
            sampled
        }
    } else {
        vec![0.4, 0.3, 0.2, 0.1]
    };

    let sum_w: f64 = weights.iter().sum::<f64>().max(1e-6);
    let per_step_ms = (MAX_SCROLL_PACING_MS / weights.len() as f64).min(24.0) as u64;
    let mut rem_x = target_dx;
    let mut rem_y = target_dy;
    let mut out = Vec::with_capacity(weights.len());
    for (idx, w) in weights.iter().enumerate() {
        let (dx, dy) = if idx + 1 == weights.len() {
            (rem_x, rem_y)
        } else {
            let frac = w / sum_w;
            let sx = target_dx * frac;
            let sy = target_dy * frac;
            rem_x -= sx;
            rem_y -= sy;
            (sx, sy)
        };
        out.push((dx, dy, if idx == 0 { 0 } else { per_step_ms }));
    }
    out
}

/// Dispatch one trusted `WheelEvent` + scroll offset update + trusted `scroll`
/// event on either the window (via [`fire_scroll_step_xy`]) or a container element.
pub(crate) fn dispatch_scroll_step(
    scope: &mut v8::PinScope,
    selector: Option<&str>,
    dx: f64,
    dy: f64,
) -> Result<(), ActionError> {
    let Some(sel) = selector else {
        fire_scroll_step_xy(scope, dx, dy);
        return Ok(());
    };

    let el = query_selector(scope, sel)?;
    let global = scope.get_current_context().global(scope);
    let wheel_init = v8::Object::new(scope);
    set_bool(scope, wheel_init, "bubbles", true);
    set_bool(scope, wheel_init, "cancelable", true);
    set_val(scope, wheel_init, "view", global.into());
    set_f64(scope, wheel_init, "deltaX", dx);
    set_f64(scope, wheel_init, "deltaY", dy);
    set_i32(scope, wheel_init, "deltaMode", 0);

    if let Some(wev) = construct_event(scope, "WheelEvent", "wheel", wheel_init) {
        dispatch_trusted(scope, el, wev);
    }
    let cur_x = num_prop(scope, el, "scrollLeft").unwrap_or(0.0);
    let cur_y = num_prop(scope, el, "scrollTop").unwrap_or(0.0);
    set_num_prop(scope, el, "scrollLeft", (cur_x + dx).max(0.0));
    set_num_prop(scope, el, "scrollTop", (cur_y + dy).max(0.0));
    if let Some(sev) = new_event(scope, "scroll", false, false) {
        dispatch_trusted(scope, el, sev);
    }
    record_scroll_entry(scope, dy.round() as i32);
    Ok(())
}
