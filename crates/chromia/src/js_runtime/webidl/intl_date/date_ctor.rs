//! Native V8 profile-timezone wrappers for `Date`, `Date.parse`, and
//! `Date.prototype.get{FullYear, Year, Month, Date, Day, Hours, Minutes,
//! Seconds}`.
//!
//! Eliminates host-timezone leaks when scripts construct local dates without
//! an explicit timezone (`new Date("12/29/2026")`, `new Date("7/1/1113")`,
//! `new Date(2026, 11, 29)`, `Date.parse("2026-12-29T00:00:00")`, or `Date()`),
//! preserving exact sub-minute historical LMT offsets (e.g. CreepJS year-1113
//! `decryptLocation`) and full per-isolate / per-realm isolation without ever
//! mutating process-global `TZ`.

use super::date::{
    compute_tz_parts, days_from_civil, format_date_in_profile_tz, valid_date_and_tz,
};
use super::{define_hidden_method, get_realm_orig_fn, profile_tz_locale, PRIV_ORIG_DTF};
use crate::js_runtime::webidl::builder::{
    get_prop, set_private, throw_type_error, to_rust_string, v8_str,
};
use deno_core::v8;

const PRIV_ORIG_DATE_CTOR: &str = "__chromia_orig_date_ctor__";
const PRIV_ORIG_DATE_PARSE: &str = "__chromia_orig_date_parse__";
const PRIV_ORIG_DATE_UTC: &str = "__chromia_orig_date_utc__";
const PRIV_ORIG_DATE_NOW: &str = "__chromia_orig_date_now__";
const PRIV_ORIG_DATE_GET_MS: &str = "__chromia_orig_date_get_ms__";

struct LocalGetterSpec {
    name: &'static str,
    orig_key: &'static str,
}

const LOCAL_GETTERS: &[LocalGetterSpec] = &[
    LocalGetterSpec {
        name: "getFullYear",
        orig_key: "__chromia_orig_date_get_full_year__",
    },
    LocalGetterSpec {
        name: "getYear",
        orig_key: "__chromia_orig_date_get_year__",
    },
    LocalGetterSpec {
        name: "getMonth",
        orig_key: "__chromia_orig_date_get_month__",
    },
    LocalGetterSpec {
        name: "getDate",
        orig_key: "__chromia_orig_date_get_date__",
    },
    LocalGetterSpec {
        name: "getDay",
        orig_key: "__chromia_orig_date_get_day__",
    },
    LocalGetterSpec {
        name: "getHours",
        orig_key: "__chromia_orig_date_get_hours__",
    },
    LocalGetterSpec {
        name: "getMinutes",
        orig_key: "__chromia_orig_date_get_minutes__",
    },
    LocalGetterSpec {
        name: "getSeconds",
        orig_key: "__chromia_orig_date_get_seconds__",
    },
];

/// Returns `true` iff `raw` is a date-only ISO 8601 string (`YYYY`, `YYYY-MM`,
/// `YYYY-MM-DD`, or `±YYYYYY[-MM[-DD]]`), which ECMA-262 §21.4.1.15 parses as
/// **UTC** (never local timezone).
fn is_iso_date_only(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    let expanded = if matches!(bytes[0], b'+' | b'-') {
        i = 1;
        true
    } else {
        false
    };
    let year_digits = if expanded { 6 } else { 4 };
    if i + year_digits > bytes.len() || !bytes[i..i + year_digits].iter().all(u8::is_ascii_digit) {
        return false;
    }
    i += year_digits;
    if i == bytes.len() {
        return true;
    }
    if bytes[i] != b'-'
        || i + 3 > bytes.len()
        || !bytes[i + 1..i + 3].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    i += 3;
    if i == bytes.len() {
        return true;
    }
    bytes[i] == b'-' && i + 3 == bytes.len() && bytes[i + 1..i + 3].iter().all(u8::is_ascii_digit)
}

/// Returns `true` iff `tail` contains an explicit numeric UTC offset (`+HH:MM`,
/// `-HH:MM`, `+HHMM`, or `-HHMM`) with valid `00..=23` hours and `00..=59`
/// minutes (rejecting hyphenated 4-digit years like `"01-Jan-1970"`,
/// `"29-Dec-2026"`, or `"29-12-2026"`).
fn has_explicit_numeric_offset(tail: &str) -> bool {
    let b = tail.as_bytes();
    for i in 0..b.len() {
        if !matches!(b[i], b'+' | b'-') {
            continue;
        }
        if i > 0 && b[i - 1].is_ascii_alphabetic() {
            continue;
        }
        let rem = &b[i + 1..];
        let hhmm_colon = rem.len() >= 5
            && rem[0].is_ascii_digit()
            && rem[1].is_ascii_digit()
            && rem[2] == b':'
            && rem[3].is_ascii_digit()
            && rem[4].is_ascii_digit()
            && (rem.len() == 5 || !rem[5].is_ascii_digit())
            && ((rem[0] - b'0') * 10 + (rem[1] - b'0') <= 23)
            && ((rem[3] - b'0') * 10 + (rem[4] - b'0') <= 59);
        let hhmm_plain = rem.len() >= 4
            && rem[0].is_ascii_digit()
            && rem[1].is_ascii_digit()
            && rem[2].is_ascii_digit()
            && rem[3].is_ascii_digit()
            && (rem.len() == 4 || !rem[4].is_ascii_digit())
            && ((rem[0] - b'0') * 10 + (rem[1] - b'0') <= 23)
            && ((rem[2] - b'0') * 10 + (rem[3] - b'0') <= 59)
            && (i == 0 || b[i - 1].is_ascii_whitespace() || b[..i].contains(&b':'));
        if hhmm_colon || hhmm_plain {
            return true;
        }
    }
    false
}

/// Returns `true` iff `raw` is a date/time string whose JS `Date.parse()`
/// interpretation depends on the local timezone (i.e. NOT ISO date-only UTC
/// and carrying NO explicit timezone specifier).
pub(super) fn is_local_date_string(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || is_iso_date_only(s) {
        return false;
    }
    // Check explicit ISO/RFC UTC `Z` suffix (`...Z` or `... z`).
    let bytes = s.as_bytes();
    if matches!(bytes.last(), Some(b'Z' | b'z'))
        && bytes.len() >= 2
        && !bytes[bytes.len() - 2].is_ascii_alphabetic()
    {
        return false;
    }
    // Check explicit timezone tokens (`GMT`, `UTC`, `UT`, `EST`, `EDT`, `CST`,
    // `CDT`, `MST`, `MDT`, `PST`, `PDT`) bounded by non-letters.
    for token in s.split(|c: char| !c.is_ascii_alphabetic()) {
        if token.is_empty() {
            continue;
        }
        if token.eq_ignore_ascii_case("GMT")
            || token.eq_ignore_ascii_case("UTC")
            || token.eq_ignore_ascii_case("UT")
            || token.eq_ignore_ascii_case("EST")
            || token.eq_ignore_ascii_case("EDT")
            || token.eq_ignore_ascii_case("CST")
            || token.eq_ignore_ascii_case("CDT")
            || token.eq_ignore_ascii_case("MST")
            || token.eq_ignore_ascii_case("MDT")
            || token.eq_ignore_ascii_case("PST")
            || token.eq_ignore_ascii_case("PDT")
        {
            return false;
        }
    }
    // Check explicit numeric offset (`±HH:MM` / `±HHMM`) after the date part.
    if let Some(split_pos) = s.find(['T', 't', ' ']) {
        if has_explicit_numeric_offset(&s[split_pos + 1..]) {
            return false;
        }
    }
    true
}

fn call_orig_date_i64(
    scope: &mut v8::PinScope,
    date: v8::Local<v8::Date>,
    priv_key: &str,
) -> Option<i64> {
    let f = get_realm_orig_fn(scope, priv_key)?;
    let v = f.call(scope, date.into(), &[])?;
    let n = v.number_value(scope)?;
    if !n.is_finite() {
        return None;
    }
    Some(n as i64)
}

/// Recover the exact wall-clock `(Y, M, D, h, m, s, ms)` UTC milliseconds that
/// V8's host-TZ parser encoded into `t_host` by querying cached pristine
/// host-local `Date.prototype.get*` methods (immune to host historical LMT or
/// DST quirks).
fn extract_host_wall_utc_ms(scope: &mut v8::PinScope, t_host: f64) -> Option<f64> {
    let d = v8::Date::new(scope, t_host)?;
    let year = call_orig_date_i64(scope, d, LOCAL_GETTERS[0].orig_key)?;
    let month0 = call_orig_date_i64(scope, d, LOCAL_GETTERS[2].orig_key)?;
    let day = call_orig_date_i64(scope, d, LOCAL_GETTERS[3].orig_key)?;
    let hour = call_orig_date_i64(scope, d, LOCAL_GETTERS[5].orig_key)?;
    let minute = call_orig_date_i64(scope, d, LOCAL_GETTERS[6].orig_key)?;
    let second = call_orig_date_i64(scope, d, LOCAL_GETTERS[7].orig_key)?;
    let millis = call_orig_date_i64(scope, d, PRIV_ORIG_DATE_GET_MS)?;

    let days = days_from_civil(year, (month0 + 1) as u32, day as u32);
    let total_ms = days * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1_000 + millis;
    Some(total_ms as f64)
}

fn profile_offset_ms_at(
    scope: &mut v8::PinScope,
    orig_dtf: v8::Local<v8::Function>,
    epoch_ms: f64,
    tz: &str,
) -> Option<f64> {
    let d = v8::Date::new(scope, epoch_ms)?;
    let parts = compute_tz_parts(scope, orig_dtf, d, tz)?;
    Some(parts.offset_ms_exact(epoch_ms))
}

/// Convert a local wall-clock timestamp `wall_utc_ms` (expressed as UTC ms)
/// into the exact epoch timestamp in `tz` via fixed-point iteration
/// (preserving sub-minute historical LMT offsets and Chrome-148-exact DST
/// spring-forward / fall-back transitions).
pub(super) fn wall_utc_to_profile_epoch_ms(
    scope: &mut v8::PinScope,
    wall_utc_ms: f64,
    tz: &str,
) -> Option<f64> {
    const MAX_DATE_MS: f64 = 8_640_000_000_000_000.0;
    if !wall_utc_ms.is_finite() {
        return None;
    }
    let orig_dtf = get_realm_orig_fn(scope, PRIV_ORIG_DTF)?;
    let off1 = profile_offset_ms_at(scope, orig_dtf, wall_utc_ms, tz)?;
    let t1 = wall_utc_ms + off1;
    if t1.abs() > MAX_DATE_MS {
        return Some(f64::NAN);
    }
    let off2 = profile_offset_ms_at(scope, orig_dtf, t1, tz)?;
    if off2 == off1 {
        return Some(t1);
    }
    let t2 = wall_utc_ms + off2;
    if t2.abs() > MAX_DATE_MS {
        return Some(f64::NAN);
    }
    let off3 = profile_offset_ms_at(scope, orig_dtf, t2, tz)?;
    if off3 == off2 {
        return Some(t2);
    }
    // Nonexistent wall time in a spring-forward DST gap (`off2` and `off3`
    // oscillate across the transition): Chrome/V8 resolves using the
    // pre-transition offset (`max(off2, off3)` in JS `UTC - local` sign),
    // advancing past the skipped hour.
    Some(wall_utc_ms + off2.max(off3))
}

fn parse_str_in_profile_tz(
    scope: &mut v8::PinScope,
    str_val: v8::Local<v8::Value>,
    raw_str: &str,
    tz: &str,
) -> Option<f64> {
    let orig_parse = get_realm_orig_fn(scope, PRIV_ORIG_DATE_PARSE)?;
    let orig_ctor = get_realm_orig_fn(scope, PRIV_ORIG_DATE_CTOR)?;
    let parsed_val = orig_parse.call(scope, orig_ctor.into(), &[str_val])?;
    let t_host = parsed_val.number_value(scope)?;
    if !t_host.is_finite() || tz.is_empty() || !is_local_date_string(raw_str) {
        return Some(t_host);
    }
    let Some(wall_utc_ms) = extract_host_wall_utc_ms(scope, t_host) else {
        return Some(t_host);
    };
    Some(wall_utc_to_profile_epoch_ms(scope, wall_utc_ms, tz).unwrap_or(t_host))
}

fn date_parse_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(orig_parse) = get_realm_orig_fn(scope, PRIV_ORIG_DATE_PARSE) else {
        return;
    };
    let Some(orig_ctor) = get_realm_orig_fn(scope, PRIV_ORIG_DATE_CTOR) else {
        return;
    };
    if args.length() < 1 {
        if let Some(v) = orig_parse.call(scope, orig_ctor.into(), &[]) {
            rv.set(v);
        }
        return;
    }
    let (tz, _) = profile_tz_locale(scope);
    if tz.is_empty() {
        if let Some(v) = orig_parse.call(scope, orig_ctor.into(), &[args.get(0)]) {
            rv.set(v);
        }
        return;
    }
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(s_v8) = v8_str(scope, &s) else {
        return;
    };
    if let Some(ms) = parse_str_in_profile_tz(scope, s_v8.into(), &s, &tz) {
        rv.set_double(ms);
    }
}

/// ECMA-262 §7.1.1 `ToPrimitive(input, "default")` for objects, evaluated once
/// and propagating any thrown exception immediately via `None`.
fn to_primitive_default<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return Some(val);
    };
    let sym_to_prim = v8::Symbol::get_to_primitive(scope);
    let exotic = obj.get(scope, sym_to_prim.into())?;
    if !exotic.is_null_or_undefined() {
        let Ok(exotic_fn) = v8::Local::<v8::Function>::try_from(exotic) else {
            throw_type_error(scope, "Symbol.toPrimitive is not a function");
            return None;
        };
        let hint = v8_str(scope, "default")?;
        let res = exotic_fn.call(scope, obj.into(), &[hint.into()])?;
        if res.is_object() {
            throw_type_error(scope, "Cannot convert object to primitive value");
            return None;
        }
        return Some(res);
    }
    for method in ["valueOf", "toString"] {
        let mkey = v8_str(scope, method)?;
        let mval = obj.get(scope, mkey.into())?;
        if let Ok(mfn) = v8::Local::<v8::Function>::try_from(mval) {
            let res = mfn.call(scope, obj.into(), &[])?;
            if !res.is_object() {
                return Some(res);
            }
        }
    }
    throw_type_error(scope, "Cannot convert object to primitive value");
    None
}

fn finish_date_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    orig_ctor: v8::Local<'s, v8::Function>,
    inst: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Value> {
    if let Some(this_proto) = args.this().get_prototype(scope) {
        if let Some(orig_proto) = get_prop(scope, orig_ctor.into(), "prototype") {
            if !this_proto.strict_equals(orig_proto) {
                let _ = inst.set_prototype(scope, this_proto);
            }
        }
    }
    inst.into()
}

fn date_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(orig_ctor) = get_realm_orig_fn(scope, PRIV_ORIG_DATE_CTOR) else {
        return;
    };
    let (tz, _) = profile_tz_locale(scope);

    // Calling `Date()` without `new` returns the current time formatted as a
    // string in the active profile timezone (ECMA-262 §21.4.2.1).
    if !args.is_construct_call() {
        if !tz.is_empty() {
            if let Some(orig_now) = get_realm_orig_fn(scope, PRIV_ORIG_DATE_NOW) {
                if let Some(now_ms) = orig_now
                    .call(scope, orig_ctor.into(), &[])
                    .and_then(|v| v.number_value(scope))
                {
                    if let Some(d) = v8::Date::new(scope, now_ms) {
                        if let Some(formatted) = format_date_in_profile_tz(scope, d, now_ms, &tz) {
                            if let Some(s) = v8_str(scope, &formatted) {
                                rv.set(s.into());
                                return;
                            }
                        }
                    }
                }
            }
        }
        if let Some(res) = orig_ctor.call(scope, args.this().into(), &[]) {
            rv.set(res);
        }
        return;
    }

    let argc = args.length();
    if argc == 0 || tz.is_empty() {
        let n = argc.clamp(0, 7);
        let mut argv = Vec::with_capacity(n as usize);
        for i in 0..n {
            argv.push(args.get(i));
        }
        if let Some(inst) = orig_ctor.new_instance(scope, &argv) {
            let out = finish_date_instance(scope, &args, orig_ctor, inst);
            rv.set(out);
        }
        return;
    }

    if argc == 1 {
        let arg0 = args.get(0);
        if arg0.is_date() {
            if let Some(inst) = orig_ctor.new_instance(scope, &[arg0]) {
                let out = finish_date_instance(scope, &args, orig_ctor, inst);
                rv.set(out);
            }
            return;
        }
        let Some(prim) = to_primitive_default(scope, arg0) else {
            return;
        };
        if let Ok(s_local) = v8::Local::<v8::String>::try_from(prim) {
            let raw = s_local.to_rust_string_lossy(scope);
            if is_local_date_string(&raw) {
                if let Some(ms) = parse_str_in_profile_tz(scope, s_local.into(), &raw, &tz) {
                    if let Some(d) = v8::Date::new(scope, ms) {
                        let out = finish_date_instance(scope, &args, orig_ctor, d.into());
                        rv.set(out);
                    }
                    return;
                }
            }
        }
        if let Some(inst) = orig_ctor.new_instance(scope, &[prim]) {
            let out = finish_date_instance(scope, &args, orig_ctor, inst);
            rv.set(out);
        }
        return;
    }

    // Multi-argument `new Date(year, monthIndex, ...)`: coerce every argument
    // to `Number` once so neither `Date.UTC` nor any fallback `orig_ctor` call
    // double-evaluates `{ valueOf() }` arguments.
    let n = argc.clamp(0, 7);
    let mut num_argv = Vec::with_capacity(n as usize);
    for i in 0..n {
        let Some(num) = args.get(i).to_number(scope) else {
            return;
        };
        num_argv.push(num.into());
    }
    let Some(orig_utc) = get_realm_orig_fn(scope, PRIV_ORIG_DATE_UTC) else {
        return;
    };
    let Some(utc_val) = orig_utc.call(scope, orig_ctor.into(), &num_argv) else {
        return;
    };
    let wall_utc_ms = utc_val.number_value(scope).unwrap_or(f64::NAN);
    let epoch_ms = if wall_utc_ms.is_finite() {
        if let Some(ep) = wall_utc_to_profile_epoch_ms(scope, wall_utc_ms, &tz) {
            ep
        } else if let Some(inst) = orig_ctor.new_instance(scope, &num_argv) {
            let out = finish_date_instance(scope, &args, orig_ctor, inst);
            rv.set(out);
            return;
        } else {
            return;
        }
    } else {
        f64::NAN
    };
    if let Some(d) = v8::Date::new(scope, epoch_ms) {
        let out = finish_date_instance(scope, &args, orig_ctor, d.into());
        rv.set(out);
    }
}

fn date_local_getter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(idx) = args.data().uint32_value(scope).map(|v| v as usize) else {
        return;
    };
    let Some(spec) = LOCAL_GETTERS.get(idx) else {
        return;
    };
    let Some((date, _ms, tz)) = valid_date_and_tz(scope, args.this()) else {
        if let Some(orig) = get_realm_orig_fn(scope, spec.orig_key) {
            if let Some(res) = orig.call(scope, args.this().into(), &[]) {
                rv.set(res);
            }
        }
        return;
    };
    if let Some(orig_dtf) = get_realm_orig_fn(scope, PRIV_ORIG_DTF) {
        if let Some(p) = compute_tz_parts(scope, orig_dtf, date, &tz) {
            let val_opt: Option<f64> = match idx {
                0 => Some(p.year_num as f64),
                1 => Some((p.year_num - 1900) as f64),
                2 => Some((p.month_num as i64 - 1) as f64),
                3 => Some(p.day_num as f64),
                4 => p.weekday_num().map(f64::from),
                5 => Some(p.hour_num as f64),
                6 => Some(p.minute_num as f64),
                7 => Some(p.second_num as f64),
                _ => None,
            };
            if let Some(n) = val_opt {
                rv.set_double(n);
                return;
            }
        }
    }
    if let Some(orig) = get_realm_orig_fn(scope, spec.orig_key) {
        if let Some(res) = orig.call(scope, args.this().into(), &[]) {
            rv.set(res);
        }
    }
}

/// Cache pristine realm-local `Date`, `Date.{parse,UTC,now}`, and
/// `Date.prototype.get*` built-ins in `v8::Private` on `globalThis` and
/// install Chrome-148-exact profile-timezone wrappers.
pub(super) fn install_in_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(orig_ctor) =
        get_prop(scope, global, "Date").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let Some(orig_proto) = get_prop(scope, orig_ctor.into(), "prototype")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(orig_parse) = get_prop(scope, orig_ctor.into(), "parse")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let Some(orig_utc) = get_prop(scope, orig_ctor.into(), "UTC")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let Some(orig_now) = get_prop(scope, orig_ctor.into(), "now")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };

    set_private(scope, global, PRIV_ORIG_DATE_CTOR, orig_ctor.into());
    set_private(scope, global, PRIV_ORIG_DATE_PARSE, orig_parse.into());
    set_private(scope, global, PRIV_ORIG_DATE_UTC, orig_utc.into());
    set_private(scope, global, PRIV_ORIG_DATE_NOW, orig_now.into());
    if let Some(orig_ms) = get_prop(scope, orig_proto, "getMilliseconds")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        set_private(scope, global, PRIV_ORIG_DATE_GET_MS, orig_ms.into());
    }

    // Wrap local component getters (`getFullYear`, `getYear`, `getMonth`,
    // `getDate`, `getDay`, `getHours`, `getMinutes`, `getSeconds`).
    for (idx, spec) in LOCAL_GETTERS.iter().enumerate() {
        let Some(orig_fn) = get_prop(scope, orig_proto, spec.name)
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        else {
            continue;
        };
        set_private(scope, global, spec.orig_key, orig_fn.into());
        let tag = v8::Integer::new_from_unsigned(scope, idx as u32);
        if let Some(wrapped) = v8::Function::builder(date_local_getter_cb)
            .data(tag.into())
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            if let Some(n) = v8_str(scope, spec.name) {
                wrapped.set_name(n);
            }
            define_hidden_method(scope, orig_proto, spec.name, wrapped.into());
        }
    }

    // Build Chrome-148-exact native `Date` constructor (`length = 7`,
    // `prototype` non-writable/non-enumerable/non-configurable, own statics
    // `now`, `parse`, `UTC`).
    let Some(patched_date) = v8::Function::builder(date_ctor_cb)
        .length(7)
        .constructor_behavior(v8::ConstructorBehavior::Allow)
        .build(scope)
    else {
        return;
    };
    if let Some(n) = v8_str(scope, "Date") {
        patched_date.set_name(n);
    }
    if let Some(pk) = v8_str(scope, "prototype") {
        let _ = patched_date.define_own_property(
            scope,
            pk.into(),
            orig_proto.into(),
            v8::PropertyAttribute::READ_ONLY
                | v8::PropertyAttribute::DONT_ENUM
                | v8::PropertyAttribute::DONT_DELETE,
        );
    }
    define_hidden_method(scope, orig_proto, "constructor", patched_date.into());
    define_hidden_method(scope, patched_date.into(), "now", orig_now.into());
    define_hidden_method(scope, patched_date.into(), "UTC", orig_utc.into());
    if let Some(parse_fn) = v8::Function::builder(date_parse_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        if let Some(n) = v8_str(scope, "parse") {
            parse_fn.set_name(n);
        }
        define_hidden_method(scope, patched_date.into(), "parse", parse_fn.into());
    }
    define_hidden_method(scope, global, "Date", patched_date.into());
}
