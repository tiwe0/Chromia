//! User Timing Level 3 methods on `Performance`: `mark`, `measure`,
//! `clearMarks`, and `clearMeasures`.

use super::entries::{new_mark_entry, new_measure_entry};
use super::observer::notify_observers;
use super::perf_object::{
    delete_detail, now_for_perf, store_detail, MarkRecord, MeasureRecord, PerformanceState,
};
use super::{structured_clone_value, try_get_opt_f64, try_get_prop};
use crate::js_runtime::webidl::builder::{throw_dom_exception, throw_type_error, to_rust_string};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

pub(crate) fn perf_mark_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'mark' on 'Performance': 1 argument required, but only 0 present.",
        );
        return;
    }
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<PerformanceState>(scope, this.into(), InterfaceId::Performance)
    else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };

    let mut start_time = now_for_perf(scope, this);
    let mut detail: v8::Local<v8::Value> = v8::null(scope).into();

    let opt_arg = args.get(1);
    if !opt_arg.is_null_or_undefined() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(opt_arg) else {
            throw_type_error(
                scope,
                "Failed to execute 'mark' on 'Performance': The provided value is not of type 'PerformanceMarkOptions'.",
            );
            return;
        };
        let Ok(st_opt) = try_get_opt_f64(scope, opts, "startTime") else {
            return;
        };
        if let Some(st) = st_opt {
            if !st.is_finite() || st < 0.0 {
                throw_type_error(
                    scope,
                    "Failed to execute 'mark' on 'Performance': PerformanceMark cannot have a negative startTime.",
                );
                return;
            }
            start_time = st;
        }
        let Ok(d_opt) = try_get_prop(scope, opts, "detail") else {
            return;
        };
        if let Some(d) = d_opt {
            let Some(cloned) = structured_clone_value(scope, d) else {
                return;
            };
            detail = cloned;
        }
    }

    let entry_id = {
        let mut st = rc.borrow_mut();
        let id = st.alloc_entry_id();
        st.marks.push(MarkRecord {
            id,
            name: name.clone(),
            start_time,
        });
        id
    };
    store_detail(scope, this, entry_id, detail);

    if let Some(mark_obj) = new_mark_entry(scope, name, start_time, detail) {
        notify_observers(scope, "mark", mark_obj);
        rv.set(mark_obj.into());
    }
}

fn resolve_mark_or_time(
    scope: &mut v8::PinScope,
    rc: &Rc<RefCell<PerformanceState>>,
    val: v8::Local<v8::Value>,
) -> Option<f64> {
    if val.is_number() {
        let n = val.number_value(scope)?;
        if !n.is_finite() || n < 0.0 {
            throw_type_error(
                scope,
                "Failed to execute 'measure' on 'Performance': Timestamp cannot be negative.",
            );
            return None;
        }
        return Some(n);
    }
    let name = to_rust_string(scope, val)?;
    let found = {
        let st = rc.borrow();
        st.marks
            .iter()
            .rev()
            .find(|m| m.name == name)
            .map(|m| m.start_time)
    };
    if let Some(t) = found {
        return Some(t);
    }
    if let Some(rel) = lookup_nav_timing_attr_offset(&name) {
        return Some(rel);
    }
    throw_dom_exception(
        scope,
        &format!("Failed to execute 'measure' on 'Performance': The mark '{name}' does not exist."),
        "SyntaxError",
    );
    None
}

fn lookup_nav_timing_attr_offset(attr: &str) -> Option<f64> {
    match attr {
        "navigationStart" | "unloadEventStart" | "unloadEventEnd" | "redirectStart"
        | "redirectEnd" => Some(0.0),
        "fetchStart" => Some(0.1),
        "domainLookupStart" => Some(2.1),
        "domainLookupEnd" | "connectStart" => Some(15.2),
        "secureConnectionStart" => Some(28.5),
        "connectEnd" => Some(78.3),
        "requestStart" => Some(78.4),
        "responseStart" | "domLoading" => Some(145.6),
        "responseEnd" => Some(189.2),
        "domInteractive" => Some(320.5),
        "domContentLoadedEventStart" => Some(325.1),
        "domContentLoadedEventEnd" => Some(328.7),
        "domComplete" | "loadEventStart" => Some(512.3),
        "loadEventEnd" => Some(515.9),
        _ => None,
    }
}

pub(crate) fn perf_measure_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'measure' on 'Performance': 1 argument required, but only 0 present.",
        );
        return;
    }
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<PerformanceState>(scope, this.into(), InterfaceId::Performance)
    else {
        return;
    };
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };

    let arg1 = args.get(1);
    let arg2 = args.get(2);
    let mut detail: v8::Local<v8::Value> = v8::null(scope).into();

    let (start_time, end_time) = if arg1.is_object() && !arg1.is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(arg1) else {
            return;
        };
        let Ok(start_v) = try_get_prop(scope, opts, "start") else {
            return;
        };
        let Ok(dur_v) = try_get_opt_f64(scope, opts, "duration") else {
            return;
        };
        if let Some(dv) = dur_v {
            if !dv.is_finite() {
                throw_type_error(
                    scope,
                    "Failed to execute 'measure' on 'Performance': The provided double value is non-finite.",
                );
                return;
            }
        }
        let Ok(end_v) = try_get_prop(scope, opts, "end") else {
            return;
        };
        let Ok(d_opt) = try_get_prop(scope, opts, "detail") else {
            return;
        };
        if let Some(d) = d_opt {
            let Some(cloned) = structured_clone_value(scope, d) else {
                return;
            };
            detail = cloned;
        }
        if start_v.is_some() && dur_v.is_some() && end_v.is_some() {
            throw_type_error(
                scope,
                "Failed to execute 'measure' on 'Performance': Cannot have start, duration, and end all specified.",
            );
            return;
        }
        if !arg2.is_undefined() && (start_v.is_some() || dur_v.is_some() || end_v.is_some()) {
            throw_type_error(
                scope,
                "Failed to execute 'measure' on 'Performance': Cannot specify endMark when measureOptions has start, duration, or end.",
            );
            return;
        }
        let s = match start_v {
            Some(sv) => {
                let Some(t) = resolve_mark_or_time(scope, &rc, sv) else {
                    return;
                };
                Some(t)
            }
            None => None,
        };
        let e = match end_v {
            Some(ev) => {
                let Some(t) = resolve_mark_or_time(scope, &rc, ev) else {
                    return;
                };
                Some(t)
            }
            None if !arg2.is_undefined() => {
                let Some(t) = resolve_mark_or_time(scope, &rc, arg2) else {
                    return;
                };
                Some(t)
            }
            None => None,
        };
        match (s, dur_v, e) {
            (Some(sv), Some(dv), None) => (sv, sv + dv),
            (None, Some(dv), Some(ev)) => (ev - dv, ev),
            (None, Some(_), None) => {
                throw_type_error(
                    scope,
                    "Failed to execute 'measure' on 'Performance': Must provide start or end when duration is specified.",
                );
                return;
            }
            (Some(sv), None, Some(ev)) | (Some(sv), Some(_), Some(ev)) => (sv, ev),
            (Some(sv), None, None) => (sv, now_for_perf(scope, this)),
            (None, None, Some(ev)) => (0.0, ev),
            (None, None, None) => (0.0, now_for_perf(scope, this)),
        }
    } else {
        let s = if arg1.is_null_or_undefined() {
            0.0
        } else {
            let Some(t) = resolve_mark_or_time(scope, &rc, arg1) else {
                return;
            };
            t
        };
        let e = if arg2.is_null_or_undefined() {
            now_for_perf(scope, this)
        } else {
            let Some(t) = resolve_mark_or_time(scope, &rc, arg2) else {
                return;
            };
            t
        };
        (s, e)
    };

    let duration = end_time - start_time;
    let entry_id = {
        let mut st = rc.borrow_mut();
        let id = st.alloc_entry_id();
        st.measures.push(MeasureRecord {
            id,
            name: name.clone(),
            start_time,
            duration,
        });
        id
    };
    store_detail(scope, this, entry_id, detail);

    if let Some(m_obj) = new_measure_entry(scope, name, start_time, duration, detail) {
        notify_observers(scope, "measure", m_obj);
        rv.set(m_obj.into());
    }
}

pub(crate) fn perf_clear_marks_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<PerformanceState>(scope, this.into(), InterfaceId::Performance)
    else {
        return;
    };
    let target = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        Some(s)
    } else {
        None
    };
    let removed_ids: Vec<u64> = {
        let mut st = rc.borrow_mut();
        let mut removed = Vec::new();
        st.marks.retain(|m| {
            let drop_it = target.as_deref().is_none_or(|n| m.name == n);
            if drop_it {
                removed.push(m.id);
            }
            !drop_it
        });
        removed
    };
    for id in removed_ids {
        delete_detail(scope, this, id);
    }
}

pub(crate) fn perf_clear_measures_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<PerformanceState>(scope, this.into(), InterfaceId::Performance)
    else {
        return;
    };
    let target = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        Some(s)
    } else {
        None
    };
    let removed_ids: Vec<u64> = {
        let mut st = rc.borrow_mut();
        let mut removed = Vec::new();
        st.measures.retain(|m| {
            let drop_it = target.as_deref().is_none_or(|n| m.name == n);
            if drop_it {
                removed.push(m.id);
            }
            !drop_it
        });
        removed
    };
    for id in removed_ids {
        delete_detail(scope, this, id);
    }
}
