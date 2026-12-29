//! Native V8 `PaymentRequest` (`447`), `PaymentResponse` (`448`),
//! `PaymentRequestUpdateEvent` (`449`), `PaymentMethodChangeEvent` (`450`),
//! and macOS + SecureContext `ApplePaySession`.

use super::{get_handler_slot, make_rejected_dom_error, make_resolved, set_handler_slot};
use crate::js_runtime::webidl::builder::{
    define_on_global, get_private, require_construct_call, set_private, throw_type_error,
    to_rust_string, try_get_opt_bool, try_get_opt_string, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::events::{current_timestamp, EventExtra, EventState};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_ON_CHANGE: &str = "__chromia_on_change__";
const PRIV_ON_PM_CHANGE: &str = "__chromia_on_pm_change__";
const PRIV_ON_SA_CHANGE: &str = "__chromia_on_sa_change__";
const PRIV_ON_SO_CHANGE: &str = "__chromia_on_so_change__";
const PRIV_PM_NAME: &str = "__chromia_pm_name__";
const PRIV_PM_DETAILS: &str = "__chromia_pm_details__";

struct PaymentRequestState {
    id: String,
    supports_known_method: bool,
}

fn noop_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn null_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn empty_obj_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Object::new(scope).into());
}

macro_rules! handler_pair {
    ($get:ident, $set:ident, $slot:expr) => {
        fn $get<'s>(
            s: &mut v8::PinScope<'s, '_>,
            a: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            rv.set(get_handler_slot(s, a.this(), $slot));
        }
        fn $set<'s>(
            s: &mut v8::PinScope<'s, '_>,
            a: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            set_handler_slot(s, a.this(), $slot, a.get(0));
        }
    };
}

handler_pair!(onchange_get, onchange_set, PRIV_ON_CHANGE);
handler_pair!(onpm_get, onpm_set, PRIV_ON_PM_CHANGE);
handler_pair!(onsa_get, onsa_set, PRIV_ON_SA_CHANGE);
handler_pair!(onso_get, onso_set, PRIV_ON_SO_CHANGE);

fn payment_request_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "PaymentRequest") {
        return;
    }
    let Ok(methods) = v8::Local::<v8::Array>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to construct 'PaymentRequest': At least one payment method is required",
        );
        return;
    };
    if methods.length() == 0 {
        throw_type_error(
            scope,
            "Failed to construct 'PaymentRequest': At least one payment method is required",
        );
        return;
    }
    let Ok(details) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
        throw_type_error(
            scope,
            "Failed to construct 'PaymentRequest': required member total is undefined.",
        );
        return;
    };
    let Ok(total_v) = try_get_prop(scope, details, "total") else {
        return;
    };
    if total_v.is_undefined() || total_v.is_null() {
        throw_type_error(
            scope,
            "Failed to construct 'PaymentRequest': required member total is undefined.",
        );
        return;
    }

    let mut supports_known = false;
    for i in 0..methods.length() {
        let Some(elem) = methods.get_index(scope, i) else {
            return;
        };
        if let Ok(m) = v8::Local::<v8::Object>::try_from(elem) {
            let Ok(sm) = try_get_opt_string(scope, m, "supportedMethods") else {
                return;
            };
            if matches!(sm.as_deref(), Some("https://google.com/pay" | "basic-card")) {
                supports_known = true;
            }
        }
    }

    let Ok(id_opt) = try_get_opt_string(scope, details, "id") else {
        return;
    };
    let id = id_opt.filter(|s| !s.is_empty()).unwrap_or_else(|| {
        let ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("pr-{ns:x}")
    });
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::PaymentRequest,
        PaymentRequestState {
            id,
            supports_known_method: supports_known,
        },
    );
}

fn pr_id_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let id = WebIdlStore::with_state::<PaymentRequestState, _>(
        scope,
        args.this().into(),
        InterfaceId::PaymentRequest,
        |st| st.id.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &id) {
        rv.set(s.into());
    }
}

fn pr_show_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) =
        make_rejected_dom_error(scope, "User closed the Payment Request UI.", "AbortError")
    {
        rv.set(p.into());
    }
}

fn pr_abort_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let u = v8::undefined(scope);
    if let Some(p) = make_resolved(scope, u.into()) {
        rv.set(p.into());
    }
}

fn pr_can_make_payment_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ok = WebIdlStore::with_state::<PaymentRequestState, _>(
        scope,
        args.this().into(),
        InterfaceId::PaymentRequest,
        |st| st.supports_known_method,
    )
    .unwrap_or(false);
    let b = v8::Boolean::new(scope, ok);
    if let Some(p) = make_resolved(scope, b.into()) {
        rv.set(p.into());
    }
}

fn pr_has_enrolled_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let b = v8::Boolean::new(scope, false);
    if let Some(p) = make_resolved(scope, b.into()) {
        rv.set(p.into());
    }
}

fn pr_spc_avail_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(
        scope,
        "unavailable-no-user-verifying-platform-authenticator",
    ) {
        if let Some(p) = make_resolved(scope, s.into()) {
            rv.set(p.into());
        }
    }
}

fn pr_spc_caps_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let obj = v8::Object::new(scope);
    if let Some(p) = make_resolved(scope, obj.into()) {
        rv.set(p.into());
    }
}

fn wrap_payment_event(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    id: InterfaceId,
    event_type: String,
    init: Option<v8::Local<v8::Object>>,
) -> bool {
    let bubbles = match init {
        Some(o) => match try_get_opt_bool(scope, o, "bubbles") {
            Ok(b) => b.unwrap_or(false),
            Err(()) => return false,
        },
        None => false,
    };
    let cancelable = match init {
        Some(o) => match try_get_opt_bool(scope, o, "cancelable") {
            Ok(b) => b.unwrap_or(false),
            Err(()) => return false,
        },
        None => false,
    };
    let composed = match init {
        Some(o) => match try_get_opt_bool(scope, o, "composed") {
            Ok(b) => b.unwrap_or(false),
            Err(()) => return false,
        },
        None => false,
    };
    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        event_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::Base,
    )));
    WebIdlStore::wrap(scope, this, id, state);
    true
}

fn pr_update_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "PaymentRequestUpdateEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'PaymentRequestUpdateEvent': 1 argument required.",
        );
        return;
    }
    let Some(ty) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let init = if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(o) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to construct 'PaymentRequestUpdateEvent': parameter 2 is not of type 'PaymentRequestUpdateEventInit'.",
            );
            return;
        };
        Some(o)
    } else {
        None
    };
    let _ = wrap_payment_event(
        scope,
        args.this(),
        InterfaceId::PaymentRequestUpdateEvent,
        ty,
        init,
    );
}

fn pm_change_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "PaymentMethodChangeEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'PaymentMethodChangeEvent': 1 argument required.",
        );
        return;
    }
    let Some(ty) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let init = if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(o) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to construct 'PaymentMethodChangeEvent': parameter 2 is not of type 'PaymentMethodChangeEventInit'.",
            );
            return;
        };
        Some(o)
    } else {
        None
    };
    let method_name = match init {
        Some(o) => match try_get_opt_string(scope, o, "methodName") {
            Ok(s) => s.unwrap_or_default(),
            Err(()) => return,
        },
        None => String::new(),
    };
    let method_details = match init {
        Some(o) => match try_get_prop(scope, o, "methodDetails") {
            Ok(v) if !v.is_undefined() => v,
            Ok(_) => v8::null(scope).into(),
            Err(()) => return,
        },
        None => v8::null(scope).into(),
    };
    let this = args.this();
    if !wrap_payment_event(scope, this, InterfaceId::PaymentMethodChangeEvent, ty, init) {
        return;
    }
    if let Some(mn) = v8_str(scope, &method_name) {
        set_private(scope, this, PRIV_PM_NAME, mn.into());
    }
    set_private(scope, this, PRIV_PM_DETAILS, method_details);
}

fn pm_method_name_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_PM_NAME).filter(|v| v.is_string()) {
        rv.set(v);
    } else if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

fn pm_method_details_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_PM_DETAILS)
            .filter(|v| !v.is_undefined())
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}

// ---------------------------------------------------------------------------
// macOS + SecureContext `ApplePaySession`
// ---------------------------------------------------------------------------

fn apple_pay_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "ApplePaySession") {
        return;
    }
    let this = args.this();
    let null_v: v8::Local<v8::Value> = v8::null(scope).into();
    for h in [
        "onvalidatemerchant",
        "onpaymentauthorized",
        "onpaymentmethodselected",
        "onshippingcontactselected",
        "onshippingmethodselected",
        "oncouponcodechanged",
        "oncancel",
    ] {
        if let Some(k) = v8_str(scope, h) {
            let _ = this.set(scope, k.into(), null_v);
        }
    }
}

fn ap_can_make_payments_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(true);
}

fn ap_promise_false_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let f = v8::Boolean::new(scope, false);
    if let Some(p) = make_resolved(scope, f.into()) {
        rv.set(p.into());
    }
}

fn ap_supports_version_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = args.get(0).number_value(scope).unwrap_or(0.0);
    rv.set_bool((1.0..=14.0).contains(&v));
}

fn add_tmpl_static(
    scope: &mut v8::PinScope,
    tmpl: v8::Local<v8::FunctionTemplate>,
    name: &str,
    len: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    if let Some(k) = v8_str(scope, name) {
        let sf = v8::FunctionTemplate::builder(cb)
            .length(len)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope);
        sf.set_class_name(k);
        tmpl.set_with_attr(k.into(), sf.into(), v8::PropertyAttribute::NONE);
    }
}

struct ApplePayCtorTemplate(v8::Global<v8::FunctionTemplate>);

pub(super) fn install_apple_pay_session(scope: &mut v8::PinScope) {
    let tmpl = if let Some(existing) = scope
        .get_slot::<ApplePayCtorTemplate>()
        .map(|t| t.0.clone())
    {
        v8::Local::new(scope, &existing)
    } else {
        let t = v8::FunctionTemplate::builder(apple_pay_ctor)
            .length(2)
            .build(scope);
        if let Some(n) = v8_str(scope, "ApplePaySession") {
            t.set_class_name(n);
            let tag = v8::Symbol::get_to_string_tag(scope);
            t.prototype_template(scope).set_with_attr(
                tag.into(),
                n.into(),
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
            );
        }
        for m in [
            "begin",
            "abort",
            "completeMerchantValidation",
            "completePayment",
            "completePaymentMethodSelection",
            "completeShippingContactSelection",
            "completeShippingMethodSelection",
            "completeCouponCodeChange",
            "addEventListener",
            "removeEventListener",
        ] {
            if let Some(k) = v8_str(scope, m) {
                let mf = v8::FunctionTemplate::builder(noop_cb)
                    .length(0)
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .build(scope);
                mf.set_class_name(k);
                t.prototype_template(scope).set_with_attr(
                    k.into(),
                    mf.into(),
                    v8::PropertyAttribute::NONE,
                );
            }
        }
        for (c_name, c_val) in [
            ("STATUS_SUCCESS", 0u32),
            ("STATUS_FAILURE", 1),
            ("STATUS_INVALID_BILLING_POSTAL_ADDRESS", 2),
            ("STATUS_INVALID_SHIPPING_POSTAL_ADDRESS", 3),
            ("STATUS_INVALID_SHIPPING_CONTACT", 4),
            ("STATUS_PIN_REQUIRED", 5),
            ("STATUS_PIN_INCORRECT", 6),
            ("STATUS_PIN_LOCKOUT", 7),
        ] {
            if let Some(k) = v8_str(scope, c_name) {
                let v = v8::Integer::new_from_unsigned(scope, c_val);
                t.set_with_attr(
                    k.into(),
                    v.into(),
                    v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
                );
            }
        }
        add_tmpl_static(scope, t, "canMakePayments", 0, ap_can_make_payments_cb);
        add_tmpl_static(
            scope,
            t,
            "canMakePaymentsWithActiveCard",
            1,
            ap_promise_false_cb,
        );
        add_tmpl_static(scope, t, "openPaymentSetup", 1, ap_promise_false_cb);
        add_tmpl_static(scope, t, "supportsVersion", 1, ap_supports_version_cb);
        scope.set_slot(ApplePayCtorTemplate(v8::Global::new(scope, t)));
        t
    };
    if let Some(ctor) = tmpl.get_function(scope) {
        define_on_global(scope, "ApplePaySession", ctor.into());
    }
}

pub(super) fn install_templates(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::PaymentRequest, payment_request_ctor, 1)
        .inherit(InterfaceId::EventTarget)
        .getter("id", pr_id_get)
        .getter("shippingAddress", null_cb)
        .getter("shippingOption", null_cb)
        .getter("shippingType", null_cb)
        .getter_setter("onpaymentmethodchange", onpm_get, onpm_set)
        .getter_setter("onshippingaddresschange", onsa_get, onsa_set)
        .getter_setter("onshippingoptionchange", onso_get, onso_set)
        .method("show", pr_show_cb, 0)
        .method("abort", pr_abort_cb, 0)
        .method("canMakePayment", pr_can_make_payment_cb, 0)
        .method("hasEnrolledInstrument", pr_has_enrolled_cb, 0)
        .static_method("securePaymentConfirmationAvailability", pr_spc_avail_cb, 0)
        .static_method(
            "getSecurePaymentConfirmationCapabilities",
            pr_spc_caps_cb,
            0,
        )
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::PaymentResponse)
        .inherit(InterfaceId::EventTarget)
        .getter("requestId", null_cb)
        .getter("methodName", null_cb)
        .getter("details", null_cb)
        .getter("shippingAddress", null_cb)
        .getter("shippingOption", null_cb)
        .getter("payerName", null_cb)
        .getter("payerEmail", null_cb)
        .getter("payerPhone", null_cb)
        .getter_setter("onpayerdetailchange", onchange_get, onchange_set)
        .method("complete", pr_abort_cb, 0)
        .method("retry", pr_abort_cb, 0)
        .method("toJSON", empty_obj_cb, 0)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::PaymentRequestUpdateEvent,
        pr_update_event_ctor,
        1,
    )
    .inherit(InterfaceId::Event)
    .method("updateWith", noop_cb, 1)
    .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::PaymentMethodChangeEvent,
        pm_change_event_ctor,
        1,
    )
    .inherit(InterfaceId::PaymentRequestUpdateEvent)
    .getter("methodName", pm_method_name_get)
    .getter("methodDetails", pm_method_details_get)
    .finish();
}
