//! Native V8 locale wrappers for built-in prototype methods that otherwise
//! fall back to V8's host OS ICU default locale (e.g. `LANG=zh_CN.UTF-8`):
//! - `Number.prototype.toLocaleString`
//! - `BigInt.prototype.toLocaleString`
//! - `Array.prototype.toLocaleString`
//! - `%TypedArray%.prototype.toLocaleString`
//! - `String.prototype.localeCompare`
//!
//! Installed in every realm (main Window, child iframes, Dedicated & Shared
//! Workers) over realm-local pristine built-ins cached in `v8::Private` slots.

use super::{
    PRIV_ORIG_DTF, define_hidden_method, get_realm_orig_fn, is_valid_locale, profile_tz_locale,
};
use crate::js_runtime::webidl::builder::{get_prop, set_private, v8_str};
use deno_core::v8;

struct LocaleProtoSpec {
    global_name: &'static str,
    use_typed_array_superproto: bool,
    method_name: &'static str,
    locale_arg_index: i32,
    length: i32,
    orig_key: &'static str,
}

const SPECS: &[LocaleProtoSpec] = &[
    LocaleProtoSpec {
        global_name: "Number",
        use_typed_array_superproto: false,
        method_name: "toLocaleString",
        locale_arg_index: 0,
        length: 0,
        orig_key: "__chromia_orig_num_to_locale_string__",
    },
    LocaleProtoSpec {
        global_name: "BigInt",
        use_typed_array_superproto: false,
        method_name: "toLocaleString",
        locale_arg_index: 0,
        length: 0,
        orig_key: "__chromia_orig_bigint_to_locale_string__",
    },
    LocaleProtoSpec {
        global_name: "Array",
        use_typed_array_superproto: false,
        method_name: "toLocaleString",
        locale_arg_index: 0,
        length: 0,
        orig_key: "__chromia_orig_array_to_locale_string__",
    },
    LocaleProtoSpec {
        global_name: "Uint8Array",
        use_typed_array_superproto: true,
        method_name: "toLocaleString",
        locale_arg_index: 0,
        length: 0,
        orig_key: "__chromia_orig_typedarray_to_locale_string__",
    },
    LocaleProtoSpec {
        global_name: "String",
        use_typed_array_superproto: false,
        method_name: "localeCompare",
        locale_arg_index: 1,
        length: 1,
        orig_key: "__chromia_orig_str_locale_compare__",
    },
];

fn locale_proto_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(idx) = args.data().uint32_value(scope).map(|v| v as usize) else {
        return;
    };
    let Some(spec) = SPECS.get(idx) else {
        return;
    };
    let Some(orig_fn) = get_realm_orig_fn(scope, spec.orig_key) else {
        return;
    };

    let (_, profile_locale) = profile_tz_locale(scope);
    let loc_idx = spec.locale_arg_index;
    let opt_idx = loc_idx + 1;
    let raw_locale = args.get(loc_idx);
    let should_inject = raw_locale.is_undefined() && !profile_locale.is_empty();

    let receiver: v8::Local<v8::Value> = args.this().into();
    if !should_inject {
        let argc = args.length().clamp(0, opt_idx + 1);
        let mut fwd = Vec::with_capacity(argc as usize);
        for i in 0..argc {
            fwd.push(args.get(i));
        }
        if let Some(res) = orig_fn.call(scope, receiver, &fwd) {
            rv.set(res);
        }
        return;
    }

    let Some(loc_val) = v8_str(scope, &profile_locale) else {
        return;
    };
    let has_options = args.length() > opt_idx && !args.get(opt_idx).is_undefined();
    let mut fwd: Vec<v8::Local<v8::Value>> = Vec::with_capacity((opt_idx + 1) as usize);
    for i in 0..loc_idx {
        fwd.push(args.get(i));
    }
    fwd.push(loc_val.into());
    if has_options {
        fwd.push(args.get(opt_idx));
    }

    let attempt = {
        v8::tc_scope!(let tc, scope);
        let res = orig_fn.call(tc, receiver, &fwd);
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
            let bad_profile_loc = get_realm_orig_fn(scope, PRIV_ORIG_DTF)
                .is_some_and(|dtf| !is_valid_locale(scope, dtf, &profile_locale));
            if bad_profile_loc {
                let argc = args.length().clamp(0, opt_idx + 1);
                let mut raw_fwd = Vec::with_capacity(argc as usize);
                for i in 0..argc {
                    raw_fwd.push(args.get(i));
                }
                let retry = {
                    v8::tc_scope!(let tc, scope);
                    let res = orig_fn.call(tc, receiver, &raw_fwd);
                    if tc.has_caught() { None } else { res }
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

/// Cache pristine prototype locale methods in `v8::Private` on `globalThis`
/// and install profile-locale-aware native wrappers.
pub(super) fn install_in_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    for (idx, spec) in SPECS.iter().enumerate() {
        let Some(ctor_val) = get_prop(scope, global, spec.global_name) else {
            continue;
        };
        let Ok(ctor_obj) = v8::Local::<v8::Object>::try_from(ctor_val) else {
            continue;
        };
        let Some(proto_val) = get_prop(scope, ctor_obj, "prototype") else {
            continue;
        };
        let Ok(mut target_proto) = v8::Local::<v8::Object>::try_from(proto_val) else {
            continue;
        };
        if spec.use_typed_array_superproto {
            let Some(super_val) = target_proto.get_prototype(scope) else {
                continue;
            };
            let Ok(super_obj) = v8::Local::<v8::Object>::try_from(super_val) else {
                continue;
            };
            target_proto = super_obj;
        }
        let Some(orig_val) = get_prop(scope, target_proto, spec.method_name) else {
            continue;
        };
        let Ok(orig_fn) = v8::Local::<v8::Function>::try_from(orig_val) else {
            continue;
        };
        set_private(scope, global, spec.orig_key, orig_fn.into());

        let tag = v8::Integer::new_from_unsigned(scope, idx as u32);
        let Some(wrapped) = v8::Function::builder(locale_proto_cb)
            .data(tag.into())
            .length(spec.length)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        else {
            continue;
        };
        if let Some(n) = v8_str(scope, spec.method_name) {
            wrapped.set_name(n);
        }
        define_hidden_method(scope, target_proto, spec.method_name, wrapped.into());
    }
}
