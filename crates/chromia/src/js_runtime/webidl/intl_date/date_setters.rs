//! Native V8 profile-timezone wrappers for all 8 local `Date.prototype.set*`
//! mutators (`setFullYear`, `setYear`, `setMonth`, `setDate`, `setHours`,
//! `setMinutes`, `setSeconds`, `setMilliseconds`).
//!
//! Ensures complete getter↔setter symmetry in the active stealth profile
//! timezone so date-iteration libraries (e.g. Chart.js / `date-fns` loops
//! calling `d.setHours(0, 0, 0, 0); d.setDate(d.getDate() + 1)`) advance
//! identically to Chrome 148 regardless of host OS timezone, while preserving
//! realm-local pristine built-ins in `v8::Private` slots on `globalThis`
//! (zero JS closures, zero `v8::Global` cycles, single-evaluation `ToNumber`
//! coercion, and exact ECMA-262 / Annex B `setYear` / `NaN` semantics).

use super::date::{compute_tz_parts, days_from_civil};
use super::date_ctor::wall_utc_to_profile_epoch_ms;
use super::{define_hidden_method, get_realm_orig_fn, profile_tz_locale, PRIV_ORIG_DTF};
use crate::js_runtime::webidl::builder::{get_prop, set_private, v8_str};
use deno_core::v8;

const PRIV_ORIG_SET_TIME: &str = "__chromia_orig_date_set_time__";

/// Index of Annex B `Date.prototype.setYear` in [`LOCAL_SETTERS`].
const SET_YEAR_IDX: usize = 1;

/// ECMA-262 maximum valid `[[DateValue]]` magnitude (`±8.64e15` ms).
const MAX_DATE_MS: f64 = 8_640_000_000_000_000.0;

struct LocalSetterSpec {
    name: &'static str,
    arity: i32,
    orig_key: &'static str,
    utc_name: &'static str,
    utc_key: &'static str,
    allow_nan_receiver: bool,
}

const LOCAL_SETTERS: &[LocalSetterSpec] = &[
    LocalSetterSpec {
        name: "setFullYear",
        arity: 3,
        orig_key: "__chromia_orig_date_set_full_year__",
        utc_name: "setUTCFullYear",
        utc_key: "__chromia_orig_date_set_utc_full_year__",
        allow_nan_receiver: true,
    },
    LocalSetterSpec {
        name: "setYear",
        arity: 1,
        orig_key: "__chromia_orig_date_set_year__",
        utc_name: "setUTCFullYear",
        utc_key: "__chromia_orig_date_set_utc_full_year__",
        allow_nan_receiver: true,
    },
    LocalSetterSpec {
        name: "setMonth",
        arity: 2,
        orig_key: "__chromia_orig_date_set_month__",
        utc_name: "setUTCMonth",
        utc_key: "__chromia_orig_date_set_utc_month__",
        allow_nan_receiver: false,
    },
    LocalSetterSpec {
        name: "setDate",
        arity: 1,
        orig_key: "__chromia_orig_date_set_date__",
        utc_name: "setUTCDate",
        utc_key: "__chromia_orig_date_set_utc_date__",
        allow_nan_receiver: false,
    },
    LocalSetterSpec {
        name: "setHours",
        arity: 4,
        orig_key: "__chromia_orig_date_set_hours__",
        utc_name: "setUTCHours",
        utc_key: "__chromia_orig_date_set_utc_hours__",
        allow_nan_receiver: false,
    },
    LocalSetterSpec {
        name: "setMinutes",
        arity: 3,
        orig_key: "__chromia_orig_date_set_minutes__",
        utc_name: "setUTCMinutes",
        utc_key: "__chromia_orig_date_set_utc_minutes__",
        allow_nan_receiver: false,
    },
    LocalSetterSpec {
        name: "setSeconds",
        arity: 2,
        orig_key: "__chromia_orig_date_set_seconds__",
        utc_name: "setUTCSeconds",
        utc_key: "__chromia_orig_date_set_utc_seconds__",
        allow_nan_receiver: false,
    },
    LocalSetterSpec {
        name: "setMilliseconds",
        arity: 1,
        orig_key: "__chromia_orig_date_set_milliseconds__",
        utc_name: "setUTCMilliseconds",
        utc_key: "__chromia_orig_date_set_utc_milliseconds__",
        allow_nan_receiver: false,
    },
];

fn forward_orig_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Value>,
    argv: &[v8::Local<'s, v8::Value>],
    orig_key: &str,
    mut rv: v8::ReturnValue,
) {
    let Some(orig_fn) = get_realm_orig_fn(scope, orig_key) else {
        return;
    };
    if let Some(res) = orig_fn.call(scope, receiver, argv) {
        rv.set(res);
    }
}

fn commit_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    date: v8::Local<'s, v8::Date>,
    epoch_ms: f64,
    mut rv: v8::ReturnValue,
) {
    let Some(orig_set_time) = get_realm_orig_fn(scope, PRIV_ORIG_SET_TIME) else {
        return;
    };
    let num: v8::Local<v8::Value> = v8::Number::new(scope, epoch_ms).into();
    if let Some(res) = orig_set_time.call(scope, date.into(), &[num]) {
        rv.set(res);
    }
}

fn date_local_setter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(idx) = args.data().uint32_value(scope).map(|v| v as usize) else {
        return;
    };
    let Some(spec) = LOCAL_SETTERS.get(idx) else {
        return;
    };

    // Step 1: Validate `[[DateValue]]` internal slot (works cross-realm).
    // Non-Date receivers delegate to pristine V8 built-in for exact TypeError
    // without coercing any arguments.
    let Ok(date) = v8::Local::<v8::Date>::try_from(args.this()) else {
        let argc = args.length().clamp(0, spec.arity);
        let mut raw_argv = Vec::with_capacity(argc as usize);
        for i in 0..argc {
            raw_argv.push(args.get(i));
        }
        forward_orig_setter(scope, args.this().into(), &raw_argv, spec.orig_key, rv);
        return;
    };

    let (tz, _) = profile_tz_locale(scope);
    if tz.is_empty() {
        let argc = args.length().clamp(0, spec.arity);
        let mut raw_argv = Vec::with_capacity(argc as usize);
        for i in 0..argc {
            raw_argv.push(args.get(i));
        }
        forward_orig_setter(scope, date.into(), &raw_argv, spec.orig_key, rv);
        return;
    }

    // Step 2: Coerce provided parameters up to `spec.arity` via `ToNumber`
    // ONCE in spec order (propagating `Symbol()` / throwing `valueOf()`
    // immediately and ignoring extra arguments beyond `spec.arity`).
    let argc = args.length().clamp(0, spec.arity);
    let mut num_argv = Vec::with_capacity(argc as usize);
    for i in 0..argc {
        let Some(num) = args.get(i).to_number(scope) else {
            return;
        };
        num_argv.push(num.into());
    }

    // Zero arguments: required first parameter defaults to `undefined` -> `NaN`.
    if num_argv.is_empty() {
        commit_time(scope, date, f64::NAN, rv);
        return;
    }

    // Step 3: Compute current wall-clock UTC ms in the active profile timezone.
    let ms = date.value_of();
    let wall_utc_ms = if !ms.is_finite() {
        if !spec.allow_nan_receiver {
            rv.set_double(f64::NAN);
            return;
        }
        // ECMA-262 §21.4.4.21 & Annex B §B.2.4.2: when `[[DateValue]]` is `NaN`,
        // `setFullYear` and `setYear` start wall-clock time from `+0` (`1970-01-01T00:00:00.000`).
        0.0
    } else {
        let Some(orig_dtf) = get_realm_orig_fn(scope, PRIV_ORIG_DTF) else {
            forward_orig_setter(scope, date.into(), &num_argv, spec.orig_key, rv);
            return;
        };
        let Some(parts) = compute_tz_parts(scope, orig_dtf, date, &tz) else {
            forward_orig_setter(scope, date.into(), &num_argv, spec.orig_key, rv);
            return;
        };
        let sub_ms = ms.rem_euclid(1_000.0).floor() as i64;
        let total_ms = days_from_civil(parts.year_num, parts.month_num, parts.day_num) * 86_400_000
            + parts.hour_num * 3_600_000
            + parts.minute_num * 60_000
            + parts.second_num * 1_000
            + sub_ms;
        let w = total_ms as f64;
        if w.abs() > MAX_DATE_MS {
            forward_orig_setter(scope, date.into(), &num_argv, spec.orig_key, rv);
            return;
        }
        w
    };

    // Step 4: Apply Annex B §B.2.4.2 `setYear` mapping (`0..=99 -> 1900 + trunc(y)`)
    // onto a separate argument vector so fallback preserves coerced original args.
    let mut utc_argv = num_argv.clone();
    if idx == SET_YEAR_IDX {
        let y = num_argv[0].number_value(scope).unwrap_or(f64::NAN);
        if y.is_nan() {
            commit_time(scope, date, f64::NAN, rv);
            return;
        }
        let yi = y.trunc();
        let full_y = if (0.0..=99.0).contains(&yi) {
            1900.0 + yi
        } else {
            y
        };
        utc_argv[0] = v8::Number::new(scope, full_y).into();
    }

    // Step 5: Perform calendar/rollover arithmetic in UTC on a scratch `Date`
    // via the cached pristine `Date.prototype.setUTC*` built-in.
    let Some(orig_utc_setter) = get_realm_orig_fn(scope, spec.utc_key) else {
        forward_orig_setter(scope, date.into(), &num_argv, spec.orig_key, rv);
        return;
    };
    let Some(scratch) = v8::Date::new(scope, wall_utc_ms) else {
        forward_orig_setter(scope, date.into(), &num_argv, spec.orig_key, rv);
        return;
    };
    let Some(new_wall_val) = orig_utc_setter.call(scope, scratch.into(), &utc_argv) else {
        return;
    };
    let new_wall_utc_ms = new_wall_val.number_value(scope).unwrap_or(f64::NAN);
    if !new_wall_utc_ms.is_finite() {
        commit_time(scope, date, f64::NAN, rv);
        return;
    }

    // Step 6: Map updated wall-clock timestamp back to profile-TZ epoch ms and
    // commit via cached pristine `Date.prototype.setTime` (applies `TimeClip`).
    if let Some(new_epoch_ms) = wall_utc_to_profile_epoch_ms(scope, new_wall_utc_ms, &tz) {
        commit_time(scope, date, new_epoch_ms, rv);
    } else {
        forward_orig_setter(scope, date.into(), &num_argv, spec.orig_key, rv);
    }
}

/// Cache pristine realm-local `Date.prototype.{setTime, setUTC*, set*}`
/// built-ins in `v8::Private` slots on `globalThis` and install Chrome-148-exact
/// profile-timezone wrappers for all 8 local setters.
pub(super) fn install_in_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(date_ctor) =
        get_prop(scope, global, "Date").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(date_proto) = get_prop(scope, date_ctor, "prototype")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(orig_set_time) = get_prop(scope, date_proto, "setTime")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    set_private(scope, global, PRIV_ORIG_SET_TIME, orig_set_time.into());

    for (idx, spec) in LOCAL_SETTERS.iter().enumerate() {
        if let Some(orig_utc) = get_prop(scope, date_proto, spec.utc_name)
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            set_private(scope, global, spec.utc_key, orig_utc.into());
        }
        let Some(orig_fn) = get_prop(scope, date_proto, spec.name)
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        else {
            continue;
        };
        set_private(scope, global, spec.orig_key, orig_fn.into());

        let tag = v8::Integer::new_from_unsigned(scope, idx as u32);
        if let Some(wrapped) = v8::Function::builder(date_local_setter_cb)
            .data(tag.into())
            .length(spec.arity)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            if let Some(n) = v8_str(scope, spec.name) {
                wrapped.set_name(n);
            }
            define_hidden_method(scope, date_proto, spec.name, wrapped.into());
        }
    }
}
