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

use crate::js_runtime::internal_state;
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
use std::collections::VecDeque;

const PRIV_FOCUSIN_BOUND: &str = "__chromia_humanize_focusin_bound__";
const PRIV_ELEMENT_TYPED: &str = "__chromia_humanize_typed__";
/// Sample stride over raw 8 ms (125 Hz) Sigma-Lognormal trajectories (3 × 8 ms
/// = 24 ms ≈ 42 Hz), matching realistic display-frame coalescing while ensuring
/// every intra-stroke step stays strictly under 25 ms even on long strokes.
const AMBIENT_SAMPLE_STRIDE: usize = 3;
/// Delay (ms) before the ambient cycle starts in a document that is an anti-bot
/// challenge (`keep_long_timers_refed`).
const CHALLENGE_PROBE_DELAY_MS: f64 = 60.0;
/// Idle pause (ms) after scrolls before starting the next ambient cycle.
const AMBIENT_CYCLE_PAUSE_MS: u64 = 2_000;

#[derive(Clone, Copy)]
enum AmbientStepKind {
    Move { px: f64, py: f64, mx: i32, my: i32 },
    Scroll { dy: f64 },
    NextCycle,
}

#[derive(Clone, Copy)]
struct AmbientStep {
    delay_ms: u64,
    kind: AmbientStepKind,
}

/// Pure-POD per-isolate humanizer state stored in [`WebIdlStore`] (zero `v8::Global`).
pub(super) struct HumanizeState {
    rng: StdRng,
    pub(super) t0_ms: f64,
    pub(super) last_pos: Option<(f64, f64)>,
    pub(super) hovered_node_id: Option<u32>,
    pub(super) hovered_chain: Vec<u32>,
    pub(super) generation: u64,
    ambient_queue: VecDeque<AmbientStep>,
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
            ambient_queue: VecDeque::new(),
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

fn schedule_next_ambient_step(scope: &mut v8::PinScope, generation: u64) {
    let next_delay = WebIdlStore::try_clone_module_rc::<HumanizeState>(scope).and_then(|rc| {
        let st = rc.borrow();
        (st.generation == generation)
            .then(|| st.ambient_queue.front().map(|s| s.delay_ms))
            .flatten()
    });
    let Some(delay_ms) = next_delay else {
        return;
    };
    let gen_v = v8::Number::new(scope, generation as f64);
    if let Some(cb) = v8::Function::builder(ambient_step_cb)
        .data(gen_v.into())
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        schedule_bg_timeout(scope, cb, delay_ms as f64);
    }
}

fn ambient_step_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(generation) = extract_generation(scope, args.data()) else {
        return;
    };
    let step = WebIdlStore::try_clone_module_rc::<HumanizeState>(scope).and_then(|rc| {
        let mut st = rc.borrow_mut();
        if st.generation != generation {
            return None;
        }
        st.ambient_queue.pop_front()
    });
    let Some(step) = step else {
        return;
    };
    match step.kind {
        AmbientStepKind::Move { px, py, mx, my } => {
            fire_move_pair(scope, px, py, mx, my, true);
            sync_last_pos(scope, px, py);
        }
        AmbientStepKind::Scroll { dy } => {
            fire_scroll_step(scope, dy);
        }
        AmbientStepKind::NextCycle => {
            run_cycle(scope, generation);
            return;
        }
    }
    schedule_next_ambient_step(scope, generation);
}

fn challenge_probe_cb<'s>(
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
    // Normal non-challenge pages do not emit synthetic ambient mouse/scroll
    // events during navigation or SPA hydration; only anti-bot challenge pages
    // (`keep_long_timers_refed`) activate the background Sigma-Lognormal cycle.
    if !internal_state::keep_long_timers_refed(scope) {
        return;
    }
    if let Some((lx, ly)) =
        WebIdlStore::try_clone_module_rc::<HumanizeState>(scope).and_then(|rc| rc.borrow().last_pos)
    {
        fire_move_pair(scope, lx, ly, 1, 0, false);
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

fn seed_historical_coords(scope: &mut v8::PinScope, emit_dom_pair: bool) {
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

    if emit_dom_pair {
        fire_move_pair(scope, last_x, last_y, 1, 0, false);
    }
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

    // Plan frame-coalesced (~30–60 Hz) strokes & scroll steps in pure Rust and
    // store relative step delays in `HumanizeState::ambient_queue` so at most
    // ONE unref'd timer is ever live (zero upfront timer storms or post-jank
    // catch-up floods).
    {
        let mut st = rc.borrow_mut();
        if st.generation != generation {
            return;
        }
        let mut from = st.last_pos.unwrap_or((vw * 0.5, vh * 0.45));
        let n_anchors = if st.next_unit() < 0.5 { 2 } else { 3 };
        let mut lead_delay_ms = (40.0 + st.next_unit() * 40.0).round() as u64;
        let mut prev: Option<(f64, f64)> = None;
        let mut steps = VecDeque::with_capacity(n_anchors * 48 + 4);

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
            let mut prev_t_ms = 0.0_f64;
            let mut first_in_stroke = true;
            for (idx, p) in traj.iter().enumerate() {
                let is_last = idx + 1 == traj.len();
                if idx % AMBIENT_SAMPLE_STRIDE != 0 && !is_last {
                    continue;
                }
                let px = p.x as f64;
                let py = p.y as f64;
                let (mx, my) = prev
                    .map(|(ox, oy)| ((px - ox).round() as i32, (py - oy).round() as i32))
                    .unwrap_or((0, 0));
                let cur_t_ms = p.t_ms as f64;
                let delay_ms = if first_in_stroke {
                    first_in_stroke = false;
                    lead_delay_ms
                } else {
                    (cur_t_ms - prev_t_ms).round().max(16.0) as u64
                };
                steps.push_back(AmbientStep {
                    delay_ms,
                    kind: AmbientStepKind::Move { px, py, mx, my },
                });
                prev = Some((px, py));
                prev_t_ms = cur_t_ms;
            }
            // Realistic human visual-fixation dwell (180–340 ms) between strokes.
            lead_delay_ms = (180.0 + st.next_unit() * 160.0).round() as u64;
            from = (to_x, to_y);
        }

        for (base_dy, span_dy) in [(80.0, 40.0), (60.0, 30.0)] {
            let dy = base_dy + st.next_unit() * span_dy;
            let delay_ms = (120.0 + st.next_unit() * 100.0).round() as u64;
            steps.push_back(AmbientStep {
                delay_ms,
                kind: AmbientStepKind::Scroll { dy },
            });
        }

        steps.push_back(AmbientStep {
            delay_ms: AMBIENT_CYCLE_PAUSE_MS,
            kind: AmbientStepKind::NextCycle,
        });
        st.ambient_queue = steps;
    }

    schedule_next_ambient_step(scope, generation);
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

fn init_humanize_base(scope: &mut v8::PinScope) -> Option<u64> {
    let (doc, _body) = get_doc_and_body(scope)?;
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
            st.ambient_queue.clear();
            st.generation
        })
        .unwrap_or(1);

    let _ = get_or_create_tap(scope);
    bind_focusin_listener(scope, doc);
    Some(generation)
}

/// Passive navigation-time humanizer setup used during initial page load.
///
/// Seeds the private historical `__bo_input_events` tap + `last_pos` and binds
/// the `focusin` keystroke listener synchronously with **zero** DOM
/// `mousemove`/`pointermove`/`wheel` dispatches.
/// [`start_soon_for_challenge`] starts the ambient cycle if the page needs it.
pub(crate) fn install_for_navigation(scope: &mut v8::PinScope) {
    if init_humanize_base(scope).is_some() {
        seed_historical_coords(scope, false);
    }
}

/// Start the ~60 Hz Sigma-Lognormal ambient cycle shortly after a document
/// turned out to be an anti-bot challenge (`keep_long_timers_refed`), if the
/// humanizer is installed.
pub(crate) fn start_soon_for_challenge(scope: &mut v8::PinScope) {
    if WebIdlStore::try_clone_module_rc::<HumanizeState>(scope).is_none() {
        return;
    }
    let generation = current_generation(scope);
    let gen_v = v8::Number::new(scope, generation as f64);
    if let Some(cb) = v8::Function::builder(challenge_probe_cb)
        .data(gen_v.into())
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        schedule_bg_timeout(scope, cb, CHALLENGE_PROBE_DELAY_MS);
    }
}

/// Install the native behavioral input humanizer on the current Window context.
///
/// When called while a normal document is still loading (`readyState ===
/// "loading"` and not in anti-bot challenge mode — e.g. warm navigation),
/// delegates to `install_for_navigation` so initial page load never suffers
/// spurious ambient mouse/scroll bursts. On loaded documents (explicit
/// `Page::install_humanize` / `humanize::install`) or challenge documents,
/// dispatches an initial trusted `mousemove`+`pointermove` pair and starts the
/// single-chained ~60 Hz Sigma-Lognormal background cycle immediately.
pub fn install(scope: &mut v8::PinScope) {
    if internal_state::document_ready_state(scope) == "loading"
        && !internal_state::keep_long_timers_refed(scope)
    {
        install_for_navigation(scope);
        return;
    }
    let Some(generation) = init_humanize_base(scope) else {
        return;
    };
    seed_historical_coords(scope, true);
    run_cycle(scope, generation);
}

/// Quiesce pending ambient background humanizer timers (`ambient_step_cb`,
/// `challenge_probe_cb`, `key_tick_cb`) by advancing the monotonic cycle
/// generation and clearing the queued steps in O(1), while preserving
/// `last_pos`, `t0_ms`, the recorded behavioral tap, and the `focusin` binding.
pub(crate) fn pause_ambient_cycle(scope: &mut v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<HumanizeState>(scope) {
        let mut st = rc.borrow_mut();
        st.generation = st.generation.wrapping_add(1);
        st.ambient_queue.clear();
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
        st.ambient_queue.clear();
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
