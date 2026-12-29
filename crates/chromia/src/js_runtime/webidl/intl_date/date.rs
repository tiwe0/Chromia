//! Native V8 wrappers for `Date.prototype.{getTimezoneOffset, toString,
//! toDateString, toTimeString, toLocaleString, toLocaleDateString,
//! toLocaleTimeString}`.
//!
//! Uses realm-local pristine `Intl.DateTimeFormat` and `Date.prototype.*`
//! built-ins cached in `v8::Private` slots on `globalThis` (zero JS closures,
//! zero `v8::Global` cycles, zero own `toString` property leaks, cross-realm
//! `v8::Date` internal-slot validation, DST-aware offset computation, and
//! Chrome-148-exact formatting).

use super::{
    define_hidden_method, get_realm_orig_fn, is_valid_iana_tz, is_valid_locale,
    prepare_options_with_tz, profile_tz_locale, PRIV_ORIG_DTF,
};
use crate::js_runtime::webidl::builder::{get_private, get_prop, set_private, v8_str};
use deno_core::v8;

const PRIV_ORIG_DTF_FTP: &str = "__chromia_orig_dtf_format_to_parts__";
const PRIV_CACHED_PARTS_TZ: &str = "__chromia_cached_parts_tz__";
const PRIV_CACHED_PARTS_DTF: &str = "__chromia_cached_parts_dtf__";
const PRIV_CACHED_LONG_TZ: &str = "__chromia_cached_long_tz__";
const PRIV_CACHED_LONG_DTF: &str = "__chromia_cached_long_dtf__";
const PRIV_ORIG_GET_TZ_OFF: &str = "__chromia_orig_date_get_tz_off__";
const PRIV_ORIG_TO_STRING: &str = "__chromia_orig_date_to_string__";
const PRIV_ORIG_TO_DATE_STRING: &str = "__chromia_orig_date_to_date_string__";
const PRIV_ORIG_TO_TIME_STRING: &str = "__chromia_orig_date_to_time_string__";
const PRIV_ORIG_TO_LOCALE_STRING: &str = "__chromia_orig_date_to_locale_string__";
const PRIV_ORIG_TO_LOCALE_DATE_STRING: &str = "__chromia_orig_date_to_locale_date_string__";
const PRIV_ORIG_TO_LOCALE_TIME_STRING: &str = "__chromia_orig_date_to_locale_time_string__";

const LOCALE_ORIG_KEYS: &[&str] = &[
    PRIV_ORIG_TO_LOCALE_STRING,
    PRIV_ORIG_TO_LOCALE_DATE_STRING,
    PRIV_ORIG_TO_LOCALE_TIME_STRING,
];

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01 UTC.
pub(super) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

fn month_short_to_num(s: &str) -> Option<u32> {
    match s {
        "Jan" => Some(1),
        "Feb" => Some(2),
        "Mar" => Some(3),
        "Apr" => Some(4),
        "May" => Some(5),
        "Jun" => Some(6),
        "Jul" => Some(7),
        "Aug" => Some(8),
        "Sep" => Some(9),
        "Oct" => Some(10),
        "Nov" => Some(11),
        "Dec" => Some(12),
        _ => None,
    }
}

pub(super) struct TzDateParts {
    pub(super) weekday: String,
    pub(super) month: String,
    pub(super) month_num: u32,
    pub(super) day: String,
    pub(super) day_num: u32,
    pub(super) year_num: i64,
    pub(super) year_str: String,
    pub(super) hour: String,
    pub(super) hour_num: i64,
    pub(super) minute: String,
    pub(super) minute_num: i64,
    pub(super) second: String,
    pub(super) second_num: i64,
}

impl TzDateParts {
    pub(super) fn offset_ms_exact(&self, date_ms: f64) -> f64 {
        let wall_sec = days_from_civil(self.year_num, self.month_num, self.day_num) * 86_400
            + self.hour_num * 3_600
            + self.minute_num * 60
            + self.second_num;
        let epoch_sec = (date_ms / 1_000.0).floor() as i64;
        ((epoch_sec - wall_sec) * 1_000) as f64
    }

    pub(super) fn offset_minutes(&self, date_ms: f64) -> f64 {
        let diff = (self.offset_ms_exact(date_ms) / 60_000.0).round();
        if diff == 0.0 {
            0.0
        } else {
            diff
        }
    }

    pub(super) fn weekday_num(&self) -> Option<i32> {
        match self.weekday.as_str() {
            "Sun" => Some(0),
            "Mon" => Some(1),
            "Tue" => Some(2),
            "Wed" => Some(3),
            "Thu" => Some(4),
            "Fri" => Some(5),
            "Sat" => Some(6),
            _ => None,
        }
    }
}

fn set_str_prop(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: &str) {
    if let (Some(ks), Some(vs)) = (v8_str(scope, k), v8_str(scope, v)) {
        let _ = obj.create_data_property(scope, ks.into(), vs.into());
    }
}

/// Return a cached realm-local `Intl.DateTimeFormat("en-US", ...)` instance for
/// `tz`, creating and caching it in `v8::Private` slots on `globalThis` on
/// first use or whenever `tz` changes (zero `v8::Global`, zero page-visible
/// state, and null-prototype options immune to `Object.prototype` pollution).
fn get_or_create_cached_dtf<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    orig_dtf: v8::Local<'_, v8::Function>,
    tz: &str,
    tz_slot: &str,
    dtf_slot: &str,
    long_name_only: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let (Some(cached_tz_v), Some(cached_dtf_v)) = (
        get_private(scope, global, tz_slot),
        get_private(scope, global, dtf_slot),
    ) {
        if let (Ok(cached_tz_s), Ok(cached_dtf)) = (
            v8::Local::<v8::String>::try_from(cached_tz_v),
            v8::Local::<v8::Object>::try_from(cached_dtf_v),
        ) {
            if cached_tz_s.to_rust_string_lossy(scope) == tz {
                return Some(cached_dtf);
            }
        }
    }

    let fmt_obj = {
        v8::tc_scope!(let tc, scope);
        let loc = v8_str(tc, "en-US")?;
        let null_proto: v8::Local<v8::Value> = v8::null(tc).into();
        let opts = v8::Object::with_prototype_and_properties(tc, null_proto, &[], &[]);
        set_str_prop(tc, opts, "timeZone", tz);
        if long_name_only {
            set_str_prop(tc, opts, "timeZoneName", "long");
        } else {
            set_str_prop(tc, opts, "era", "short");
            set_str_prop(tc, opts, "weekday", "short");
            set_str_prop(tc, opts, "month", "short");
            set_str_prop(tc, opts, "day", "2-digit");
            set_str_prop(tc, opts, "year", "numeric");
            set_str_prop(tc, opts, "hour", "2-digit");
            set_str_prop(tc, opts, "minute", "2-digit");
            set_str_prop(tc, opts, "second", "2-digit");
            set_str_prop(tc, opts, "hourCycle", "h23");
        }
        let inst = orig_dtf.new_instance(tc, &[loc.into(), opts.into()])?;
        if tc.has_caught() {
            return None;
        }
        inst
    };
    if let Some(tz_s) = v8_str(scope, tz) {
        set_private(scope, global, tz_slot, tz_s.into());
        set_private(scope, global, dtf_slot, fmt_obj.into());
    }
    Some(fmt_obj)
}

fn extract_format_parts_from_dtf(
    scope: &mut v8::PinScope,
    fmt_obj: v8::Local<v8::Object>,
    date: v8::Local<v8::Date>,
) -> Option<Vec<(String, String)>> {
    let cached_ftp = get_realm_orig_fn(scope, PRIV_ORIG_DTF_FTP);
    v8::tc_scope!(let tc, scope);
    let ftp_fn = match cached_ftp {
        Some(f) => f,
        None => {
            let ftp_val = get_prop(tc, fmt_obj, "formatToParts")?;
            v8::Local::<v8::Function>::try_from(ftp_val).ok()?
        }
    };
    let arr_val = ftp_fn.call(tc, fmt_obj.into(), &[date.into()])?;
    let arr = v8::Local::<v8::Array>::try_from(arr_val).ok()?;
    let len = arr.length();
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let Some(item_val) = arr.get_index(tc, i) else {
            continue;
        };
        let Ok(item) = v8::Local::<v8::Object>::try_from(item_val) else {
            continue;
        };
        let t = get_prop(tc, item, "type")
            .and_then(|v| v.to_string(tc))
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_default();
        if t == "literal" {
            continue;
        }
        let v = get_prop(tc, item, "value")
            .and_then(|v| v.to_string(tc))
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_default();
        out.push((t, v));
    }
    if tc.has_caught() {
        return None;
    }
    Some(out)
}

pub(super) fn compute_tz_parts(
    scope: &mut v8::PinScope,
    orig_dtf: v8::Local<v8::Function>,
    date: v8::Local<v8::Date>,
    tz: &str,
) -> Option<TzDateParts> {
    let fmt_obj = get_or_create_cached_dtf(
        scope,
        orig_dtf,
        tz,
        PRIV_CACHED_PARTS_TZ,
        PRIV_CACHED_PARTS_DTF,
        false,
    )?;
    let parts = extract_format_parts_from_dtf(scope, fmt_obj, date)?;
    let find = |k: &str| {
        parts
            .iter()
            .find(|(t, _)| t == k)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
    };
    if find("era") != "AD" {
        return None;
    }
    let weekday = find("weekday").to_string();
    let month = find("month").to_string();
    let month_num = month_short_to_num(&month)?;
    let day = find("day").to_string();
    let day_num = day.parse::<u32>().ok()?;
    let year_num = find("year").parse::<i64>().ok()?;
    let year_str = if (0..=9999).contains(&year_num) {
        format!("{year_num:04}")
    } else {
        year_num.to_string()
    };
    let raw_hour = find("hour");
    let hour = if raw_hour == "24" {
        "00".to_string()
    } else {
        raw_hour.to_string()
    };
    let hour_num = hour.parse::<i64>().ok()?;
    let minute = find("minute").to_string();
    let minute_num = minute.parse::<i64>().ok()?;
    let second = find("second").to_string();
    let second_num = second.parse::<i64>().ok()?;

    Some(TzDateParts {
        weekday,
        month,
        month_num,
        day,
        day_num,
        year_num,
        year_str,
        hour,
        hour_num,
        minute,
        minute_num,
        second,
        second_num,
    })
}

fn compute_tz_long_name(
    scope: &mut v8::PinScope,
    orig_dtf: v8::Local<v8::Function>,
    date: v8::Local<v8::Date>,
    tz: &str,
) -> String {
    let Some(fmt_obj) = get_or_create_cached_dtf(
        scope,
        orig_dtf,
        tz,
        PRIV_CACHED_LONG_TZ,
        PRIV_CACHED_LONG_DTF,
        true,
    ) else {
        return String::new();
    };
    let Some(parts) = extract_format_parts_from_dtf(scope, fmt_obj, date) else {
        return String::new();
    };
    parts
        .into_iter()
        .find(|(t, _)| t == "timeZoneName")
        .map(|(_, v)| v)
        .unwrap_or_default()
}

fn format_gmt_offset(off_min: f64) -> String {
    let sign = if off_min <= 0.0 { '+' } else { '-' };
    let abs = off_min.abs().round() as u64;
    let hh = abs / 60;
    let mm = abs % 60;
    format!("GMT{sign}{hh:02}{mm:02}")
}

fn forward_orig<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    priv_key: &str,
    max_args: i32,
) {
    let Some(orig_fn) = get_realm_orig_fn(scope, priv_key) else {
        return;
    };
    let argc = args.length().clamp(0, max_args);
    let mut fwd = Vec::with_capacity(argc as usize);
    for i in 0..argc {
        fwd.push(args.get(i));
    }
    if let Some(res) = orig_fn.call(scope, args.this().into(), &fwd) {
        rv.set(res);
    }
}

pub(super) fn valid_date_and_tz<'s>(
    scope: &v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Date>, f64, String)> {
    let date = v8::Local::<v8::Date>::try_from(this).ok()?;
    let ms = date.value_of();
    if !ms.is_finite() {
        return None;
    }
    let (tz, _) = profile_tz_locale(scope);
    if tz.is_empty() {
        return None;
    }
    Some((date, ms, tz))
}

fn date_get_timezone_offset_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((date, ms, tz)) = valid_date_and_tz(scope, args.this()) else {
        forward_orig(scope, &args, rv, PRIV_ORIG_GET_TZ_OFF, 0);
        return;
    };
    let Some(orig_dtf) = get_realm_orig_fn(scope, PRIV_ORIG_DTF) else {
        forward_orig(scope, &args, rv, PRIV_ORIG_GET_TZ_OFF, 0);
        return;
    };
    if let Some(parts) = compute_tz_parts(scope, orig_dtf, date, &tz) {
        rv.set_double(parts.offset_minutes(ms));
    } else {
        forward_orig(scope, &args, rv, PRIV_ORIG_GET_TZ_OFF, 0);
    }
}

pub(super) fn format_date_in_profile_tz(
    scope: &mut v8::PinScope,
    date: v8::Local<v8::Date>,
    ms: f64,
    tz: &str,
) -> Option<String> {
    let orig_dtf = get_realm_orig_fn(scope, PRIV_ORIG_DTF)?;
    let p = compute_tz_parts(scope, orig_dtf, date, tz)?;
    let off_str = format_gmt_offset(p.offset_minutes(ms));
    let long_name = compute_tz_long_name(scope, orig_dtf, date, tz);
    Some(if long_name.is_empty() {
        format!(
            "{} {} {} {} {}:{}:{} {}",
            p.weekday, p.month, p.day, p.year_str, p.hour, p.minute, p.second, off_str
        )
    } else {
        format!(
            "{} {} {} {} {}:{}:{} {} ({})",
            p.weekday, p.month, p.day, p.year_str, p.hour, p.minute, p.second, off_str, long_name
        )
    })
}

fn date_to_string_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((date, ms, tz)) = valid_date_and_tz(scope, args.this()) else {
        forward_orig(scope, &args, rv, PRIV_ORIG_TO_STRING, 0);
        return;
    };
    let Some(formatted) = format_date_in_profile_tz(scope, date, ms, &tz) else {
        forward_orig(scope, &args, rv, PRIV_ORIG_TO_STRING, 0);
        return;
    };
    if let Some(s) = v8_str(scope, &formatted) {
        rv.set(s.into());
    }
}

fn date_to_date_string_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((date, _ms, tz)) = valid_date_and_tz(scope, args.this()) else {
        forward_orig(scope, &args, rv, PRIV_ORIG_TO_DATE_STRING, 0);
        return;
    };
    let Some(orig_dtf) = get_realm_orig_fn(scope, PRIV_ORIG_DTF) else {
        forward_orig(scope, &args, rv, PRIV_ORIG_TO_DATE_STRING, 0);
        return;
    };
    let Some(p) = compute_tz_parts(scope, orig_dtf, date, &tz) else {
        forward_orig(scope, &args, rv, PRIV_ORIG_TO_DATE_STRING, 0);
        return;
    };
    let formatted = format!("{} {} {} {}", p.weekday, p.month, p.day, p.year_str);
    if let Some(s) = v8_str(scope, &formatted) {
        rv.set(s.into());
    }
}

fn date_to_time_string_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((date, ms, tz)) = valid_date_and_tz(scope, args.this()) else {
        forward_orig(scope, &args, rv, PRIV_ORIG_TO_TIME_STRING, 0);
        return;
    };
    let Some(orig_dtf) = get_realm_orig_fn(scope, PRIV_ORIG_DTF) else {
        forward_orig(scope, &args, rv, PRIV_ORIG_TO_TIME_STRING, 0);
        return;
    };
    let Some(p) = compute_tz_parts(scope, orig_dtf, date, &tz) else {
        forward_orig(scope, &args, rv, PRIV_ORIG_TO_TIME_STRING, 0);
        return;
    };
    let off_str = format_gmt_offset(p.offset_minutes(ms));
    let long_name = compute_tz_long_name(scope, orig_dtf, date, &tz);
    let formatted = if long_name.is_empty() {
        format!("{}:{}:{} {}", p.hour, p.minute, p.second, off_str)
    } else {
        format!(
            "{}:{}:{} {} ({})",
            p.hour, p.minute, p.second, off_str, long_name
        )
    };
    if let Some(s) = v8_str(scope, &formatted) {
        rv.set(s.into());
    }
}

fn date_to_locale_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(idx) = args.data().uint32_value(scope).map(|v| v as usize) else {
        return;
    };
    let Some(&priv_key) = LOCALE_ORIG_KEYS.get(idx) else {
        return;
    };
    let Ok(date) = v8::Local::<v8::Date>::try_from(args.this()) else {
        forward_orig(scope, &args, rv, priv_key, 2);
        return;
    };
    if !date.value_of().is_finite() {
        forward_orig(scope, &args, rv, priv_key, 2);
        return;
    }
    let (profile_tz, profile_locale) = profile_tz_locale(scope);
    if profile_tz.is_empty() && profile_locale.is_empty() {
        forward_orig(scope, &args, rv, priv_key, 2);
        return;
    }
    let Some(orig_fn) = get_realm_orig_fn(scope, priv_key) else {
        return;
    };

    let raw_locales = args.get(0);
    let raw_options = args.get(1);
    let explicit_locale = !raw_locales.is_undefined();
    let eff_locales: v8::Local<v8::Value> = if explicit_locale {
        raw_locales
    } else if !profile_locale.is_empty() {
        let Some(s) = v8_str(scope, &profile_locale) else {
            return;
        };
        s.into()
    } else {
        raw_locales
    };
    let Ok(prepared) = prepare_options_with_tz(scope, raw_options, &profile_tz) else {
        return;
    };

    let injected_any = prepared.injected_tz || (!explicit_locale && !profile_locale.is_empty());
    if !injected_any {
        if let Some(res) = orig_fn.call(scope, date.into(), &[eff_locales, prepared.value]) {
            rv.set(res);
        }
        return;
    }

    let attempt = {
        v8::tc_scope!(let tc, scope);
        let res = orig_fn.call(tc, date.into(), &[eff_locales, prepared.value]);
        if tc.has_caught() {
            Err(tc.exception())
        } else {
            Ok(res)
        }
    };
    match attempt {
        Ok(Some(v)) => rv.set(v),
        Ok(None) => {}
        Err(err) => {
            let orig_dtf = get_realm_orig_fn(scope, PRIV_ORIG_DTF);
            let bad_profile_tz = prepared.injected_tz
                && orig_dtf
                    .as_ref()
                    .is_some_and(|dtf| !is_valid_iana_tz(scope, *dtf, &profile_tz));
            let bad_profile_loc = !explicit_locale
                && !profile_locale.is_empty()
                && orig_dtf
                    .as_ref()
                    .is_some_and(|dtf| !is_valid_locale(scope, *dtf, &profile_locale));
            if bad_profile_tz || bad_profile_loc {
                let fb_loc = if bad_profile_loc {
                    v8::undefined(scope).into()
                } else {
                    eff_locales
                };
                let fb_opt = if bad_profile_tz {
                    raw_options
                } else {
                    prepared.value
                };
                let retry = {
                    v8::tc_scope!(let tc, scope);
                    let res = orig_fn.call(tc, date.into(), &[fb_loc, fb_opt]);
                    if tc.has_caught() {
                        None
                    } else {
                        res
                    }
                };
                if let Some(v) = retry {
                    rv.set(v);
                    return;
                }
            }
            if let Some(e) = err {
                scope.throw_exception(e);
            }
        }
    }
}

fn wrap_date_method(
    scope: &mut v8::PinScope,
    global: v8::Local<v8::Object>,
    date_proto: v8::Local<v8::Object>,
    name: &str,
    priv_key: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
    data: Option<u32>,
) {
    let Some(orig_val) = get_prop(scope, date_proto, name) else {
        return;
    };
    let Ok(orig_fn) = v8::Local::<v8::Function>::try_from(orig_val) else {
        return;
    };
    set_private(scope, global, priv_key, orig_fn.into());

    let mut builder = v8::Function::builder(cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw);
    if let Some(tag) = data {
        let tag_v = v8::Integer::new_from_unsigned(scope, tag);
        builder = builder.data(tag_v.into());
    }
    let Some(wrapped) = builder.build(scope) else {
        return;
    };
    if let Some(n) = v8_str(scope, name) {
        wrapped.set_name(n);
    }
    define_hidden_method(scope, date_proto, name, wrapped.into());
}

/// Cache pristine realm-local `Date.prototype.*` built-ins in `v8::Private`
/// slots on `globalThis` and install Chrome-148-exact native wrappers.
pub(super) fn install_in_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let Some(orig_dtf) = get_realm_orig_fn(scope, PRIV_ORIG_DTF) {
        if let Some(dtf_proto) = get_prop(scope, orig_dtf.into(), "prototype")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        {
            if let Some(orig_ftp) = get_prop(scope, dtf_proto, "formatToParts")
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
            {
                set_private(scope, global, PRIV_ORIG_DTF_FTP, orig_ftp.into());
            }
        }
    }
    let Some(date_ctor_val) = get_prop(scope, global, "Date") else {
        return;
    };
    let Ok(date_ctor) = v8::Local::<v8::Object>::try_from(date_ctor_val) else {
        return;
    };
    let Some(date_proto_val) = get_prop(scope, date_ctor, "prototype") else {
        return;
    };
    let Ok(date_proto) = v8::Local::<v8::Object>::try_from(date_proto_val) else {
        return;
    };

    wrap_date_method(
        scope,
        global,
        date_proto,
        "getTimezoneOffset",
        PRIV_ORIG_GET_TZ_OFF,
        date_get_timezone_offset_cb,
        None,
    );
    wrap_date_method(
        scope,
        global,
        date_proto,
        "toString",
        PRIV_ORIG_TO_STRING,
        date_to_string_cb,
        None,
    );
    wrap_date_method(
        scope,
        global,
        date_proto,
        "toDateString",
        PRIV_ORIG_TO_DATE_STRING,
        date_to_date_string_cb,
        None,
    );
    wrap_date_method(
        scope,
        global,
        date_proto,
        "toTimeString",
        PRIV_ORIG_TO_TIME_STRING,
        date_to_time_string_cb,
        None,
    );
    wrap_date_method(
        scope,
        global,
        date_proto,
        "toLocaleString",
        PRIV_ORIG_TO_LOCALE_STRING,
        date_to_locale_cb,
        Some(0),
    );
    wrap_date_method(
        scope,
        global,
        date_proto,
        "toLocaleDateString",
        PRIV_ORIG_TO_LOCALE_DATE_STRING,
        date_to_locale_cb,
        Some(1),
    );
    wrap_date_method(
        scope,
        global,
        date_proto,
        "toLocaleTimeString",
        PRIV_ORIG_TO_LOCALE_TIME_STRING,
        date_to_locale_cb,
        Some(2),
    );
}
