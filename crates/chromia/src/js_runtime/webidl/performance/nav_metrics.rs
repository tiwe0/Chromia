//! Per-navigation dynamic timing & transfer metrics (`NavMetrics`) shared by
//! `performance.timing`, `PerformanceNavigationTiming`, paint entries, and User
//! Timing Level 3 (`performance.measure`).
//!
//! Safety invariants:
//! - Pure byte-slice URL scheme detection (`protocol_for_url`) — safe for any
//!   non-ASCII UTF-8 URL without risking char-boundary panics.
//! - Strictly monotonic cumulative milestones (`fetchStart <= domainLookupStart
//!   <= domainLookupEnd <= connectStart <= connectEnd <= requestStart <=
//!   responseStart <= responseEnd <= domInteractive <= ... <= loadEventEnd`)
//!   across real network timings, synthetic HTTP/HTTPS, and local/opaque URLs.

use super::coarsen_ms;
use super::perf_object::{PerformanceState, time_origin_for_perf};
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::navigation;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{JsRuntime, v8};
use std::sync::atomic::{AtomicU64, Ordering};

static NAV_METRIC_NONCE: AtomicU64 = AtomicU64::new(1);

/// Per-navigation dynamic timing & transfer metrics (all relative ms offsets
/// from `timeOrigin`, quantized to 0.1 ms, strictly monotonic).
#[derive(Debug, Clone)]
pub(crate) struct NavMetrics {
    pub next_hop_protocol: String,
    pub is_https: bool,
    pub fetch_start: f64,
    pub domain_lookup_start: f64,
    pub domain_lookup_end: f64,
    pub connect_start: f64,
    pub secure_connection_start: f64,
    pub connect_end: f64,
    pub request_start: f64,
    pub response_start: f64,
    pub response_end: f64,
    pub dom_loading: f64,
    pub dom_interactive: f64,
    pub dom_content_loaded_event_start: f64,
    pub dom_content_loaded_event_end: f64,
    pub dom_complete: f64,
    pub load_event_start: f64,
    pub load_event_end: f64,
    pub first_paint: f64,
    pub first_contentful_paint: f64,
    pub transfer_size: u64,
    pub encoded_body_size: u64,
    pub decoded_body_size: u64,
    pub response_status: u16,
}

/// Derive Chrome-accurate `nextHopProtocol` from a URL's scheme (pure ASCII
/// byte prefix matching — safe for arbitrary non-ASCII UTF-8 URLs).
pub(crate) fn protocol_for_url(url: &str) -> &'static str {
    let bytes = url.trim_start().as_bytes();
    if bytes
        .get(..8)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"https://"))
    {
        "h2"
    } else if bytes
        .get(..7)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"http://"))
    {
        "http/1.1"
    } else {
        ""
    }
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Sample a 0.1 ms quantized duration uniformly in `[min_ms, max_ms]`.
fn sample_step_ms(rng: &mut u64, min_ms: f64, max_ms: f64) -> f64 {
    let u = ((splitmix64(rng) >> 11) as f64) * (1.0 / ((1u64 << 53) as f64));
    coarsen_ms(min_ms + u * (max_ms - min_ms))
}

fn is_loopback_url(href: &str) -> bool {
    href.contains("://127.0.0.1") || href.contains("://localhost") || href.contains("://[::1]")
}

fn compute_nav_metrics(scope: &mut v8::PinScope, origin_unix_ms: f64) -> NavMetrics {
    let href = navigation::current_href(scope);
    let proto = protocol_for_url(&href);
    let is_https = proto == "h2";
    let is_network = !proto.is_empty();
    let is_loopback = is_network && is_loopback_url(&href);

    let (dom_nodes, first_rt) = {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        if let Some(d) = op_state.try_borrow::<DomState>() {
            (d.dom.len(), d.resource_timings.first().cloned())
        } else {
            (8usize, None)
        }
    };

    let nonce = NAV_METRIC_NONCE.fetch_add(1, Ordering::Relaxed);
    let mut seed = origin_unix_ms.to_bits().wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ nonce.wrapping_mul(0xd6e8_feb8_6659_fd93)
        ^ (dom_nodes as u64).wrapping_mul(0xa076_1d64_78bd_642f);
    for b in href.as_bytes() {
        seed = seed.rotate_left(7) ^ u64::from(*b);
    }

    let (
        fetch_start,
        domain_lookup_start,
        domain_lookup_end,
        connect_start,
        secure_connection_start,
        connect_end,
        request_start,
        response_start,
        response_end,
    ) = if let Some(rt) = first_rt.filter(|r| r.response_end_ms > r.request_start_ms) {
        let fs = coarsen_ms(rt.dns_start_ms.min(rt.request_start_ms).max(0.1));
        let dls = coarsen_ms(rt.dns_start_ms).max(fs);
        let dle = coarsen_ms(rt.dns_end_ms).max(dls);
        let cs = coarsen_ms(rt.connect_start_ms).max(dle);
        let scs = if is_https {
            coarsen_ms(rt.tls_start_ms).max(cs)
        } else {
            0.0
        };
        let ce = coarsen_ms(rt.connect_end_ms).max(if is_https { scs } else { cs });
        let req = coarsen_ms(rt.request_start_ms).max(ce);
        let rs = coarsen_ms(rt.response_start_ms).max(req);
        let re = coarsen_ms(rt.response_end_ms).max(rs);
        (fs, dls, dle, cs, scs, ce, req, rs, re)
    } else if is_network {
        let fs = sample_step_ms(&mut seed, 0.2, 1.8).max(0.1);
        let dls = coarsen_ms(fs + sample_step_ms(&mut seed, 0.3, 1.9));
        let dle = if is_loopback {
            coarsen_ms(dls + sample_step_ms(&mut seed, 0.1, 0.8))
        } else {
            coarsen_ms(dls + sample_step_ms(&mut seed, 1.5, 11.4))
        };
        let cs = dle;
        let (scs, ce) = if is_https {
            let s = coarsen_ms(cs + sample_step_ms(&mut seed, 2.2, 11.8));
            let e = coarsen_ms(s + sample_step_ms(&mut seed, 9.4, 31.6));
            (s, e)
        } else if is_loopback {
            (0.0, coarsen_ms(cs + sample_step_ms(&mut seed, 0.3, 1.9)))
        } else {
            (0.0, coarsen_ms(cs + sample_step_ms(&mut seed, 1.8, 12.4)))
        };
        let req = coarsen_ms(ce + sample_step_ms(&mut seed, 0.1, 0.6));
        let rs = if is_loopback {
            coarsen_ms(req + sample_step_ms(&mut seed, 0.8, 5.6))
        } else {
            coarsen_ms(req + sample_step_ms(&mut seed, 8.2, 54.7))
        };
        let re = coarsen_ms(rs + sample_step_ms(&mut seed, 0.5, 9.8));
        (fs, dls, dle, cs, scs, ce, req, rs, re)
    } else {
        let fs = sample_step_ms(&mut seed, 0.2, 1.8).max(0.1);
        (fs, fs, fs, fs, 0.0, fs, fs, fs, fs)
    };

    let parse_scale = ((dom_nodes as f64).sqrt() * 1.4).clamp(1.5, 42.0);
    let dom_loading = coarsen_ms(response_start + sample_step_ms(&mut seed, 0.4, 2.6));
    let dom_interactive = coarsen_ms(
        response_end.max(dom_loading) + sample_step_ms(&mut seed, parse_scale, parse_scale + 18.5),
    );
    let dcl_start = coarsen_ms(dom_interactive + sample_step_ms(&mut seed, 0.4, 3.4));
    let dcl_end = coarsen_ms(dcl_start + sample_step_ms(&mut seed, 0.3, 2.6));
    let dom_complete = coarsen_ms(dcl_end + sample_step_ms(&mut seed, 2.1, 24.8));
    let load_start = dom_complete;
    let load_end = coarsen_ms(load_start + sample_step_ms(&mut seed, 0.2, 2.4));

    let fp_gap = (dom_interactive - response_end).max(1.0);
    let first_paint =
        coarsen_ms(response_end + fp_gap * 0.45 + sample_step_ms(&mut seed, 0.1, 1.5));
    let first_contentful_paint =
        coarsen_ms(first_paint + sample_step_ms(&mut seed, 1.2, 9.4)).min(dom_complete);

    let (decoded_body_size, encoded_body_size, transfer_size, response_status) = if is_network {
        let jitter = splitmix64(&mut seed) % 512;
        let decoded = (dom_nodes as u64)
            .saturating_mul(68)
            .saturating_add(384 + jitter);
        let encoded = if is_https {
            ((decoded * 42) / 100).max(240)
        } else {
            decoded
        };
        let header_bytes = 260 + (splitmix64(&mut seed) % 140);
        (decoded, encoded, encoded.saturating_add(header_bytes), 200)
    } else {
        (0, 0, 0, 0)
    };

    NavMetrics {
        next_hop_protocol: proto.to_string(),
        is_https,
        fetch_start,
        domain_lookup_start,
        domain_lookup_end,
        connect_start,
        secure_connection_start,
        connect_end,
        request_start,
        response_start,
        response_end,
        dom_loading,
        dom_interactive,
        dom_content_loaded_event_start: dcl_start,
        dom_content_loaded_event_end: dcl_end,
        dom_complete,
        load_event_start: load_start,
        load_event_end: load_end,
        first_paint,
        first_contentful_paint,
        transfer_size,
        encoded_body_size,
        decoded_body_size,
        response_status,
    }
}

/// Ensure per-navigation [`NavMetrics`] are populated on `PerformanceState`
/// and return a snapshot clone (dropping any `RefCell` borrow immediately).
pub(crate) fn ensure_nav_metrics(
    scope: &mut v8::PinScope,
    perf_obj: v8::Local<v8::Object>,
) -> NavMetrics {
    if let Some(rc) =
        WebIdlStore::clone_rc::<PerformanceState>(scope, perf_obj.into(), InterfaceId::Performance)
    {
        if let Some(existing) = rc.borrow().nav_metrics.clone() {
            return existing;
        }
        let origin = rc.borrow().origin_unix_ms;
        let computed = compute_nav_metrics(scope, origin);
        rc.borrow_mut().nav_metrics = Some(computed.clone());
        return computed;
    }
    let origin = time_origin_for_perf(scope, perf_obj);
    compute_nav_metrics(scope, origin)
}

/// Look up a `PerformanceTiming` attribute offset (ms relative to
/// `navigationStart`) from the page's dynamic [`NavMetrics`] for User Timing
/// L3 (`performance.measure`).
pub(crate) fn lookup_nav_timing_offset(m: &NavMetrics, attr: &str) -> Option<f64> {
    match attr {
        "navigationStart" | "unloadEventStart" | "unloadEventEnd" | "redirectStart"
        | "redirectEnd" => Some(0.0),
        "fetchStart" => Some(m.fetch_start),
        "domainLookupStart" => Some(m.domain_lookup_start),
        "domainLookupEnd" => Some(m.domain_lookup_end),
        "connectStart" => Some(m.connect_start),
        "secureConnectionStart" => Some(m.secure_connection_start),
        "connectEnd" => Some(m.connect_end),
        "requestStart" => Some(m.request_start),
        "responseStart" => Some(m.response_start),
        "responseEnd" => Some(m.response_end),
        "domLoading" => Some(m.dom_loading),
        "domInteractive" => Some(m.dom_interactive),
        "domContentLoadedEventStart" => Some(m.dom_content_loaded_event_start),
        "domContentLoadedEventEnd" => Some(m.dom_content_loaded_event_end),
        "domComplete" => Some(m.dom_complete),
        "loadEventStart" => Some(m.load_event_start),
        "loadEventEnd" => Some(m.load_event_end),
        _ => None,
    }
}
