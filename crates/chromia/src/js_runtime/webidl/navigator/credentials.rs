//! Native V8 implementations of WebAuthn & FedCM interfaces (`475..=482`):
//! `Credential`, `CredentialsContainer`, `PublicKeyCredential`,
//! `AuthenticatorResponse`, `AuthenticatorAttestationResponse`,
//! `AuthenticatorAssertionResponse`, `IdentityCredential`, and
//! `IdentityProvider`.

use super::shared::{
    reject_dom_error, reject_type_error, resolve_undef, resolve_val, with_profile,
};
use crate::js_runtime::webidl::builder::{
    get_prop, make_rejected_promise, throw_type_error, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

struct CredentialState {
    id: String,
    cred_type: String,
}
struct CredentialsContainerState;
struct AuthenticatorResponseState;

// ---------------------------------------------------------------------------
// Delayed DOMException rejection via Promise executor + realm `setTimeout`
// (zero ref'd timers at install time, zero `v8::Global` roots)
// ---------------------------------------------------------------------------

fn delayed_reject_fire_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(pair) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(rej_fn) = pair
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let reason = pair
        .get_index(scope, 1)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let undef = v8::undefined(scope);
    let _ = rej_fn.call(scope, undef.into(), &[reason]);
}

fn delayed_reject_exec_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let rej_val = args.get(1);
    let Ok(cfg) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let reason = cfg
        .get_index(scope, 0)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let delay_val = cfg
        .get_index(scope, 1)
        .unwrap_or_else(|| v8::Integer::new(scope, 120).into());
    let global = scope.get_current_context().global(scope);
    let set_timeout = get_prop(scope, global, "setTimeout")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    if let Some(st_fn) = set_timeout {
        let pair = v8::Array::new(scope, 2);
        pair.set_index(scope, 0, rej_val);
        pair.set_index(scope, 1, reason);
        if let Some(cb) = v8::Function::builder(delayed_reject_fire_cb)
            .length(0)
            .data(pair.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            v8::tc_scope!(let tc, scope);
            if st_fn
                .call(tc, global.into(), &[cb.into(), delay_val])
                .is_some()
            {
                return;
            }
        }
    }
    if let Ok(rej_fn) = v8::Local::<v8::Function>::try_from(rej_val) {
        let undef = v8::undefined(scope);
        let _ = rej_fn.call(scope, undef.into(), &[reason]);
    }
}

fn reject_dom_after_delay<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
    name: &str,
    delay_ms: i32,
) -> Option<v8::Local<'s, v8::Value>> {
    let reason: v8::Local<v8::Value> = new_dom_exception(scope, msg, name)
        .map(Into::into)
        .or_else(|| v8_str(scope, msg).map(|s| v8::Exception::error(scope, s)))?;
    let global = scope.get_current_context().global(scope);
    let promise_ctor = get_prop(scope, global, "Promise")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let Some(p_ctor) = promise_ctor else {
        return make_rejected_promise(scope, reason).map(Into::into);
    };
    let cfg = v8::Array::new(scope, 2);
    cfg.set_index(scope, 0, reason);
    let d = v8::Integer::new(scope, delay_ms);
    cfg.set_index(scope, 1, d.into());
    let exec_fn = v8::Function::builder(delayed_reject_exec_cb)
        .length(2)
        .data(cfg.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    p_ctor
        .new_instance(scope, &[exec_fn.into()])
        .map(Into::into)
        .or_else(|| make_rejected_promise(scope, reason).map(Into::into))
}

// ---------------------------------------------------------------------------
// Credential (475) & CredentialsContainer (476)
// ---------------------------------------------------------------------------

pub(super) fn new_credentials_container<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::CredentialsContainer,
        CredentialsContainerState,
    )
}

fn cred_get_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<CredentialState, _>(
        scope,
        args.this().into(),
        InterfaceId::Credential,
        |st| st.id.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn cred_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<CredentialState, _>(
        scope,
        args.this().into(),
        InterfaceId::Credential,
        |st| st.cred_type.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn cred_is_conditional_mediation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let cond = with_profile(scope, |opt| {
        opt.map(|p| p.conditional_mediation).unwrap_or(true)
    });
    let b = v8::Boolean::new(scope, cond);
    if let Some(p) = resolve_val(scope, b.into()) {
        rv.set(p.into());
    }
}

fn cc_create<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::CredentialsContainer) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        if let Some(p) = reject_type_error(
            scope,
            "Failed to execute 'create' on 'CredentialsContainer': 1 argument required.",
        ) {
            rv.set(p.into());
        }
        return;
    };
    let has_pk = {
        v8::tc_scope!(let tc, scope);
        let res = try_get_prop(tc, opts, "publicKey");
        if tc.has_caught() {
            if let Some(exc) = tc.exception() {
                if let Some(p) = make_rejected_promise(tc, exc) {
                    rv.set(p.into());
                }
            }
            return;
        }
        res.ok().is_some_and(|v| v.boolean_value(tc))
    };
    if has_pk {
        if let Some(p) = reject_dom_after_delay(
            scope,
            "The operation either timed out or was not allowed; see https://www.w3.org/TR/webauthn-2/#sctn-privacy-considerations-client.",
            "NotAllowedError",
            120,
        ) {
            rv.set(p);
        }
        return;
    }
    let n = v8::null(scope);
    if let Some(p) = resolve_val(scope, n.into()) {
        rv.set(p.into());
    }
}

fn cc_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::CredentialsContainer) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) {
        let (has_identity, has_pk) = {
            v8::tc_scope!(let tc, scope);
            let id_v = try_get_prop(tc, opts, "identity");
            if tc.has_caught() {
                if let Some(exc) = tc.exception() {
                    if let Some(p) = make_rejected_promise(tc, exc) {
                        rv.set(p.into());
                    }
                }
                return;
            }
            let pk_v = try_get_prop(tc, opts, "publicKey");
            if tc.has_caught() {
                if let Some(exc) = tc.exception() {
                    if let Some(p) = make_rejected_promise(tc, exc) {
                        rv.set(p.into());
                    }
                }
                return;
            }
            (
                id_v.ok().is_some_and(|v| v.boolean_value(tc)),
                pk_v.ok().is_some_and(|v| v.boolean_value(tc)),
            )
        };
        if has_identity {
            if let Some(p) = reject_dom_after_delay(
                scope,
                "User declined or no eligible accounts.",
                "NotAllowedError",
                200,
            ) {
                rv.set(p);
            }
            return;
        }
        if has_pk {
            if let Some(p) = reject_dom_after_delay(
                scope,
                "The operation either timed out or was not allowed; see https://www.w3.org/TR/webauthn-2/#sctn-privacy-considerations-client.",
                "NotAllowedError",
                120,
            ) {
                rv.set(p);
            }
            return;
        }
    }
    let n = v8::null(scope);
    if let Some(p) = resolve_val(scope, n.into()) {
        rv.set(p.into());
    }
}

fn cc_resolve_undef<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::CredentialsContainer) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = resolve_undef(scope) {
        rv.set(p.into());
    }
}

// ---------------------------------------------------------------------------
// PublicKeyCredential (477), Authenticator* (478..=480), Identity* (481..=482)
// ---------------------------------------------------------------------------

fn pkc_is_uvpaa<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let uvpa = with_profile(scope, |opt| {
        opt.map(|p| p.has_platform_authenticator).unwrap_or(false)
    });
    let b = v8::Boolean::new(scope, uvpa);
    if let Some(p) = resolve_val(scope, b.into()) {
        rv.set(p.into());
    }
}

fn pkc_get_client_capabilities<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let (uvpa, cond) = with_profile(scope, |opt| {
        opt.map(|p| (p.has_platform_authenticator, p.conditional_mediation))
            .unwrap_or((false, true))
    });
    let obj = v8::Object::new(scope);
    for (k, val) in [
        ("conditionalCreate", false),
        ("conditionalGet", cond),
        ("hybridTransport", true),
        ("passkeyPlatformAuthenticator", uvpa),
        ("userVerifyingPlatformAuthenticator", uvpa),
        ("relatedOrigins", true),
        ("signalAllAcceptedCredentials", true),
        ("signalCurrentUserDetails", true),
        ("signalUnknownCredential", true),
    ] {
        if let Some(ks) = v8_str(scope, k) {
            let b = v8::Boolean::new(scope, val);
            let _ = obj.set(scope, ks.into(), b.into());
        }
    }
    if let Some(p) = resolve_val(scope, obj.into()) {
        rv.set(p.into());
    }
}

fn pkc_parse_json_opts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 || !args.get(0).is_object() {
        throw_type_error(
            scope,
            "Failed to parse PublicKeyCredential options: parameter 1 is not an object.",
        );
        return;
    }
    rv.set(args.get(0));
}

fn static_resolve_undef<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = resolve_undef(scope) {
        rv.set(p.into());
    }
}
fn pkc_null<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}
fn pkc_ab<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ab = v8::ArrayBuffer::new(s, 0);
    rv.set(ab.into());
}
fn pkc_obj<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let o = v8::Object::new(s);
    rv.set(o.into());
}
fn pkc_arr<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let a = v8::Array::new(s, 0);
    rv.set(a.into());
}
fn pkc_alg<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(-7);
}
fn idc_false<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}
fn reject_not_allowed<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = reject_dom_error(s, "Not allowed", "NotAllowedError") {
        rv.set(p.into());
    }
}
fn idp_close<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

pub(super) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Credential)
        .static_method(
            "isConditionalMediationAvailable",
            cred_is_conditional_mediation,
            0,
        )
        .getter("id", cred_get_id)
        .getter("type", cred_get_type)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CredentialsContainer)
        .method_unchecked("create", cc_create, 0)
        .method_unchecked("get", cc_get, 0)
        .method_unchecked("preventSilentAccess", cc_resolve_undef, 0)
        .method_unchecked("store", cc_resolve_undef, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::PublicKeyCredential)
        .inherit(InterfaceId::Credential)
        .static_method(
            "isUserVerifyingPlatformAuthenticatorAvailable",
            pkc_is_uvpaa,
            0,
        )
        .static_method(
            "isConditionalMediationAvailable",
            cred_is_conditional_mediation,
            0,
        )
        .static_method("getClientCapabilities", pkc_get_client_capabilities, 0)
        .static_method("parseCreationOptionsFromJSON", pkc_parse_json_opts, 1)
        .static_method("parseRequestOptionsFromJSON", pkc_parse_json_opts, 1)
        .static_method("signalAllAcceptedCredentials", static_resolve_undef, 1)
        .static_method("signalCurrentUserDetails", static_resolve_undef, 1)
        .static_method("signalUnknownCredential", static_resolve_undef, 1)
        .getter("rawId", pkc_ab)
        .getter("response", pkc_null)
        .getter("authenticatorAttachment", pkc_null)
        .method("getClientExtensionResults", pkc_obj, 0)
        .method("toJSON", pkc_obj, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::AuthenticatorResponse)
        .getter("clientDataJSON", pkc_ab)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::AuthenticatorAttestationResponse)
        .inherit(InterfaceId::AuthenticatorResponse)
        .getter("attestationObject", pkc_ab)
        .method("getAuthenticatorData", pkc_ab, 0)
        .method("getPublicKey", pkc_null, 0)
        .method("getPublicKeyAlgorithm", pkc_alg, 0)
        .method("getTransports", pkc_arr, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::AuthenticatorAssertionResponse)
        .inherit(InterfaceId::AuthenticatorResponse)
        .getter("authenticatorData", pkc_ab)
        .getter("signature", pkc_ab)
        .getter("userHandle", pkc_null)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdentityCredential)
        .inherit(InterfaceId::Credential)
        .static_method("disconnect", reject_not_allowed, 1)
        .getter("token", pkc_null)
        .getter("isAutoSelected", idc_false)
        .getter("configURL", pkc_null)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdentityProvider)
        .static_method("close", idp_close, 0)
        .static_method("getUserInfo", reject_not_allowed, 1)
        .static_method("resolve", static_resolve_undef, 1)
        .finish();

    let _ = (
        std::mem::size_of::<AuthenticatorResponseState>(),
        std::mem::size_of::<CredentialState>(),
    );
}
