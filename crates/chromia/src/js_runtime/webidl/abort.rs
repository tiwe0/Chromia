//! Native V8 implementations of `AbortController` and `AbortSignal`
//! (WHATWG DOM §3.1–3.2).
//!
//! All JS-referenced fields (`AbortController.signal`, `AbortSignal.reason`,
//! `AbortSignal.onabort`) are stored in `v8::Private` slots on the JS wrappers
//! (zero `v8::Global` strong roots -> zero GC reference cycles).
//! `AbortSignal.any(signals)` flattens & deduplicates root non-dependent source
//! signals per WHATWG DOM §3.2 so collecting an intermediate composite signal
//! never breaks downstream dependents, and marks all live dependents aborted
//! before firing `"abort"` events.

use super::builder::{
    InterfaceBuilder, delete_private, get_private, get_prop, require_construct_call, set_private,
    throw_type_error,
};
use super::dom_exception::new_dom_exception;
use super::events::{self, TargetKey};
use super::store::{InterfaceId, WebIdlStore};
use super::timers;
use deno_core::v8;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

const PRIV_AC_SIGNAL: &str = "__bo_ac_signal__";
const PRIV_AS_REASON: &str = "__bo_as_reason__";
const PRIV_AS_ONABORT: &str = "__bo_as_onabort__";

type RemovalRecord = (TargetKey, u64, v8::Weak<v8::Object>);

/// What the engine does when a signal is aborted, with that signal. The page does
/// not see this.
type Step = Box<dyn FnOnce(&mut v8::PinScope, v8::Local<v8::Object>)>;

/// Pure-POD / weak-ref Rust state backing an `AbortSignal` (zero `v8::Global`s).
struct AbortSignalState {
    aborted: bool,
    dependent: bool,
    /// `(TargetKey, listener_id, Weak<target_obj>)` pairs registered via
    /// `addEventListener(..., { signal })` to remove when this signal aborts.
    listener_removals: Vec<RemovalRecord>,
    /// The steps of [`when_aborted`] with their numbers.
    steps: Vec<(u64, Step)>,
    last_step: u64,
    /// For dependent signals (`AbortSignal.any`): flattened root non-dependent
    /// source signals `(handle_id, Weak<source_signal>)` per WHATWG DOM §3.2.
    source_signals: Vec<(u32, v8::Weak<v8::Object>)>,
    /// For root source signals: weak refs to dependent composite signals
    /// `(handle_id, Weak<dependent_signal>)`.
    dependents: Vec<(u32, v8::Weak<v8::Object>)>,
}

impl AbortSignalState {
    fn new(dependent: bool) -> Self {
        Self {
            aborted: false,
            dependent,
            listener_removals: Vec::new(),
            steps: Vec::new(),
            last_step: 0,
            source_signals: Vec::new(),
            dependents: Vec::new(),
        }
    }
}

/// Default abort reason per WHATWG DOM §3.2:
/// `new DOMException("signal is aborted without reason", "AbortError")`.
fn default_abort_reason<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
    if let Some(ex) = new_dom_exception(scope, "signal is aborted without reason", "AbortError") {
        ex.into()
    } else if let Some(s) = v8::String::new(scope, "AbortError: signal is aborted without reason") {
        v8::Exception::error(scope, s)
    } else {
        v8::undefined(scope).into()
    }
}

/// Create a fresh native `AbortSignal` instance in the current context.
pub fn new_abort_signal<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    new_abort_signal_with_kind(scope, false)
}

fn new_abort_signal_with_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dependent: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(AbortSignalState::new(dependent)));
    WebIdlStore::new_instance(scope, InterfaceId::AbortSignal, state)
}

/// Check whether `val` is a native `AbortSignal` that is already aborted.
pub fn is_aborted(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> bool {
    WebIdlStore::clone_rc::<AbortSignalState>(scope, val, InterfaceId::AbortSignal)
        .is_some_and(|rc| rc.borrow().aborted)
}

/// Do `step` when `signal` is aborted, before its event. Returns the number of the
/// step for [`forget_step`]. Whoever needs it keeps the signal alive.
pub(crate) fn when_aborted(
    scope: &v8::PinScope,
    signal: v8::Local<v8::Object>,
    step: impl FnOnce(&mut v8::PinScope, v8::Local<v8::Object>) + 'static,
) -> u64 {
    let Some(state) = state_of(scope, signal) else {
        return 0;
    };
    let mut state = state.borrow_mut();
    state.last_step += 1;
    let number = state.last_step;
    state.steps.push((number, Box::new(step)));
    number
}

/// The step `number` of `signal` is not needed any more.
pub(crate) fn forget_step(scope: &v8::PinScope, signal: v8::Local<v8::Object>, number: u64) {
    if let Some(state) = state_of(scope, signal) {
        state.borrow_mut().steps.retain(|(own, _)| *own != number);
    }
}

fn state_of(
    scope: &v8::PinScope,
    signal: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<AbortSignalState>>> {
    WebIdlStore::clone_rc(scope, signal.into(), InterfaceId::AbortSignal)
}

/// Register an `EventTarget` listener removal step to run when `signal` aborts.
pub(crate) fn register_listener_removal(
    scope: &mut v8::PinScope,
    signal_val: v8::Local<v8::Value>,
    target_key: TargetKey,
    listener_id: u64,
    target_obj: v8::Local<v8::Object>,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<AbortSignalState>(scope, signal_val, InterfaceId::AbortSignal)
        && !rc.borrow().aborted
    {
        let weak_target = v8::Weak::new(scope, target_obj);
        rc.borrow_mut()
            .listener_removals
            .push((target_key, listener_id, weak_target));
    }
}

fn run_removals(scope: &mut v8::PinScope, removals: Vec<RemovalRecord>) {
    for (target_key, listener_id, weak_target) in removals {
        let live_target = weak_target.to_local(scope);
        events::remove_listener_by_id(scope, target_key, listener_id, live_target);
    }
}

/// Execute the WHATWG DOM §3.2 "signal abort" algorithm on `signal_obj`:
/// 1. If already aborted, no-op.
/// 2. Record `reason` in `PRIV_AS_REASON` and mark `signal_obj` aborted.
/// 3. Mark all live non-aborted dependent signals aborted with `reason` BEFORE
///    firing any `"abort"` event (so source listeners observe `dep.aborted === true`).
/// 4. Run the steps of the engine and dispatch `"abort"` on `signal_obj`, then on
///    each newly-aborted dependent signal.
fn signal_abort(
    scope: &mut v8::PinScope,
    signal_obj: v8::Local<v8::Object>,
    reason_arg: Option<v8::Local<v8::Value>>,
) {
    let Some(rc) = WebIdlStore::clone_rc::<AbortSignalState>(
        scope,
        signal_obj.into(),
        InterfaceId::AbortSignal,
    ) else {
        return;
    };
    if rc.borrow().aborted {
        return;
    }

    let reason_local = match reason_arg {
        Some(v) if !v.is_undefined() => v,
        _ => default_abort_reason(scope),
    };
    set_private(scope, signal_obj, PRIV_AS_REASON, reason_local);

    let raw_deps = {
        let mut st = rc.borrow_mut();
        st.aborted = true;
        st.source_signals.clear();
        std::mem::take(&mut st.dependents)
    };

    // Mark every live dependent signal aborted BEFORE dispatching `"abort"`.
    let mut deps_to_fire = Vec::new();
    for (_, weak_dep) in raw_deps {
        let Some(dep_obj) = weak_dep.to_local(scope) else {
            continue;
        };
        let Some(dep_rc) = WebIdlStore::clone_rc::<AbortSignalState>(
            scope,
            dep_obj.into(),
            InterfaceId::AbortSignal,
        ) else {
            continue;
        };
        if dep_rc.borrow().aborted {
            continue;
        }
        set_private(scope, dep_obj, PRIV_AS_REASON, reason_local);
        {
            let mut dst = dep_rc.borrow_mut();
            dst.aborted = true;
            dst.source_signals.clear();
        }
        deps_to_fire.push((dep_obj, dep_rc));
    }

    run_abort_steps(scope, signal_obj, &rc);
    for (dep_obj, dep_rc) in deps_to_fire {
        run_abort_steps(scope, dep_obj, &dep_rc);
    }
}

/// Tell everybody who waits for it that `signal` is aborted: first the engine, then
/// the page.
fn run_abort_steps(
    scope: &mut v8::PinScope,
    signal: v8::Local<v8::Object>,
    state: &RefCell<AbortSignalState>,
) {
    let removals = std::mem::take(&mut state.borrow_mut().listener_removals);
    run_removals(scope, removals);
    let steps = std::mem::take(&mut state.borrow_mut().steps);
    for (_, step) in steps {
        step(scope, signal);
    }
    if let Some(ev) = events::new_event(scope, "abort", false, false) {
        let _ = events::dispatch_event_on(scope, signal, ev);
    }
}

// ---------------------------------------------------------------------------
// AbortSignal accessors, methods & static factories
// ---------------------------------------------------------------------------

fn sig_get_aborted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<AbortSignalState>(
        scope,
        args.this().into(),
        InterfaceId::AbortSignal,
    ) {
        rv.set_bool(rc.borrow().aborted);
    }
}

fn sig_get_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let is_aborted = WebIdlStore::clone_rc::<AbortSignalState>(
        scope,
        args.this().into(),
        InterfaceId::AbortSignal,
    )
    .is_some_and(|rc| rc.borrow().aborted);
    if !is_aborted {
        rv.set_undefined();
        return;
    }
    if let Some(val) = get_private(scope, args.this(), PRIV_AS_REASON) {
        rv.set(val);
    } else {
        rv.set_undefined();
    }
}

fn sig_get_onabort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_private(scope, args.this(), PRIV_AS_ONABORT)
        .filter(|v| v.is_function())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn sig_set_onabort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_function() {
        set_private(scope, args.this(), PRIV_AS_ONABORT, val);
    } else {
        delete_private(scope, args.this(), PRIV_AS_ONABORT);
    }
}

fn sig_throw_if_aborted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let aborted = WebIdlStore::clone_rc::<AbortSignalState>(
        scope,
        args.this().into(),
        InterfaceId::AbortSignal,
    )
    .is_some_and(|rc| rc.borrow().aborted);
    if aborted {
        let reason = get_private(scope, args.this(), PRIV_AS_REASON)
            .unwrap_or_else(|| v8::undefined(scope).into());
        scope.throw_exception(reason);
    }
}

fn sig_static_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(signal_obj) = new_abort_signal(scope) else {
        return;
    };
    let reason = if args.length() >= 1 && !args.get(0).is_undefined() {
        args.get(0)
    } else {
        default_abort_reason(scope)
    };
    set_private(scope, signal_obj, PRIV_AS_REASON, reason);
    if let Some(rc) = WebIdlStore::clone_rc::<AbortSignalState>(
        scope,
        signal_obj.into(),
        InterfaceId::AbortSignal,
    ) {
        rc.borrow_mut().aborted = true;
    }
    rv.set(signal_obj.into());
}

fn timeout_fire_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(signal_obj) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let reason = new_dom_exception(scope, "signal timed out", "TimeoutError")
        .map(Into::into)
        .unwrap_or_else(|| default_abort_reason(scope));
    signal_abort(scope, signal_obj, Some(reason));
}

fn sig_static_timeout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'timeout' on 'AbortSignal': 1 argument required, but only 0 present.",
        );
        return;
    }
    // WebIDL `[EnforceRange] unsigned long long`.
    let Some(num) = args.get(0).number_value(scope) else {
        return;
    };
    if !num.is_finite() || !(0.0..=9_007_199_254_740_991.0).contains(&num) {
        throw_type_error(
            scope,
            "Failed to execute 'timeout' on 'AbortSignal': Value is outside the 'unsigned long long' value range.",
        );
        return;
    }
    let ms = num.trunc();
    let Some(signal_obj) = new_abort_signal(scope) else {
        return;
    };

    // The page waits for what the signal may end, and not for the signal.
    if let Some(cb) = v8::Function::builder(timeout_fire_cb)
        .data(signal_obj.into())
        .build(scope)
    {
        timers::schedule_bg_timeout(scope, cb, ms as i32);
    }

    rv.set(signal_obj.into());
}

/// Collect an arbitrary JS iterable of `AbortSignal` values via `[Symbol.iterator]`.
fn collect_abort_signals<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iterable: v8::Local<'s, v8::Value>,
) -> Option<Vec<v8::Local<'s, v8::Object>>> {
    let Ok(obj) = v8::Local::<v8::Object>::try_from(iterable) else {
        throw_type_error(
            scope,
            "Failed to execute 'any' on 'AbortSignal': The provided value cannot be converted to a sequence.",
        );
        return None;
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    let iter_fn_val = obj.get(scope, sym_iter.into())?;
    let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_fn_val) else {
        throw_type_error(
            scope,
            "Failed to execute 'any' on 'AbortSignal': The object must have a callable @@iterator property.",
        );
        return None;
    };
    let iter_val = iter_fn.call(scope, obj.into(), &[])?;
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
        throw_type_error(scope, "Iterator result is not an object.");
        return None;
    };
    let next_val = get_prop(scope, iter_obj, "next")?;
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        throw_type_error(scope, "Iterator 'next' is not callable.");
        return None;
    };

    let mut signals = Vec::new();
    loop {
        let step_val = next_fn.call(scope, iter_obj.into(), &[])?;
        let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step_val) else {
            throw_type_error(scope, "Iterator result is not an object.");
            return None;
        };
        if get_prop(scope, step_obj, "done").is_some_and(|v| v.boolean_value(scope)) {
            break;
        }
        let item = get_prop(scope, step_obj, "value")?;
        if !WebIdlStore::is_instance(scope, item, InterfaceId::AbortSignal) {
            throw_type_error(
                scope,
                "Failed to execute 'any' on 'AbortSignal': Failed to convert value to 'AbortSignal'.",
            );
            return None;
        }
        let sig_obj = v8::Local::<v8::Object>::try_from(item).ok()?;
        signals.push(sig_obj);
    }
    Some(signals)
}

fn sig_static_any<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'any' on 'AbortSignal': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(sources) = collect_abort_signals(scope, args.get(0)) else {
        return;
    };
    let Some(dependent) = new_abort_signal_with_kind(scope, true) else {
        return;
    };

    // 1. If any input signal is already aborted, return an immediately-aborted
    //    composite signal carrying the first aborted input's reason.
    for &src in &sources {
        let aborted =
            WebIdlStore::clone_rc::<AbortSignalState>(scope, src.into(), InterfaceId::AbortSignal)
                .is_some_and(|rc| rc.borrow().aborted);
        if aborted {
            let reason = get_private(scope, src, PRIV_AS_REASON)
                .unwrap_or_else(|| default_abort_reason(scope));
            set_private(scope, dependent, PRIV_AS_REASON, reason);
            if let Some(dep_rc) = WebIdlStore::clone_rc::<AbortSignalState>(
                scope,
                dependent.into(),
                InterfaceId::AbortSignal,
            ) {
                dep_rc.borrow_mut().aborted = true;
            }
            rv.set(dependent.into());
            return;
        }
    }

    // 2. Flatten & deduplicate root non-dependent source signals per WHATWG DOM
    //    §3.2 so GC'ing an intermediate composite signal never disconnects
    //    downstream dependents from the root source signal.
    let mut seen_roots: HashSet<u32> = HashSet::new();
    let mut root_sources: Vec<(u32, v8::Local<v8::Object>)> = Vec::new();
    for src in sources {
        let Some((_, src_id)) =
            WebIdlStore::unwrap_handle(scope, src.into(), InterfaceId::AbortSignal)
        else {
            continue;
        };
        let Some(rc) =
            WebIdlStore::clone_rc::<AbortSignalState>(scope, src.into(), InterfaceId::AbortSignal)
        else {
            continue;
        };
        if rc.borrow().dependent {
            let st = rc.borrow();
            for (root_id, root_weak) in &st.source_signals {
                if seen_roots.insert(*root_id)
                    && let Some(root_obj) = root_weak.to_local(scope)
                {
                    root_sources.push((*root_id, root_obj));
                }
            }
        } else if seen_roots.insert(src_id) {
            root_sources.push((src_id, src));
        }
    }

    // 3. Link `dependent` weakly to each flattened root source signal (and prune
    //    dead weak entries from each root so long-lived signals stay bounded).
    let Some((_, dep_id)) =
        WebIdlStore::unwrap_handle(scope, dependent.into(), InterfaceId::AbortSignal)
    else {
        rv.set(dependent.into());
        return;
    };
    let Some(dep_rc) = WebIdlStore::clone_rc::<AbortSignalState>(
        scope,
        dependent.into(),
        InterfaceId::AbortSignal,
    ) else {
        rv.set(dependent.into());
        return;
    };

    for (root_id, root_obj) in root_sources {
        let weak_root = v8::Weak::new(scope, root_obj);
        dep_rc
            .borrow_mut()
            .source_signals
            .push((root_id, weak_root));

        if let Some(root_rc) = WebIdlStore::clone_rc::<AbortSignalState>(
            scope,
            root_obj.into(),
            InterfaceId::AbortSignal,
        ) {
            let weak_dep = v8::Weak::new(scope, dependent);
            let mut rst = root_rc.borrow_mut();
            rst.dependents.retain(|(_, w)| !w.is_empty());
            if !rst.dependents.iter().any(|(id, _)| *id == dep_id) {
                rst.dependents.push((dep_id, weak_dep));
            }
        }
    }
    rv.set(dependent.into());
}

// ---------------------------------------------------------------------------
// AbortController constructor, accessor & method
// ---------------------------------------------------------------------------

fn abort_controller_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "AbortController") {
        return;
    }
    let Some(signal_obj) = new_abort_signal(scope) else {
        return;
    };
    let this = args.this();
    set_private(scope, this, PRIV_AC_SIGNAL, signal_obj.into());
    WebIdlStore::wrap(scope, this, InterfaceId::AbortController, ());
}

fn ac_get_signal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(sig) = get_private(scope, args.this(), PRIV_AC_SIGNAL) {
        rv.set(sig);
    }
}

fn ac_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(sig_val) = get_private(scope, args.this(), PRIV_AC_SIGNAL)
        && let Ok(sig) = v8::Local::<v8::Object>::try_from(sig_val)
    {
        let reason = (args.length() >= 1).then(|| args.get(0));
        signal_abort(scope, sig, reason);
    }
}

/// Install native `AbortSignal` (inheriting `EventTarget`) and `AbortController`.
pub fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::AbortSignal)
        .inherit(InterfaceId::EventTarget)
        .getter("aborted", sig_get_aborted)
        .getter("reason", sig_get_reason)
        .getter_setter("onabort", sig_get_onabort, sig_set_onabort)
        .method("throwIfAborted", sig_throw_if_aborted, 0)
        .static_method("abort", sig_static_abort, 0)
        .static_method("timeout", sig_static_timeout, 1)
        .static_method("any", sig_static_any, 1)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::AbortController,
        abort_controller_ctor,
        0,
    )
    .getter("signal", ac_get_signal)
    .method("abort", ac_abort, 0)
    .finish();
}
