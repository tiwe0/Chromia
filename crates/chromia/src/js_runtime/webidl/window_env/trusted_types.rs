//! Native V8 Trusted Types API (`437..=441`, `[Exposed=(Window,Worker)]`):
//! `TrustedHTML`, `TrustedScript`, `TrustedScriptURL`, `TrustedTypePolicy`,
//! `TrustedTypePolicyFactory`, and `globalThis.trustedTypes`.

use super::define_global_getter;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_WIN_TT: &str = "__chromia_win_trusted_types__";
const PRIV_TT_DEFAULT_POLICY: &str = "__chromia_tt_default_policy__";
const PRIV_TT_EMPTY_HTML: &str = "__chromia_tt_empty_html__";
const PRIV_TT_EMPTY_SCRIPT: &str = "__chromia_tt_empty_script__";
const PRIV_TT_POLICY_RULES: &str = "__chromia_tt_policy_rules__";

struct EmptyState;
struct TrustedStringState(String);
struct PolicyState {
    name: String,
}

fn null_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn trusted_to_string_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this_v: v8::Local<v8::Value> = args.this().into();
    let s = WebIdlStore::with_state::<TrustedStringState, _>(
        scope,
        this_v,
        InterfaceId::TrustedHtml,
        |st| st.0.clone(),
    )
    .or_else(|| {
        WebIdlStore::with_state::<TrustedStringState, _>(
            scope,
            this_v,
            InterfaceId::TrustedScript,
            |st| st.0.clone(),
        )
    })
    .or_else(|| {
        WebIdlStore::with_state::<TrustedStringState, _>(
            scope,
            this_v,
            InterfaceId::TrustedScriptUrl,
            |st| st.0.clone(),
        )
    })
    .unwrap_or_default();
    if let Some(v) = v8_str(scope, &s) {
        rv.set(v.into());
    }
}

fn tt_policy_name_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let n = WebIdlStore::with_state::<PolicyState, _>(
        scope,
        args.this().into(),
        InterfaceId::TrustedTypePolicy,
        |st| st.name.clone(),
    )
    .unwrap_or_default();
    if let Some(v) = v8_str(scope, &n) {
        rv.set(v.into());
    }
}

fn tt_policy_create<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    rule_name: &str,
    target_id: InterfaceId,
) {
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut final_s = raw;
    if let Some(rules) = get_private(scope, args.this(), PRIV_TT_POLICY_RULES)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        if let Some(cb) = get_prop(scope, rules, rule_name)
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            let mut call_args = Vec::with_capacity(args.length().max(1) as usize);
            if let Some(s) = v8_str(scope, &final_s) {
                call_args.push(s.into());
            }
            for i in 1..args.length() {
                call_args.push(args.get(i));
            }
            let undef = v8::undefined(scope);
            let Some(res) = cb.call(scope, undef.into(), &call_args) else {
                return;
            };
            let Some(converted) = to_rust_string(scope, res) else {
                return;
            };
            final_s = converted;
        }
    }
    if let Some(obj) = WebIdlStore::new_instance(scope, target_id, TrustedStringState(final_s)) {
        rv.set(obj.into());
    }
}

fn tt_policy_create_html<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tt_policy_create(s, &a, rv, "createHTML", InterfaceId::TrustedHtml);
}

fn tt_policy_create_script<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tt_policy_create(s, &a, rv, "createScript", InterfaceId::TrustedScript);
}

fn tt_policy_create_script_url<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tt_policy_create(s, &a, rv, "createScriptURL", InterfaceId::TrustedScriptUrl);
}

fn tt_factory_create_policy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'createPolicy' on 'TrustedTypePolicyFactory': 1 argument required.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(policy) = WebIdlStore::new_instance(
        scope,
        InterfaceId::TrustedTypePolicy,
        PolicyState { name: name.clone() },
    ) else {
        return;
    };
    if let Ok(rules) = v8::Local::<v8::Object>::try_from(args.get(1)) {
        set_private(scope, policy, PRIV_TT_POLICY_RULES, rules.into());
    }
    if name == "default" {
        set_private(scope, args.this(), PRIV_TT_DEFAULT_POLICY, policy.into());
    }
    rv.set(policy.into());
}

fn tt_factory_is_html<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(WebIdlStore::is_instance(
        s,
        a.get(0),
        InterfaceId::TrustedHtml,
    ));
}

fn tt_factory_is_script<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(WebIdlStore::is_instance(
        s,
        a.get(0),
        InterfaceId::TrustedScript,
    ));
}

fn tt_factory_is_script_url<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(WebIdlStore::is_instance(
        s,
        a.get(0),
        InterfaceId::TrustedScriptUrl,
    ));
}

fn tt_factory_default_policy_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = get_private(scope, args.this(), PRIV_TT_DEFAULT_POLICY) {
        if WebIdlStore::is_instance(scope, p, InterfaceId::TrustedTypePolicy) {
            rv.set(p);
            return;
        }
    }
    rv.set_null();
}

fn tt_factory_empty_html_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(existing) = get_private(scope, this, PRIV_TT_EMPTY_HTML) {
        if WebIdlStore::is_instance(scope, existing, InterfaceId::TrustedHtml) {
            rv.set(existing);
            return;
        }
    }
    if let Some(obj) = WebIdlStore::new_instance(
        scope,
        InterfaceId::TrustedHtml,
        TrustedStringState(String::new()),
    ) {
        set_private(scope, this, PRIV_TT_EMPTY_HTML, obj.into());
        rv.set(obj.into());
    }
}

fn tt_factory_empty_script_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(existing) = get_private(scope, this, PRIV_TT_EMPTY_SCRIPT) {
        if WebIdlStore::is_instance(scope, existing, InterfaceId::TrustedScript) {
            rv.set(existing);
            return;
        }
    }
    if let Some(obj) = WebIdlStore::new_instance(
        scope,
        InterfaceId::TrustedScript,
        TrustedStringState(String::new()),
    ) {
        set_private(scope, this, PRIV_TT_EMPTY_SCRIPT, obj.into());
        rv.set(obj.into());
    }
}

fn tt_factory_get_type_mapping<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Object::new(scope).into());
}

fn global_trusted_types_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_TT) {
        if WebIdlStore::is_instance(scope, existing, InterfaceId::TrustedTypePolicyFactory) {
            rv.set(existing);
            return;
        }
    }
    if let Some(obj) =
        WebIdlStore::new_instance(scope, InterfaceId::TrustedTypePolicyFactory, EmptyState)
    {
        set_private(scope, global, PRIV_WIN_TT, obj.into());
        rv.set(obj.into());
    }
}

pub(super) fn install_templates(scope: &mut v8::PinScope) {
    for id in [
        InterfaceId::TrustedHtml,
        InterfaceId::TrustedScript,
        InterfaceId::TrustedScriptUrl,
    ] {
        InterfaceBuilder::illegal_constructor(scope, id)
            .method("toString", trusted_to_string_cb, 0)
            .method("toJSON", trusted_to_string_cb, 0)
            .finish();
    }

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::TrustedTypePolicy)
        .getter("name", tt_policy_name_get)
        .method("createHTML", tt_policy_create_html, 1)
        .method("createScript", tt_policy_create_script, 1)
        .method("createScriptURL", tt_policy_create_script_url, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::TrustedTypePolicyFactory)
        .method("createPolicy", tt_factory_create_policy, 1)
        .method("isHTML", tt_factory_is_html, 1)
        .method("isScript", tt_factory_is_script, 1)
        .method("isScriptURL", tt_factory_is_script_url, 1)
        .method("getAttributeType", null_cb, 2)
        .method("getPropertyType", null_cb, 2)
        .method("getTypeMapping", tt_factory_get_type_mapping, 0)
        .getter("defaultPolicy", tt_factory_default_policy_get)
        .getter("emptyHTML", tt_factory_empty_html_get)
        .getter("emptyScript", tt_factory_empty_script_get)
        .finish();
}

pub(super) fn install_context(scope: &mut v8::PinScope) {
    define_global_getter(scope, "trustedTypes", global_trusted_types_get, true);
}

pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let Some(tt) = get_private(scope, global, PRIV_WIN_TT)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        delete_private(scope, tt, PRIV_TT_DEFAULT_POLICY);
    }
}
