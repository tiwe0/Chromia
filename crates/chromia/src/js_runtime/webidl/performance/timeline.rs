//! Performance Timeline & Resource Timing query/buffer methods on `Performance`:
//! `getEntries`, `getEntriesByType`, `getEntriesByName`, `clearResourceTimings`,
//! and `setResourceTimingBufferSize`.

use super::entries::{
    NavTimingData, ResourceTimingData, new_basic_entry, new_mark_entry, new_measure_entry,
    new_navigation_entry, new_resource_entry, read_entry_meta, read_entry_start_time,
};
use super::nav_metrics::{ensure_nav_metrics, protocol_for_url};
use super::perf_object::{
    MarkRecord, MeasureRecord, PerformanceState, clear_js_perf_resource_entries, load_detail,
    now_for_perf, read_document_ready_state,
};
use super::{coarsen_ms, is_worker_isolate, system_unix_ms};
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{
    get_opt_f64, get_prop, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::navigation;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{JsRuntime, v8};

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
        "paint" => collect_paint_entries(scope, this, is_worker),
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
    let href = navigation::current_href(scope);
    let m = ensure_nav_metrics(scope, perf_obj);
    let rs = read_document_ready_state(scope);
    let is_complete = rs.as_deref() != Some("loading") && rs.as_deref() != Some("interactive");
    let is_loading = rs.as_deref() == Some("loading");
    let dur = if is_complete {
        m.load_event_end
    } else {
        now_for_perf(scope, perf_obj)
    };

    let res = ResourceTimingData {
        initiator_type: "navigation".to_string(),
        delivery_type: String::new(),
        next_hop_protocol: m.next_hop_protocol,
        render_blocking_status: "non-blocking".to_string(),
        content_type: "text/html".to_string(),
        worker_start: 0.0,
        redirect_start: 0.0,
        redirect_end: 0.0,
        fetch_start: m.fetch_start,
        domain_lookup_start: m.domain_lookup_start,
        domain_lookup_end: m.domain_lookup_end,
        connect_start: m.connect_start,
        secure_connection_start: m.secure_connection_start,
        connect_end: m.connect_end,
        request_start: m.request_start,
        final_response_headers_start: m.response_start,
        first_interim_response_start: 0.0,
        response_start: m.response_start,
        response_end: m.response_end,
        transfer_size: m.transfer_size,
        encoded_body_size: m.encoded_body_size,
        decoded_body_size: m.decoded_body_size,
        response_status: m.response_status,
    };
    let nav = NavTimingData {
        unload_event_start: 0.0,
        unload_event_end: 0.0,
        dom_interactive: if is_loading { 0.0 } else { m.dom_interactive },
        dom_content_loaded_event_start: if is_loading {
            0.0
        } else {
            m.dom_content_loaded_event_start
        },
        dom_content_loaded_event_end: if is_loading {
            0.0
        } else {
            m.dom_content_loaded_event_end
        },
        dom_complete: if is_complete { m.dom_complete } else { 0.0 },
        load_event_start: if is_complete { m.load_event_start } else { 0.0 },
        load_event_end: if is_complete { m.load_event_end } else { 0.0 },
        nav_type: "navigate".to_string(),
        redirect_count: 0,
        activation_start: 0.0,
        critical_ch_restart: 0.0,
    };
    new_navigation_entry(scope, href, dur, res, nav)
}

fn mk_resource_data(
    url: &str,
    start: f64,
    duration: f64,
    initiator: &str,
    size: u64,
) -> ResourceTimingData {
    let proto = protocol_for_url(url);
    let is_https = proto == "h2";
    let start_q = coarsen_ms(start);
    let dur_q = coarsen_ms(duration);
    let resp_start = coarsen_ms((start_q + dur_q - 15.0).max(start_q));
    ResourceTimingData {
        initiator_type: initiator.to_string(),
        delivery_type: String::new(),
        next_hop_protocol: proto.to_string(),
        render_blocking_status: "non-blocking".to_string(),
        content_type: String::new(),
        worker_start: 0.0,
        redirect_start: 0.0,
        redirect_end: 0.0,
        fetch_start: start_q,
        domain_lookup_start: start_q,
        domain_lookup_end: start_q,
        connect_start: start_q,
        secure_connection_start: if is_https { start_q } else { 0.0 },
        connect_end: start_q,
        request_start: coarsen_ms(start_q + 5.0),
        final_response_headers_start: resp_start,
        first_interim_response_start: 0.0,
        response_start: resp_start,
        response_end: coarsen_ms(start_q + dur_q),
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
        if let Some(list_v) = get_prop(scope, doc_obj, prop)
            && let Ok(list) = v8::Local::<v8::Object>::try_from(list_v)
        {
            let len = get_opt_f64(scope, list, "length").unwrap_or(0.0) as u32;
            for i in 0..len {
                if let Some(el_v) = list.get_index(scope, i)
                    && let Ok(el) = v8::Local::<v8::Object>::try_from(el_v)
                    && let Some(src) = get_prop(scope, el, attr)
                        .and_then(|v| to_rust_string(scope, v))
                        .filter(|s| !s.is_empty())
                {
                    let st = base + *offset;
                    let rdata = mk_resource_data(&src, st, dur, init, size);
                    if let Some(obj) = new_resource_entry(scope, src, st, dur, rdata) {
                        out.push(obj);
                        *offset += step;
                    }
                }
            }
        }
    }

    // Stylesheet `<link>` elements via `document.getElementsByTagName('link')`.
    if let Some(fn_v) = get_prop(scope, doc_obj, "getElementsByTagName")
        && let Ok(f) = v8::Local::<v8::Function>::try_from(fn_v)
        && let Some(arg) = v8_str(scope, "link")
        && let Some(list_v) = f.call(scope, doc_obj.into(), &[arg.into()])
        && let Ok(list) = v8::Local::<v8::Object>::try_from(list_v)
    {
        let len = get_opt_f64(scope, list, "length").unwrap_or(0.0) as u32;
        for i in 0..len {
            if let Some(el_v) = list.get_index(scope, i)
                && let Ok(el) = v8::Local::<v8::Object>::try_from(el_v)
            {
                let rel = get_prop(scope, el, "rel")
                    .and_then(|v| to_rust_string(scope, v))
                    .unwrap_or_default();
                let href = get_prop(scope, el, "href")
                    .and_then(|v| to_rust_string(scope, v))
                    .unwrap_or_default();
                if rel == "stylesheet" && !href.is_empty() {
                    let st = base + *offset;
                    let rdata = mk_resource_data(&href, st, 30.0, "link", 12_500);
                    if let Some(obj) = new_resource_entry(scope, href, st, 30.0, rdata) {
                        out.push(obj);
                        *offset += 10.0;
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
    let origin = match navigation::origin(scope) {
        origin if origin.is_tuple() => origin.ascii_serialization(),
        _ => "https://example.com".to_string(),
    };
    let base = 0.1_f64;
    let mut offset = 10.0_f64;

    if !is_worker && !cleared {
        collect_dom_resource_entries(scope, base, &mut offset, &mut entries);
    }

    // Live JS fetch/XHR entries recorded into pure-Rust `InternalPageState`.
    let js_perf_entries = crate::js_runtime::internal_state::snapshot_perf_resource_entries(scope);
    for item in js_perf_entries {
        let st = if item.start_time.is_finite() {
            item.start_time
        } else {
            base + offset
        };
        let dur = if item.duration.is_finite() {
            item.duration
        } else {
            100.0
        };
        let itype = if item.entry_type.is_empty() {
            "xmlhttprequest"
        } else {
            item.entry_type.as_str()
        };
        let size = if item.size.is_finite() && item.size >= 0.0 {
            item.size as u64
        } else {
            1024
        };
        let rdata = mk_resource_data(&item.url, st, dur, itype, size);
        if let Some(obj) = new_resource_entry(scope, item.url, st, dur, rdata) {
            entries.push(obj);
            offset += (dur * 0.1).max(10.0);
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
    let page_proto = protocol_for_url(&origin);
    for rt in rust_timings {
        let dur = coarsen_ms((rt.response_end_ms - rt.request_start_ms).max(0.0));
        let res = ResourceTimingData {
            initiator_type: "other".to_string(),
            delivery_type: String::new(),
            next_hop_protocol: page_proto.to_string(),
            render_blocking_status: "non-blocking".to_string(),
            content_type: String::new(),
            worker_start: 0.0,
            redirect_start: 0.0,
            redirect_end: 0.0,
            fetch_start: coarsen_ms(rt.request_start_ms),
            domain_lookup_start: coarsen_ms(rt.dns_start_ms),
            domain_lookup_end: coarsen_ms(rt.dns_end_ms),
            connect_start: coarsen_ms(rt.connect_start_ms),
            secure_connection_start: if page_proto == "h2" {
                coarsen_ms(rt.tls_start_ms)
            } else {
                0.0
            },
            connect_end: coarsen_ms(rt.connect_end_ms),
            request_start: coarsen_ms(rt.request_start_ms),
            final_response_headers_start: coarsen_ms(rt.response_start_ms),
            first_interim_response_start: 0.0,
            response_start: coarsen_ms(rt.response_start_ms),
            response_end: coarsen_ms(rt.response_end_ms),
            transfer_size: 0,
            encoded_body_size: 0,
            decoded_body_size: 0,
            response_status: 200,
        };
        if let Some(obj) = new_resource_entry(
            scope,
            format!("{origin}/resource"),
            coarsen_ms(rt.request_start_ms),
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
            let rdata = mk_resource_data(&name, st, dur, init, size);
            if let Some(obj) = new_resource_entry(scope, name, st, dur, rdata) {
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
    perf_obj: v8::Local<v8::Object>,
    is_worker: bool,
) -> Vec<v8::Local<'s, v8::Object>> {
    if is_worker {
        return Vec::new();
    }
    let m = ensure_nav_metrics(scope, perf_obj);
    let mut out = Vec::with_capacity(2);
    if let Some(fp) = new_basic_entry(
        scope,
        "first-paint".to_string(),
        "paint".to_string(),
        m.first_paint,
        0.0,
    ) {
        out.push(fp);
    }
    if let Some(fcp) = new_basic_entry(
        scope,
        "first-contentful-paint".to_string(),
        "paint".to_string(),
        m.first_contentful_paint,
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
    if !is_worker && let Some(nav) = build_nav_entry(scope, perf_obj) {
        all.push(nav);
    }
    all.extend(collect_resource_entries(scope, perf_obj));
    all.extend(collect_paint_entries(scope, perf_obj, is_worker));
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
