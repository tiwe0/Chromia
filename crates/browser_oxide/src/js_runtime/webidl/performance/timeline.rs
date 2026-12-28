//! Performance Timeline & Resource Timing query/buffer methods on `Performance`:
//! `getEntries`, `getEntriesByType`, `getEntriesByName`, `clearResourceTimings`,
//! and `setResourceTimingBufferSize`.

use super::entries::{
    new_basic_entry, new_mark_entry, new_measure_entry, new_navigation_entry, new_resource_entry,
    read_entry_meta, read_entry_start_time, NavTimingData, ResourceTimingData,
};
use super::perf_object::{
    clear_js_perf_resource_entries, load_detail, now_for_perf, read_document_ready_state,
    read_location_href_and_origin, MarkRecord, MeasureRecord, PerformanceState,
};
use super::{is_worker_isolate, system_unix_ms};
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{
    get_opt_f64, get_prop, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{v8, JsRuntime};

pub(crate) fn perf_clear_resource_timings_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let rust_len = {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        op_state
            .try_borrow::<DomState>()
            .map(|d| d.resource_timings.len())
            .unwrap_or(0)
    };
    if let Some(rc) = WebIdlStore::clone_rc::<PerformanceState>(
        scope,
        args.this().into(),
        InterfaceId::Performance,
    ) {
        let mut st = rc.borrow_mut();
        st.resources_cleared = true;
        st.cleared_rust_timings = rust_len;
    }
    clear_js_perf_resource_entries(scope);
}

pub(crate) fn perf_set_resource_buffer_size_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'setResourceTimingBufferSize' on 'Performance': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(sz_u32) = args.get(0).uint32_value(scope) else {
        return;
    };
    let sz = sz_u32 as usize;
    if let Some(rc) = WebIdlStore::clone_rc::<PerformanceState>(
        scope,
        args.this().into(),
        InterfaceId::Performance,
    ) {
        rc.borrow_mut().resource_buffer_size = sz;
    }
}

pub(crate) fn perf_get_entries_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let items = collect_all_entries(scope, args.this());
    rv.set(vec_to_v8_array(scope, items).into());
}

pub(crate) fn perf_get_entries_by_type_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getEntriesByType' on 'Performance': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(etype) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let this = args.this();
    let is_worker =
        WebIdlStore::clone_rc::<PerformanceState>(scope, this.into(), InterfaceId::Performance)
            .map(|rc| rc.borrow().is_worker)
            .unwrap_or_else(|| is_worker_isolate(scope));
    let items = match etype.as_str() {
        "navigation" if !is_worker => build_nav_entry(scope, this).into_iter().collect(),
        "resource" => collect_resource_entries(scope, this),
        "paint" => collect_paint_entries(scope, is_worker),
        "mark" => collect_mark_entries(scope, this),
        "measure" => collect_measure_entries(scope, this),
        _ => Vec::new(),
    };
    rv.set(vec_to_v8_array(scope, items).into());
}

pub(crate) fn perf_get_entries_by_name_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getEntriesByName' on 'Performance': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let etype = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(t) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        Some(t)
    } else {
        None
    };
    let all = collect_all_entries(scope, args.this());
    let filtered: Vec<_> = all
        .into_iter()
        .filter(|obj| {
            read_entry_meta(scope, (*obj).into())
                .is_some_and(|(n, t)| n == name && etype.as_deref().is_none_or(|ft| ft == t))
        })
        .collect();
    rv.set(vec_to_v8_array(scope, filtered).into());
}

fn build_nav_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    perf_obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let (href, _) = read_location_href_and_origin(scope);
    let dur = now_for_perf(scope, perf_obj);
    let rs = read_document_ready_state(scope);
    let is_complete = rs.as_deref() != Some("loading") && rs.as_deref() != Some("interactive");
    let is_loading = rs.as_deref() == Some("loading");

    let res = ResourceTimingData {
        initiator_type: "navigation".to_string(),
        delivery_type: String::new(),
        next_hop_protocol: "h2".to_string(),
        render_blocking_status: "non-blocking".to_string(),
        content_type: "text/html".to_string(),
        worker_start: 0.0,
        redirect_start: 0.0,
        redirect_end: 0.0,
        fetch_start: 0.1,
        domain_lookup_start: 2.1,
        domain_lookup_end: 15.2,
        connect_start: 15.2,
        secure_connection_start: 28.5,
        connect_end: 78.3,
        request_start: 78.4,
        final_response_headers_start: 145.6,
        first_interim_response_start: 0.0,
        response_start: 145.6,
        response_end: 189.2,
        transfer_size: 45_678,
        encoded_body_size: 45_000,
        decoded_body_size: 156_789,
        response_status: 200,
    };
    let nav = NavTimingData {
        unload_event_start: 0.0,
        unload_event_end: 0.0,
        dom_interactive: if is_loading { 0.0 } else { 320.5 },
        dom_content_loaded_event_start: if is_loading { 0.0 } else { 325.1 },
        dom_content_loaded_event_end: if is_loading { 0.0 } else { 328.7 },
        dom_complete: if is_complete { 512.3 } else { 0.0 },
        load_event_start: if is_complete { 512.3 } else { 0.0 },
        load_event_end: if is_complete { 515.9 } else { 0.0 },
        nav_type: "navigate".to_string(),
        redirect_count: 0,
        activation_start: 0.0,
        critical_ch_restart: 0.0,
    };
    new_navigation_entry(scope, href, dur, res, nav)
}

fn mk_resource_data(start: f64, duration: f64, initiator: &str, size: u64) -> ResourceTimingData {
    ResourceTimingData {
        initiator_type: initiator.to_string(),
        delivery_type: String::new(),
        next_hop_protocol: "h2".to_string(),
        render_blocking_status: "non-blocking".to_string(),
        content_type: String::new(),
        worker_start: 0.0,
        redirect_start: 0.0,
        redirect_end: 0.0,
        fetch_start: start,
        domain_lookup_start: start,
        domain_lookup_end: start,
        connect_start: start,
        secure_connection_start: start,
        connect_end: start,
        request_start: start + 5.0,
        final_response_headers_start: (start + duration - 15.0).max(start),
        first_interim_response_start: 0.0,
        response_start: (start + duration - 15.0).max(start),
        response_end: start + duration,
        transfer_size: size.saturating_add(300),
        encoded_body_size: size,
        decoded_body_size: size.saturating_mul(3),
        response_status: 200,
    }
}

fn collect_dom_resource_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    base: f64,
    offset: &mut f64,
    out: &mut Vec<v8::Local<'s, v8::Object>>,
) {
    let global = scope.get_current_context().global(scope);
    let Some(doc_val) = get_prop(scope, global, "document") else {
        return;
    };
    let Ok(doc_obj) = v8::Local::<v8::Object>::try_from(doc_val) else {
        return;
    };

    // Scripts (`document.scripts`) and images (`document.images`).
    for (prop, attr, dur, init, size, step) in [
        ("scripts", "src", 50.0, "script", 48_600u64, 15.0),
        ("images", "src", 80.0, "img", 25_000u64, 20.0),
    ] {
        if let Some(list_v) = get_prop(scope, doc_obj, prop) {
            if let Ok(list) = v8::Local::<v8::Object>::try_from(list_v) {
                let len = get_opt_f64(scope, list, "length").unwrap_or(0.0) as u32;
                for i in 0..len {
                    if let Some(el_v) = list.get_index(scope, i) {
                        if let Ok(el) = v8::Local::<v8::Object>::try_from(el_v) {
                            if let Some(src) = get_prop(scope, el, attr)
                                .and_then(|v| to_rust_string(scope, v))
                                .filter(|s| !s.is_empty())
                            {
                                let st = base + *offset;
                                if let Some(obj) = new_resource_entry(
                                    scope,
                                    src,
                                    st,
                                    dur,
                                    mk_resource_data(st, dur, init, size),
                                ) {
                                    out.push(obj);
                                    *offset += step;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Stylesheet `<link>` elements via `document.getElementsByTagName('link')`.
    if let Some(fn_v) = get_prop(scope, doc_obj, "getElementsByTagName") {
        if let Ok(f) = v8::Local::<v8::Function>::try_from(fn_v) {
            if let Some(arg) = v8_str(scope, "link") {
                if let Some(list_v) = f.call(scope, doc_obj.into(), &[arg.into()]) {
                    if let Ok(list) = v8::Local::<v8::Object>::try_from(list_v) {
                        let len = get_opt_f64(scope, list, "length").unwrap_or(0.0) as u32;
                        for i in 0..len {
                            if let Some(el_v) = list.get_index(scope, i) {
                                if let Ok(el) = v8::Local::<v8::Object>::try_from(el_v) {
                                    let rel = get_prop(scope, el, "rel")
                                        .and_then(|v| to_rust_string(scope, v))
                                        .unwrap_or_default();
                                    let href = get_prop(scope, el, "href")
                                        .and_then(|v| to_rust_string(scope, v))
                                        .unwrap_or_default();
                                    if rel == "stylesheet" && !href.is_empty() {
                                        let st = base + *offset;
                                        if let Some(obj) = new_resource_entry(
                                            scope,
                                            href,
                                            st,
                                            30.0,
                                            mk_resource_data(st, 30.0, "link", 12_500),
                                        ) {
                                            out.push(obj);
                                            *offset += 10.0;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn collect_resource_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    perf_obj: v8::Local<v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let (is_worker, max_buf, cleared, cleared_rust) =
        WebIdlStore::clone_rc::<PerformanceState>(scope, perf_obj.into(), InterfaceId::Performance)
            .map(|rc| {
                let st = rc.borrow();
                (
                    st.is_worker,
                    st.resource_buffer_size,
                    st.resources_cleared,
                    st.cleared_rust_timings,
                )
            })
            .unwrap_or((false, 250, false, 0));

    let mut entries = Vec::new();
    let (_, origin) = read_location_href_and_origin(scope);
    let base = 0.1_f64;
    let mut offset = 10.0_f64;

    if !is_worker && !cleared {
        collect_dom_resource_entries(scope, base, &mut offset, &mut entries);
    }

    // Live JS fetch/XHR entries recorded into `_browser_oxide.__perfResourceEntries`.
    let global = scope.get_current_context().global(scope);
    if let Some(bo_val) = get_prop(scope, global, "_browser_oxide") {
        if let Ok(bo_obj) = v8::Local::<v8::Object>::try_from(bo_val) {
            if let Some(arr_val) = get_prop(scope, bo_obj, "__perfResourceEntries") {
                if let Ok(arr) = v8::Local::<v8::Array>::try_from(arr_val) {
                    for i in 0..arr.length() {
                        if let Some(item_v) = arr.get_index(scope, i) {
                            if let Ok(item) = v8::Local::<v8::Object>::try_from(item_v) {
                                let url = get_prop(scope, item, "url")
                                    .and_then(|v| to_rust_string(scope, v))
                                    .unwrap_or_default();
                                let st =
                                    get_opt_f64(scope, item, "startTime").unwrap_or(base + offset);
                                let dur = get_opt_f64(scope, item, "duration").unwrap_or(100.0);
                                let itype = get_prop(scope, item, "type")
                                    .and_then(|v| to_rust_string(scope, v))
                                    .unwrap_or_else(|| "xmlhttprequest".to_string());
                                let size =
                                    get_opt_f64(scope, item, "size").unwrap_or(1024.0) as u64;
                                if let Some(obj) = new_resource_entry(
                                    scope,
                                    url,
                                    st,
                                    dur,
                                    mk_resource_data(st, dur, &itype, size),
                                ) {
                                    entries.push(obj);
                                    offset += (dur * 0.1).max(10.0);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Rust network-layer timings from `DomState.resource_timings` in `OpState`.
    let rust_timings: Vec<crate::net::TimingStats> = {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        op_state
            .try_borrow::<DomState>()
            .map(|d| {
                d.resource_timings
                    .iter()
                    .skip(cleared_rust)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };
    for rt in rust_timings {
        let dur = (rt.response_end_ms - rt.request_start_ms).max(0.0);
        let res = ResourceTimingData {
            initiator_type: "other".to_string(),
            delivery_type: String::new(),
            next_hop_protocol: "h2".to_string(),
            render_blocking_status: "non-blocking".to_string(),
            content_type: String::new(),
            worker_start: 0.0,
            redirect_start: 0.0,
            redirect_end: 0.0,
            fetch_start: rt.request_start_ms,
            domain_lookup_start: rt.dns_start_ms,
            domain_lookup_end: rt.dns_end_ms,
            connect_start: rt.connect_start_ms,
            secure_connection_start: rt.tls_start_ms,
            connect_end: rt.connect_end_ms,
            request_start: rt.request_start_ms,
            final_response_headers_start: rt.response_start_ms,
            first_interim_response_start: 0.0,
            response_start: rt.response_start_ms,
            response_end: rt.response_end_ms,
            transfer_size: 0,
            encoded_body_size: 0,
            decoded_body_size: 0,
            response_status: 200,
        };
        if let Some(obj) = new_resource_entry(
            scope,
            "https://example.com/placeholder".to_string(),
            rt.request_start_ms,
            dur,
            res,
        ) {
            entries.push(obj);
        }
    }

    // Baseline page resources on Window when none captured and not cleared.
    if !is_worker && !cleared && entries.is_empty() {
        let ts = (system_unix_ms() as u64) % 1_000_000;
        let synth = [
            (format!("{origin}/favicon.ico"), 25.0, 42.0, "img", 1024u64),
            (format!("{origin}/main.js"), 12.0, 87.0, "script", 58_600),
            (format!("{origin}/main.css"), 8.0, 33.0, "link", 14_200),
            (
                format!("{origin}/analytics.gif?t={ts}"),
                65.0,
                18.0,
                "img",
                35,
            ),
            (format!("{origin}/sw.js"), 95.0, 14.0, "script", 1840),
        ];
        for (name, start_off, dur, init, size) in synth {
            let st = base + start_off;
            if let Some(obj) =
                new_resource_entry(scope, name, st, dur, mk_resource_data(st, dur, init, size))
            {
                entries.push(obj);
            }
        }
    }

    if entries.len() > max_buf {
        entries.truncate(max_buf);
    }
    entries
}

fn collect_mark_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    perf_obj: v8::Local<v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let records: Vec<MarkRecord> =
        WebIdlStore::clone_rc::<PerformanceState>(scope, perf_obj.into(), InterfaceId::Performance)
            .map(|rc| rc.borrow().marks.clone())
            .unwrap_or_default();
    let mut out = Vec::with_capacity(records.len());
    for m in records {
        let detail = load_detail(scope, perf_obj, m.id);
        if let Some(obj) = new_mark_entry(scope, m.name, m.start_time, detail) {
            out.push(obj);
        }
    }
    out
}

fn collect_measure_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    perf_obj: v8::Local<v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let records: Vec<MeasureRecord> =
        WebIdlStore::clone_rc::<PerformanceState>(scope, perf_obj.into(), InterfaceId::Performance)
            .map(|rc| rc.borrow().measures.clone())
            .unwrap_or_default();
    let mut out = Vec::with_capacity(records.len());
    for m in records {
        let detail = load_detail(scope, perf_obj, m.id);
        if let Some(obj) = new_measure_entry(scope, m.name, m.start_time, m.duration, detail) {
            out.push(obj);
        }
    }
    out
}

fn collect_paint_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    is_worker: bool,
) -> Vec<v8::Local<'s, v8::Object>> {
    if is_worker {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(2);
    if let Some(fp) = new_basic_entry(
        scope,
        "first-paint".to_string(),
        "paint".to_string(),
        156.3,
        0.0,
    ) {
        out.push(fp);
    }
    if let Some(fcp) = new_basic_entry(
        scope,
        "first-contentful-paint".to_string(),
        "paint".to_string(),
        189.7,
        0.0,
    ) {
        out.push(fcp);
    }
    out
}

fn collect_all_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    perf_obj: v8::Local<v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    let is_worker =
        WebIdlStore::clone_rc::<PerformanceState>(scope, perf_obj.into(), InterfaceId::Performance)
            .map(|rc| rc.borrow().is_worker)
            .unwrap_or_else(|| is_worker_isolate(scope));
    let mut all = Vec::new();
    if !is_worker {
        if let Some(nav) = build_nav_entry(scope, perf_obj) {
            all.push(nav);
        }
    }
    all.extend(collect_resource_entries(scope, perf_obj));
    all.extend(collect_paint_entries(scope, is_worker));
    all.extend(collect_mark_entries(scope, perf_obj));
    all.extend(collect_measure_entries(scope, perf_obj));
    all.sort_by(|a, b| {
        let ta = read_entry_start_time(scope, (*a).into()).unwrap_or(0.0);
        let tb = read_entry_start_time(scope, (*b).into()).unwrap_or(0.0);
        ta.total_cmp(&tb)
    });
    all
}

fn vec_to_v8_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: Vec<v8::Local<'s, v8::Object>>,
) -> v8::Local<'s, v8::Array> {
    let arr = v8::Array::new(scope, items.len() as i32);
    for (i, item) in items.into_iter().enumerate() {
        arr.set_index(scope, i as u32, item.into());
    }
    arr
}
