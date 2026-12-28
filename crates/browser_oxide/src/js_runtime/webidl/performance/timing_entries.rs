//! Native `PerformanceResourceTiming` and `PerformanceNavigationTiming`
//! bindings (W3C Resource Timing Level 2 & Navigation Timing Level 2).

use super::entries::{
    populate_base_json, set_json_f64, set_json_str, set_json_u64, with_entry, ResourceTimingData,
};
use crate::js_runtime::webidl::builder::{v8_str, InterfaceBuilder};
use crate::js_runtime::webidl::store::InterfaceId;
use deno_core::v8;

/// Register `PerformanceResourceTiming` and (on Window) `PerformanceNavigationTiming`.
pub(crate) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::PerformanceResourceTiming)
        .inherit(InterfaceId::PerformanceEntry)
        .getter("initiatorType", res_initiator_type_get)
        .getter("deliveryType", res_delivery_type_get)
        .getter("nextHopProtocol", res_next_hop_protocol_get)
        .getter("workerStart", res_worker_start_get)
        .getter("redirectStart", res_redirect_start_get)
        .getter("redirectEnd", res_redirect_end_get)
        .getter("fetchStart", res_fetch_start_get)
        .getter("domainLookupStart", res_dns_start_get)
        .getter("domainLookupEnd", res_dns_end_get)
        .getter("connectStart", res_connect_start_get)
        .getter("connectEnd", res_connect_end_get)
        .getter("secureConnectionStart", res_secure_connect_start_get)
        .getter("requestStart", res_request_start_get)
        .getter("responseStart", res_response_start_get)
        .getter("responseEnd", res_response_end_get)
        .getter("transferSize", res_transfer_size_get)
        .getter("encodedBodySize", res_encoded_body_size_get)
        .getter("decodedBodySize", res_decoded_body_size_get)
        .getter("serverTiming", res_server_timing_get)
        .getter("responseStatus", res_response_status_get)
        .getter("finalResponseHeadersStart", res_final_headers_start_get)
        .getter("firstInterimResponseStart", res_first_interim_start_get)
        .getter("workerRouterEvaluationStart", res_zero_f64_get)
        .getter("workerCacheLookupStart", res_zero_f64_get)
        .getter("workerMatchedSourceType", res_empty_str_get)
        .getter("workerFinalSourceType", res_empty_str_get)
        .getter("renderBlockingStatus", res_render_blocking_get)
        .getter("contentType", res_content_type_get)
        .method("toJSON", res_to_json_cb, 0)
        .finish();

    if !is_worker {
        InterfaceBuilder::illegal_constructor(scope, InterfaceId::PerformanceNavigationTiming)
            .inherit(InterfaceId::PerformanceResourceTiming)
            .getter("unloadEventStart", nav_unload_start_get)
            .getter("unloadEventEnd", nav_unload_end_get)
            .getter("domInteractive", nav_dom_interactive_get)
            .getter("domContentLoadedEventStart", nav_dcl_start_get)
            .getter("domContentLoadedEventEnd", nav_dcl_end_get)
            .getter("domComplete", nav_dom_complete_get)
            .getter("loadEventStart", nav_load_start_get)
            .getter("loadEventEnd", nav_load_end_get)
            .getter("type", nav_type_get)
            .getter("redirectCount", nav_redirect_count_get)
            .getter("criticalCHRestart", nav_critical_ch_restart_get)
            .getter("activationStart", nav_activation_start_get)
            .getter("confidence", nav_null_get)
            .getter("notRestoredReasons", nav_null_get)
            .method("toJSON", nav_to_json_cb, 0)
            .finish();
    }
}

fn populate_resource_json(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    r: &ResourceTimingData,
) {
    set_json_str(scope, obj, "initiatorType", &r.initiator_type);
    set_json_str(scope, obj, "deliveryType", &r.delivery_type);
    set_json_str(scope, obj, "nextHopProtocol", &r.next_hop_protocol);
    set_json_str(
        scope,
        obj,
        "renderBlockingStatus",
        &r.render_blocking_status,
    );
    set_json_str(scope, obj, "contentType", &r.content_type);
    set_json_f64(scope, obj, "workerStart", r.worker_start);
    set_json_f64(scope, obj, "redirectStart", r.redirect_start);
    set_json_f64(scope, obj, "redirectEnd", r.redirect_end);
    set_json_f64(scope, obj, "fetchStart", r.fetch_start);
    set_json_f64(scope, obj, "domainLookupStart", r.domain_lookup_start);
    set_json_f64(scope, obj, "domainLookupEnd", r.domain_lookup_end);
    set_json_f64(scope, obj, "connectStart", r.connect_start);
    set_json_f64(
        scope,
        obj,
        "secureConnectionStart",
        r.secure_connection_start,
    );
    set_json_f64(scope, obj, "connectEnd", r.connect_end);
    set_json_f64(scope, obj, "requestStart", r.request_start);
    set_json_f64(
        scope,
        obj,
        "finalResponseHeadersStart",
        r.final_response_headers_start,
    );
    set_json_f64(
        scope,
        obj,
        "firstInterimResponseStart",
        r.first_interim_response_start,
    );
    set_json_f64(scope, obj, "responseStart", r.response_start);
    set_json_f64(scope, obj, "responseEnd", r.response_end);
    set_json_u64(scope, obj, "transferSize", r.transfer_size);
    set_json_u64(scope, obj, "encodedBodySize", r.encoded_body_size);
    set_json_u64(scope, obj, "decodedBodySize", r.decoded_body_size);
    set_json_u64(scope, obj, "responseStatus", u64::from(r.response_status));
    if let Some(key) = v8_str(scope, "serverTiming") {
        let empty = v8::Array::new(scope, 0);
        obj.set(scope, key.into(), empty.into());
    }
}

fn res_to_json_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(data) = with_entry(scope, &args, Clone::clone) else {
        return;
    };
    let obj = v8::Object::new(scope);
    populate_base_json(scope, obj, &data);
    if let Some(ref res) = data.resource {
        populate_resource_json(scope, obj, res);
    }
    rv.set(obj.into());
}

fn nav_to_json_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(data) = with_entry(scope, &args, Clone::clone) else {
        return;
    };
    let obj = v8::Object::new(scope);
    populate_base_json(scope, obj, &data);
    if let Some(ref res) = data.resource {
        populate_resource_json(scope, obj, res);
    }
    if let Some(ref nav) = data.navigation {
        set_json_f64(scope, obj, "unloadEventStart", nav.unload_event_start);
        set_json_f64(scope, obj, "unloadEventEnd", nav.unload_event_end);
        set_json_f64(scope, obj, "domInteractive", nav.dom_interactive);
        set_json_f64(
            scope,
            obj,
            "domContentLoadedEventStart",
            nav.dom_content_loaded_event_start,
        );
        set_json_f64(
            scope,
            obj,
            "domContentLoadedEventEnd",
            nav.dom_content_loaded_event_end,
        );
        set_json_f64(scope, obj, "domComplete", nav.dom_complete);
        set_json_f64(scope, obj, "loadEventStart", nav.load_event_start);
        set_json_f64(scope, obj, "loadEventEnd", nav.load_event_end);
        set_json_str(scope, obj, "type", &nav.nav_type);
        set_json_u64(scope, obj, "redirectCount", u64::from(nav.redirect_count));
        set_json_f64(scope, obj, "activationStart", nav.activation_start);
        set_json_f64(scope, obj, "criticalCHRestart", nav.critical_ch_restart);
    }
    rv.set(obj.into());
}

macro_rules! res_str_getter {
    ($fn_name:ident, $field:ident) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            if let Some(s) = with_entry(scope, &args, |d| {
                d.resource
                    .as_ref()
                    .map(|r| r.$field.clone())
                    .unwrap_or_default()
            }) {
                if let Some(v) = v8_str(scope, &s) {
                    rv.set(v.into());
                }
            }
        }
    };
}

macro_rules! res_f64_getter {
    ($fn_name:ident, $field:ident) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let v = with_entry(scope, &args, |d| {
                d.resource.as_ref().map(|r| r.$field).unwrap_or(0.0)
            })
            .unwrap_or(0.0);
            rv.set_double(v);
        }
    };
}

macro_rules! res_u64_getter {
    ($fn_name:ident, $field:ident) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let v = with_entry(scope, &args, |d| {
                d.resource.as_ref().map(|r| r.$field as f64).unwrap_or(0.0)
            })
            .unwrap_or(0.0);
            rv.set_double(v);
        }
    };
}

res_str_getter!(res_initiator_type_get, initiator_type);
res_str_getter!(res_delivery_type_get, delivery_type);
res_str_getter!(res_next_hop_protocol_get, next_hop_protocol);
res_str_getter!(res_render_blocking_get, render_blocking_status);
res_str_getter!(res_content_type_get, content_type);
res_f64_getter!(res_worker_start_get, worker_start);
res_f64_getter!(res_redirect_start_get, redirect_start);
res_f64_getter!(res_redirect_end_get, redirect_end);
res_f64_getter!(res_fetch_start_get, fetch_start);
res_f64_getter!(res_dns_start_get, domain_lookup_start);
res_f64_getter!(res_dns_end_get, domain_lookup_end);
res_f64_getter!(res_connect_start_get, connect_start);
res_f64_getter!(res_connect_end_get, connect_end);
res_f64_getter!(res_secure_connect_start_get, secure_connection_start);
res_f64_getter!(res_request_start_get, request_start);
res_f64_getter!(res_final_headers_start_get, final_response_headers_start);
res_f64_getter!(res_first_interim_start_get, first_interim_response_start);
res_f64_getter!(res_response_start_get, response_start);
res_f64_getter!(res_response_end_get, response_end);
res_u64_getter!(res_transfer_size_get, transfer_size);
res_u64_getter!(res_encoded_body_size_get, encoded_body_size);
res_u64_getter!(res_decoded_body_size_get, decoded_body_size);
res_u64_getter!(res_response_status_get, response_status);

fn res_server_timing_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Array::new(scope, 0).into());
}

fn res_zero_f64_get<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(0.0);
}

fn res_empty_str_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = v8_str(scope, "") {
        rv.set(v.into());
    }
}

macro_rules! nav_f64_getter {
    ($fn_name:ident, $field:ident) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let v = with_entry(scope, &args, |d| {
                d.navigation.as_ref().map(|n| n.$field).unwrap_or(0.0)
            })
            .unwrap_or(0.0);
            rv.set_double(v);
        }
    };
}

nav_f64_getter!(nav_unload_start_get, unload_event_start);
nav_f64_getter!(nav_unload_end_get, unload_event_end);
nav_f64_getter!(nav_dom_interactive_get, dom_interactive);
nav_f64_getter!(nav_dcl_start_get, dom_content_loaded_event_start);
nav_f64_getter!(nav_dcl_end_get, dom_content_loaded_event_end);
nav_f64_getter!(nav_dom_complete_get, dom_complete);
nav_f64_getter!(nav_load_start_get, load_event_start);
nav_f64_getter!(nav_load_end_get, load_event_end);
nav_f64_getter!(nav_activation_start_get, activation_start);
nav_f64_getter!(nav_critical_ch_restart_get, critical_ch_restart);

fn nav_type_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let s = with_entry(scope, &args, |d| {
        d.navigation
            .as_ref()
            .map(|n| n.nav_type.clone())
            .unwrap_or_else(|| "navigate".to_string())
    })
    .unwrap_or_else(|| "navigate".to_string());
    if let Some(v) = v8_str(scope, &s) {
        rv.set(v.into());
    }
}

fn nav_redirect_count_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = with_entry(scope, &args, |d| {
        d.navigation
            .as_ref()
            .map(|n| u32::from(n.redirect_count))
            .unwrap_or(0)
    })
    .unwrap_or(0);
    rv.set_uint32(v);
}

fn nav_null_get<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}
