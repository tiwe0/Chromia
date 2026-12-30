//! Native Rust/V8 behavioral input humanizer (retiring `src/js/humanize.js`).
//!
//! Synthesizes realistic, trusted (`isTrusted === true`) human input patterns
//! (`mousemove` + paired `pointermove`, `wheel` + `scroll`, `focus` +
//! `visibilitychange`, and `focusin`-triggered `keydown`/`keyup` bursts) using
//! Plamondon's Sigma-Lognormal kinematic model (`behavior::mouse_trajectory`)
//! and CMU+Buffalo bigram-modulated keystroke dynamics
//! (`behavior::keystroke_timings`).
//!
//! Safety & GC invariants:
//! - Zero JS `eval`/`execute_script`, zero `unsafe`, zero `#[allow(`, zero
//!   instance-held `v8::Global` GC-cycle roots, zero per-call `FunctionTemplate`
//!   leaks (`v8::Function::builder` for per-tick callbacks).
//! - All scheduled timers use unref'd `__bgSetTimeout` with a monotonic
//!   `generation` guard bumped by [`reset_buffer`], so synthetic input never
//!   pins `run_until_idle` open and never leaks across warm page reuse.
//! - Trusted event minting calls `webidl::events::mark_event_trusted` directly
//!   in Rust without exposing any page-reachable global minter.

pub(crate) mod actions;
pub(crate) mod actions_advanced;
mod actions_dom;
pub(crate) mod actions_keys;
pub(crate) mod events;

use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::events::new_event;
use crate::js_runtime::webidl::store::WebIdlStore;
use crate::stealth::behavior::{BehaviorProfile, keystroke_timings, mouse_trajectory};
use deno_core::v8;
use events::{
    PRIV_INPUT_EVENTS_TAP, char_to_code, construct_event, current_now_ms, dispatch_trusted,
    fire_move_pair, fire_scroll_step, get_doc_and_body, get_or_create_tap, record_key_entry,
    record_mouse_entry, schedule_bg_timeout, set_bool, set_str, sync_last_pos, viewport_size,
};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

const PRIV_FOCUSIN_BOUND: &str = "__chromia_humanize_focusin_bound__";
const PRIV_ELEMENT_TYPED: &str = "__chromia_humanize_typed__";

/// Pure-POD per-isolate humanizer state stored in [`WebIdlStore`] (zero `v8::Global`).
pub(super) struct HumanizeState {
    rng: StdRng,
    pub(super) t0_ms: f64,
    pub(super) last_pos: Option<(f64, f64)>,
    pub(super) hovered_node_id: Option<u32>,
    pub(super) hovered_chain: Vec<u32>,
    pub(super) generation: u64,
}

impl HumanizeState {
    fn new() -> Self {
        let seed = std::env::var("CHROMIA_BEHAVIOR_SEED")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or_else(rand::random::<u64>);
        Self {
            rng: StdRng::seed_from_u64(seed),
            t0_ms: 0.0,
            last_pos: None,
            hovered_node_id: None,
            hovered_chain: Vec::new(),
            generation: 0,
        }
    }

    pub(super) fn next_unit(&mut self) -> f64 {
        self.rng.random::<f64>()
    }

    pub(super) fn next_profile(&mut self, wpm: f32) -> BehaviorProfile {
        BehaviorProfile {
            seed: self.rng.random::<u64>(),
            typing_wpm_mean: wpm,
            ..BehaviorProfile::default()
        }
    }
}

pub(super) fn ensure_humanize_state(
    scope: &mut v8::PinScope,
) -> Option<std::rc::Rc<std::cell::RefCell<HumanizeState>>> {
    WebIdlStore::clone_module_rc(scope, HumanizeState::new)
}

pub(super) fn current_generation(scope: &v8::PinScope) -> u64 {
    WebIdlStore::try_clone_module_rc::<HumanizeState>(scope)
        .map(|rc| rc.borrow().generation)
        .unwrap_or(0)
}

fn extract_generation(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<u64> {
    let n = val.number_value(scope)?;
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    Some(n as u64)
}

fn move_tick_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(generation) = payload
        .get_index(scope, 0)
        .and_then(|v| extract_generation(scope, v))
    else {
        return;
    };
    if generation != current_generation(scope) {
        return;
    }
    let px = payload
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    let py = payload
        .get_index(scope, 2)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    let mx = payload
        .get_index(scope, 3)
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(0);
    let my = payload
        .get_index(scope, 4)
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(0);
    fire_move_pair(scope, px, py, mx, my, true);
}

fn scroll_tick_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(generation) = payload
        .get_index(scope, 0)
        .and_then(|v| extract_generation(scope, v))
    else {
        return;
    };
    if generation != current_generation(scope) {
        return;
    }
    let dy = payload
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    fire_scroll_step(scope, dy);
}

fn cycle_tick_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(generation) = extract_generation(scope, args.data()) else {
        return;
    };
    if generation != current_generation(scope) {
        return;
    }
    run_cycle(scope, generation);
}

fn key_tick_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(generation) = payload
        .get_index(scope, 0)
        .and_then(|v| extract_generation(scope, v))
    else {
        return;
    };
    if generation != current_generation(scope) {
        return;
    }
    let Some(target) = payload
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let key = payload
        .get_index(scope, 2)
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let code = payload
        .get_index(scope, 3)
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let kind = payload
        .get_index(scope, 4)
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(0);
    let ev_type = if kind == 0 { "keydown" } else { "keyup" };

    let init = v8::Object::new(scope);
    set_str(scope, init, "key", &key);
    set_str(scope, init, "code", &code);
    set_bool(scope, init, "bubbles", true);
    set_bool(scope, init, "cancelable", true);
    if let Some(kev) = construct_event(scope, "KeyboardEvent", ev_type, init) {
        dispatch_trusted(scope, target, kev);
        record_key_entry(scope, &code, kind);
    }
}

fn focusin_listener_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(ev_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let Some(target) =
        get_prop(scope, ev_obj, "target").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let tag = get_prop(scope, target, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    if tag != "INPUT" && tag != "TEXTAREA" {
        return;
    }
    if get_private(scope, target, PRIV_ELEMENT_TYPED).is_some_and(|v| v.is_true()) {
        return;
    }
    let yes = v8::Boolean::new(scope, true);
    set_private(scope, target, PRIV_ELEMENT_TYPED, yes.into());

    let Some(rc) = WebIdlStore::try_clone_module_rc::<HumanizeState>(scope) else {
        return;
    };
    let (generation, profile) = {
        let mut st = rc.borrow_mut();
        (st.generation, st.next_profile(50.0))
    };
    let timings = keystroke_timings("hi", &profile);
    let mut cursor_ms = 0.0_f64;
    for k in timings {
        let down_ms = cursor_ms + k.flight_ms as f64;
        let up_ms = down_ms + k.dwell_ms as f64;
        cursor_ms = up_ms;
        let key_s = k.ch.to_string();
        let code_s = char_to_code(k.ch);
        for (kind, at_ms) in [(0_i32, down_ms), (1_i32, up_ms)] {
            let payload = v8::Array::new(scope, 5);
            let gv = v8::Number::new(scope, generation as f64);
            let _ = payload.set_index(scope, 0, gv.into());
            let _ = payload.set_index(scope, 1, target.into());
            if let Some(ks) = v8_str(scope, &key_s) {
                let _ = payload.set_index(scope, 2, ks.into());
            }
            if let Some(cs) = v8_str(scope, &code_s) {
                let _ = payload.set_index(scope, 3, cs.into());
            }
            let kv = v8::Integer::new(scope, kind);
            let _ = payload.set_index(scope, 4, kv.into());
            if let Some(cb) = v8::Function::builder(key_tick_cb)
                .data(payload.into())
                .length(0)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope)
            {
                schedule_bg_timeout(scope, cb, at_ms.round());
            }
        }
    }
}

fn seed_historical_coords(scope: &mut v8::PinScope) {
    let (vw, vh) = viewport_size(scope);
    let Some(rc) = WebIdlStore::try_clone_module_rc::<HumanizeState>(scope) else {
        return;
    };
    let (from_x, from_y, traj) = {
        let mut st = rc.borrow_mut();
        let fx = vw * 0.5 + (st.next_unit() - 0.5) * 80.0;
        let fy = vh * 0.4 + (st.next_unit() - 0.5) * 80.0;
        let tx = vw * 0.45 + (st.next_unit() - 0.5) * 200.0;
        let ty = vh * 0.55 + (st.next_unit() - 0.5) * 200.0;
        let tw = (40.0 + st.next_unit() * 40.0) as f32;
        let profile = st.next_profile(50.0);
        let pts = mouse_trajectory((fx as f32, fy as f32), (tx as f32, ty as f32), tw, &profile);
        (fx, fy, pts)
    };

    let max_t = traj
        .last()
        .map(|p| p.t_ms as f64)
        .filter(|t| *t > 1.0)
        .unwrap_or(1.0);
    let stride = traj.len().div_ceil(14).max(1);
    let mut last_x = from_x.clamp(0.0, vw);
    let mut last_y = from_y.clamp(0.0, vh);

    let mut i = 0usize;
    while i < traj.len() {
        let p = traj[i];
        let u = (p.t_ms as f64) / max_t;
        let dt = (-1800.0 + u * 1700.0).round() as i32;
        let x = (p.x as f64).clamp(0.0, vw);
        let y = (p.y as f64).clamp(0.0, vh);
        record_mouse_entry(scope, x as i32, y as i32, dt, 0, 0);
        last_x = x;
        last_y = y;
        i += stride;
    }

    fire_move_pair(scope, last_x, last_y, 1, 0, false);
    sync_last_pos(scope, last_x, last_y);
}

fn run_cycle(scope: &mut v8::PinScope, generation: u64) {
    let Some((doc, _body)) = get_doc_and_body(scope) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    if let Some(fev) = new_event(scope, "focus", false, false) {
        dispatch_trusted(scope, global, fev);
    }
    if let Some(vev) = new_event(scope, "visibilitychange", true, false) {
        dispatch_trusted(scope, doc, vev);
    }

    let (vw, vh) = viewport_size(scope);
    let Some(rc) = WebIdlStore::try_clone_module_rc::<HumanizeState>(scope) else {
        return;
    };

    // Precompute all strokes & scroll steps in pure Rust with zero borrows held across V8.
    let (moves, scrolls, final_pos) = {
        let mut st = rc.borrow_mut();
        let mut from = st.last_pos.unwrap_or((vw * 0.5, vh * 0.45));
        let n_anchors = if st.next_unit() < 0.5 { 2 } else { 3 };
        let mut mouse_t = 40.0 + st.next_unit() * 40.0;
        let mut prev: Option<(f64, f64)> = None;
        let mut move_plan: Vec<(f64, f64, i32, i32, f64)> = Vec::new();

        for _ in 0..n_anchors {
            let to_x = 60.0 + st.next_unit() * (vw - 120.0);
            let to_y = 60.0 + st.next_unit() * (vh - 120.0);
            let tw = (28.0 + st.next_unit() * 48.0) as f32;
            let profile = st.next_profile(50.0);
            let traj = mouse_trajectory(
                (from.0 as f32, from.1 as f32),
                (to_x as f32, to_y as f32),
                tw,
                &profile,
            );
            let base = mouse_t;
            let mut stroke_end = 700.0_f64;
            for p in &traj {
                let px = p.x as f64;
                let py = p.y as f64;
                let (mx, my) = prev
                    .map(|(ox, oy)| ((px - ox).round() as i32, (py - oy).round() as i32))
                    .unwrap_or((0, 0));
                let at = base + (p.t_ms as f64).round();
                move_plan.push((px, py, mx, my, at));
                prev = Some((px, py));
                stroke_end = p.t_ms as f64;
            }
            mouse_t = base + stroke_end.round() + (50.0 + st.next_unit() * 120.0);
            from = (to_x, to_y);
        }

        let mut sc_t = mouse_t + 100.0;
        let mut scroll_plan = Vec::with_capacity(2);
        for (base_dy, span_dy) in [(80.0, 40.0), (60.0, 30.0)] {
            let dy = base_dy + st.next_unit() * span_dy;
            scroll_plan.push((dy, sc_t));
            sc_t += 100.0 + st.next_unit() * 100.0;
        }
        (move_plan, scroll_plan, from)
    };

    sync_last_pos(scope, final_pos.0, final_pos.1);

    for (px, py, mx, my, at_ms) in moves {
        let payload = v8::Array::new(scope, 5);
        let v0 = v8::Number::new(scope, generation as f64);
        let v1 = v8::Number::new(scope, px);
        let v2 = v8::Number::new(scope, py);
        let v3 = v8::Integer::new(scope, mx);
        let v4 = v8::Integer::new(scope, my);
        let _ = payload.set_index(scope, 0, v0.into());
        let _ = payload.set_index(scope, 1, v1.into());
        let _ = payload.set_index(scope, 2, v2.into());
        let _ = payload.set_index(scope, 3, v3.into());
        let _ = payload.set_index(scope, 4, v4.into());
        if let Some(cb) = v8::Function::builder(move_tick_cb)
            .data(payload.into())
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            schedule_bg_timeout(scope, cb, at_ms);
        }
    }

    for (dy, at_ms) in scrolls {
        let payload = v8::Array::new(scope, 2);
        let v0 = v8::Number::new(scope, generation as f64);
        let v1 = v8::Number::new(scope, dy);
        let _ = payload.set_index(scope, 0, v0.into());
        let _ = payload.set_index(scope, 1, v1.into());
        if let Some(cb) = v8::Function::builder(scroll_tick_cb)
            .data(payload.into())
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            schedule_bg_timeout(scope, cb, at_ms);
        }
    }

    let gen_v = v8::Number::new(scope, generation as f64);
    if let Some(cycle_cb) = v8::Function::builder(cycle_tick_cb)
        .data(gen_v.into())
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        schedule_bg_timeout(scope, cycle_cb, 4000.0);
    }
}

fn bind_focusin_listener(scope: &mut v8::PinScope, doc: v8::Local<v8::Object>) {
    if get_private(scope, doc, PRIV_FOCUSIN_BOUND).is_some_and(|v| v.is_true()) {
        return;
    }
    let Some(add_ev) = get_prop(scope, doc, "addEventListener")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let Some(cb) = v8::Function::builder(focusin_listener_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let Some(ev_name) = v8_str(scope, "focusin") else {
        return;
    };
    let capture = v8::Boolean::new(scope, true);
    v8::tc_scope!(let tc, scope);
    let _ = add_ev.call(tc, doc.into(), &[ev_name.into(), cb.into(), capture.into()]);
    let yes = v8::Boolean::new(tc, true);
    set_private(tc, doc, PRIV_FOCUSIN_BOUND, yes.into());
}

/// Install the native behavioral input humanizer on the current Window context.
///
/// Seeds the non-enumerable `globalThis.__bo_input_events` tap synchronously,
/// binds the single-shot `focusin` keystroke burst listener on `document`,
/// dispatches an initial trusted `mousemove`+`pointermove` pair, and launches
/// the unref'd background Sigma-Lognormal mouse + wheel/scroll cycle.
pub fn install(scope: &mut v8::PinScope) {
    let Some((doc, _body)) = get_doc_and_body(scope) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    if let Some(k) = v8_str(scope, "__bo_mark_trusted") {
        let _ = global.delete(scope, k.into());
    }

    let now = current_now_ms(scope);
    let generation = WebIdlStore::clone_module_rc(scope, HumanizeState::new)
        .map(|rc| {
            let mut st = rc.borrow_mut();
            st.generation = st.generation.wrapping_add(1);
            st.t0_ms = now;
            st.generation
        })
        .unwrap_or(1);

    let _ = get_or_create_tap(scope);
    bind_focusin_listener(scope, doc);
    seed_historical_coords(scope);
    run_cycle(scope, generation);
}

/// Quiesce pending ambient background humanizer timers (`move_tick_cb`,
/// `scroll_tick_cb`, `cycle_tick_cb`, `key_tick_cb`) by advancing the
/// monotonic cycle generation in O(1), while preserving `last_pos`, `t0_ms`,
/// the recorded behavioral tap, and the `focusin` binding.
pub(crate) fn pause_ambient_cycle(scope: &mut v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<HumanizeState>(scope) {
        let mut st = rc.borrow_mut();
        st.generation = st.generation.wrapping_add(1);
    }
}

/// Reset the per-page humanizer tap buffer (`globalThis.__bo_input_events`),
/// clear the `focusin` listener sentinel on `document` so warm-reused pages
/// cleanly re-bind keystroke bursts after `events::reset_for_reuse`, and bump
/// the monotonic cycle generation so pending background timers become no-ops.
pub fn reset_buffer(scope: &mut v8::PinScope) {
    let now = current_now_ms(scope);
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<HumanizeState>(scope) {
        let mut st = rc.borrow_mut();
        st.generation = st.generation.wrapping_add(1);
        st.t0_ms = now;
        st.last_pos = None;
        st.hovered_node_id = None;
        st.hovered_chain.clear();
    }

    let global = scope.get_current_context().global(scope);
    if let Some(doc) =
        get_prop(scope, global, "document").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        delete_private(scope, doc, PRIV_FOCUSIN_BOUND);
    }
    let Some(tap) = get_private(scope, global, PRIV_INPUT_EVENTS_TAP)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    for bucket in ["mouse", "key", "touch", "scroll"] {
        if let Some(arr) =
            get_prop(scope, tap, bucket).and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            && let Some(lk) = v8_str(scope, "length")
        {
            let zero = v8::Integer::new(scope, 0);
            let _ = arr.set(scope, lk.into(), zero.into());
        }
    }
    if let Some(counters) =
        get_prop(scope, tap, "counters").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        for ck in ["key", "mouse", "touch", "scroll", "accel"] {
            if let Some(k) = v8_str(scope, ck) {
                let zero = v8::Integer::new(scope, 0);
                let _ = counters.set(scope, k.into(), zero.into());
            }
        }
    }
    if let Some(lp) = v8_str(scope, "_lastPos") {
        let _ = tap.delete(scope, lp.into());
    }
}
