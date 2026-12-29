//! Native V8 `[Exposed=(Window,Worker)]` Wave 5 `Event` subclasses:
//! - `ProgressEvent` (WHATWG XHR §6)
//! - `CloseEvent` (WHATWG WebSockets §9.3)
//! - `SecurityPolicyViolationEvent` (W3C CSP3 §5.4.1)

use super::shared::{
    get_priv_bool, get_priv_f64, get_priv_str, get_priv_u32, parse_ctor_args,
    parse_event_init_flags, set_priv_bool, set_priv_f64, set_priv_str, set_priv_u32,
    try_get_opt_finite_f64, wrap_event_state,
};
use crate::js_runtime::webidl::builder::{
    throw_type_error, try_get_opt_bool, try_get_opt_string, try_get_opt_u32, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::InterfaceId;
use deno_core::v8;

// ProgressEvent private slots
const PRIV_PE_LEN_COMP: &str = "__bo_pe_len_comp__";
const PRIV_PE_LOADED: &str = "__bo_pe_loaded__";
const PRIV_PE_TOTAL: &str = "__bo_pe_total__";

// CloseEvent private slots
const PRIV_CE_WAS_CLEAN: &str = "__bo_ce_was_clean__";
const PRIV_CE_CODE: &str = "__bo_ce_code__";
const PRIV_CE_REASON: &str = "__bo_ce_reason__";

// SecurityPolicyViolationEvent private slots
const PRIV_SPV_DOCUMENT_URI: &str = "__bo_spv_document_uri__";
const PRIV_SPV_REFERRER: &str = "__bo_spv_referrer__";
const PRIV_SPV_BLOCKED_URI: &str = "__bo_spv_blocked_uri__";
const PRIV_SPV_VIOLATED_DIR: &str = "__bo_spv_violated_dir__";
const PRIV_SPV_EFFECTIVE_DIR: &str = "__bo_spv_effective_dir__";
const PRIV_SPV_ORIGINAL_POLICY: &str = "__bo_spv_original_policy__";
const PRIV_SPV_DISPOSITION: &str = "__bo_spv_disposition__";
const PRIV_SPV_SOURCE_FILE: &str = "__bo_spv_source_file__";
const PRIV_SPV_STATUS_CODE: &str = "__bo_spv_status_code__";
const PRIV_SPV_LINE_NUMBER: &str = "__bo_spv_line_number__";
const PRIV_SPV_COLUMN_NUMBER: &str = "__bo_spv_column_number__";
const PRIV_SPV_SAMPLE: &str = "__bo_spv_sample__";

// ---------------------------------------------------------------------------
// ProgressEvent
// ---------------------------------------------------------------------------

fn progress_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "ProgressEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let mut length_computable = false;
    let mut loaded = 0.0f64;
    let mut total = 0.0f64;
    if let Some(d) = dict {
        let Ok(lc) = try_get_opt_bool(scope, d, "lengthComputable") else {
            return;
        };
        length_computable = lc.unwrap_or(false);
        let Ok(ld) = try_get_opt_finite_f64(
            scope,
            d,
            "loaded",
            0.0,
            "Failed to construct 'ProgressEvent': Failed to read the 'loaded' property from 'ProgressEventInit'",
        ) else {
            return;
        };
        loaded = ld;
        let Ok(tt) = try_get_opt_finite_f64(
            scope,
            d,
            "total",
            0.0,
            "Failed to construct 'ProgressEvent': Failed to read the 'total' property from 'ProgressEventInit'",
        ) else {
            return;
        };
        total = tt;
    }
    let this = args.this();
    set_priv_bool(scope, this, PRIV_PE_LEN_COMP, length_computable);
    set_priv_f64(scope, this, PRIV_PE_LOADED, loaded);
    set_priv_f64(scope, this, PRIV_PE_TOTAL, total);
    wrap_event_state(
        scope,
        this,
        InterfaceId::ProgressEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn pe_get_length_computable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(get_priv_bool(scope, args.this(), PRIV_PE_LEN_COMP, false));
}

fn pe_get_loaded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_PE_LOADED, 0.0));
}

fn pe_get_total<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_PE_TOTAL, 0.0));
}

// ---------------------------------------------------------------------------
// CloseEvent
// ---------------------------------------------------------------------------

fn close_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "CloseEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let mut was_clean = false;
    let mut code = 0u16;
    let mut reason = String::new();
    if let Some(d) = dict {
        let Ok(wc) = try_get_opt_bool(scope, d, "wasClean") else {
            return;
        };
        was_clean = wc.unwrap_or(false);
        let Ok(c) = try_get_opt_u32(scope, d, "code") else {
            return;
        };
        code = c.unwrap_or(0) as u16;
        let Ok(r) = try_get_opt_string(scope, d, "reason") else {
            return;
        };
        if let Some(rs) = r {
            reason = rs;
        }
    }
    let this = args.this();
    set_priv_bool(scope, this, PRIV_CE_WAS_CLEAN, was_clean);
    set_priv_u32(scope, this, PRIV_CE_CODE, u32::from(code));
    set_priv_str(scope, this, PRIV_CE_REASON, &reason);
    wrap_event_state(
        scope,
        this,
        InterfaceId::CloseEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn ce_get_was_clean<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(get_priv_bool(scope, args.this(), PRIV_CE_WAS_CLEAN, false));
}

fn ce_get_code<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(get_priv_u32(scope, args.this(), PRIV_CE_CODE, 0));
}

fn ce_get_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_CE_REASON, "");
    rv.set(val);
}

// ---------------------------------------------------------------------------
// SecurityPolicyViolationEvent
// ---------------------------------------------------------------------------

fn spv_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "SecurityPolicyViolationEvent", 1)
    else {
        return;
    };
    let Ok((_bubbles, cancelable, _composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    // Chrome/Blink always initializes SecurityPolicyViolationEvent with
    // `bubbles = true` and `composed = true` (W3C CSP3 §5.4.1).
    let mut document_uri = String::new();
    let mut referrer = String::new();
    let mut blocked_uri = String::new();
    let mut violated_directive = String::new();
    let mut effective_directive = String::new();
    let mut original_policy = String::new();
    let mut disposition = "enforce".to_string();
    let mut source_file = String::new();
    let mut status_code = 0u16;
    let mut line_number = 0u32;
    let mut column_number = 0u32;
    let mut sample = String::new();

    if let Some(d) = dict {
        let Ok(v) = try_get_opt_string(scope, d, "documentURI") else {
            return;
        };
        if let Some(s) = v {
            document_uri = s;
        }
        let Ok(v) = try_get_opt_string(scope, d, "referrer") else {
            return;
        };
        if let Some(s) = v {
            referrer = s;
        }
        let Ok(v) = try_get_opt_string(scope, d, "blockedURI") else {
            return;
        };
        if let Some(s) = v {
            blocked_uri = s;
        }
        let Ok(v) = try_get_opt_string(scope, d, "violatedDirective") else {
            return;
        };
        if let Some(s) = v {
            violated_directive = s;
        }
        let Ok(v) = try_get_opt_string(scope, d, "effectiveDirective") else {
            return;
        };
        if let Some(s) = v {
            effective_directive = s;
        }
        let Ok(v) = try_get_opt_string(scope, d, "originalPolicy") else {
            return;
        };
        if let Some(s) = v {
            original_policy = s;
        }
        let Ok(v) = try_get_opt_string(scope, d, "disposition") else {
            return;
        };
        if let Some(s) = v {
            if s != "enforce" && s != "report" {
                throw_type_error(
                    scope,
                    &format!(
                        "Failed to construct 'SecurityPolicyViolationEvent': Failed to read the \
                         'disposition' property from 'SecurityPolicyViolationEventInit': The \
                         provided value '{s}' is not a valid enum value of type \
                         SecurityPolicyViolationEventDisposition."
                    ),
                );
                return;
            }
            disposition = s;
        }
        let Ok(v) = try_get_opt_string(scope, d, "sourceFile") else {
            return;
        };
        if let Some(s) = v {
            source_file = s;
        }
        let Ok(v) = try_get_opt_u32(scope, d, "statusCode") else {
            return;
        };
        status_code = v.unwrap_or(0) as u16;
        let Ok(v) = try_get_opt_u32(scope, d, "lineNumber") else {
            return;
        };
        line_number = v.unwrap_or(0);
        let Ok(v) = try_get_opt_u32(scope, d, "columnNumber") else {
            return;
        };
        column_number = v.unwrap_or(0);
        let Ok(v) = try_get_opt_string(scope, d, "sample") else {
            return;
        };
        if let Some(s) = v {
            sample = s;
        }
    }

    let this = args.this();
    set_priv_str(scope, this, PRIV_SPV_DOCUMENT_URI, &document_uri);
    set_priv_str(scope, this, PRIV_SPV_REFERRER, &referrer);
    set_priv_str(scope, this, PRIV_SPV_BLOCKED_URI, &blocked_uri);
    set_priv_str(scope, this, PRIV_SPV_VIOLATED_DIR, &violated_directive);
    set_priv_str(scope, this, PRIV_SPV_EFFECTIVE_DIR, &effective_directive);
    set_priv_str(scope, this, PRIV_SPV_ORIGINAL_POLICY, &original_policy);
    set_priv_str(scope, this, PRIV_SPV_DISPOSITION, &disposition);
    set_priv_str(scope, this, PRIV_SPV_SOURCE_FILE, &source_file);
    set_priv_u32(scope, this, PRIV_SPV_STATUS_CODE, u32::from(status_code));
    set_priv_u32(scope, this, PRIV_SPV_LINE_NUMBER, line_number);
    set_priv_u32(scope, this, PRIV_SPV_COLUMN_NUMBER, column_number);
    set_priv_str(scope, this, PRIV_SPV_SAMPLE, &sample);

    wrap_event_state(
        scope,
        this,
        InterfaceId::SecurityPolicyViolationEvent,
        event_type,
        true,
        cancelable,
        true,
    );
}

fn spv_get_document_uri<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_SPV_DOCUMENT_URI, "");
    rv.set(val);
}

fn spv_get_referrer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_SPV_REFERRER, "");
    rv.set(val);
}

fn spv_get_blocked_uri<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_SPV_BLOCKED_URI, "");
    rv.set(val);
}

fn spv_get_violated_directive<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_SPV_VIOLATED_DIR, "");
    rv.set(val);
}

fn spv_get_effective_directive<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_SPV_EFFECTIVE_DIR, "");
    rv.set(val);
}

fn spv_get_original_policy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_SPV_ORIGINAL_POLICY, "");
    rv.set(val);
}

fn spv_get_disposition<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_SPV_DISPOSITION, "enforce");
    rv.set(val);
}

fn spv_get_source_file<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_SPV_SOURCE_FILE, "");
    rv.set(val);
}

fn spv_get_status_code<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(get_priv_u32(scope, args.this(), PRIV_SPV_STATUS_CODE, 0));
}

fn spv_get_line_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(get_priv_u32(scope, args.this(), PRIV_SPV_LINE_NUMBER, 0));
}

fn spv_get_column_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(get_priv_u32(scope, args.this(), PRIV_SPV_COLUMN_NUMBER, 0));
}

fn spv_get_sample<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_SPV_SAMPLE, "");
    rv.set(val);
}

/// Install `[Exposed=(Window,Worker)]` event interfaces in both Window and
/// Worker realms.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::ProgressEvent, progress_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("lengthComputable", pe_get_length_computable)
        .getter("loaded", pe_get_loaded)
        .getter("total", pe_get_total)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::CloseEvent, close_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("wasClean", ce_get_was_clean)
        .getter("code", ce_get_code)
        .getter("reason", ce_get_reason)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::SecurityPolicyViolationEvent,
        spv_event_ctor,
        1,
    )
    .inherit(InterfaceId::Event)
    .getter("documentURI", spv_get_document_uri)
    .getter("referrer", spv_get_referrer)
    .getter("blockedURI", spv_get_blocked_uri)
    .getter("violatedDirective", spv_get_violated_directive)
    .getter("effectiveDirective", spv_get_effective_directive)
    .getter("originalPolicy", spv_get_original_policy)
    .getter("disposition", spv_get_disposition)
    .getter("sourceFile", spv_get_source_file)
    .getter("statusCode", spv_get_status_code)
    .getter("lineNumber", spv_get_line_number)
    .getter("columnNumber", spv_get_column_number)
    .getter("sample", spv_get_sample)
    .finish();
}
