//! Native V8 wrappers for `Intl.{DateTimeFormat, NumberFormat, Collator,
//! PluralRules, RelativeTimeFormat, DisplayNames, ListFormat, Segmenter,
//! DurationFormat}`, their `.supportedLocalesOf` static methods, and their
//! `.prototype.resolvedOptions` methods.
//!
//! Matches Chrome 148 descriptors, `Function.prototype.toString`, construct-only
//! enforcement (`PluralRules` / `RelativeTimeFormat`), subclassing (`extends`),
//! and profile locale/timezone consistency without polluting non-`DateTimeFormat`
//! `resolvedOptions()` objects with spurious `timeZone` properties.

use super::{
    PRIV_ORIG_DTF, define_hidden_method, get_realm_orig_fn, is_valid_iana_tz, is_valid_locale,
    prepare_options_with_tz, profile_tz_locale,
};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, throw_type_error, v8_str,
};
use deno_core::v8;

const PRIV_WRAPPED_INSTANCE: &str = "__chromia_intl_wrapped_inst__";

struct IntlSpec {
    name: &'static str,
    requires_new: bool,
    has_tz: bool,
    orig_ctor_key: &'static str,
    orig_ro_key: &'static str,
    orig_sl_key: &'static str,
}

const INTL_SPECS: &[IntlSpec] = &[
    IntlSpec {
        name: "DateTimeFormat",
        requires_new: false,
        has_tz: true,
        orig_ctor_key: PRIV_ORIG_DTF,
        orig_ro_key: "__chromia_orig_intl_ro_dtf__",
        orig_sl_key: "__chromia_orig_intl_sl_dtf__",
    },
    IntlSpec {
        name: "NumberFormat",
        requires_new: false,
        has_tz: false,
        orig_ctor_key: "__chromia_orig_intl_nf__",
        orig_ro_key: "__chromia_orig_intl_ro_nf__",
        orig_sl_key: "__chromia_orig_intl_sl_nf__",
    },
    IntlSpec {
        name: "Collator",
        requires_new: false,
        has_tz: false,
        orig_ctor_key: "__chromia_orig_intl_col__",
        orig_ro_key: "__chromia_orig_intl_ro_col__",
        orig_sl_key: "__chromia_orig_intl_sl_col__",
    },
    IntlSpec {
        name: "PluralRules",
        requires_new: true,
        has_tz: false,
        orig_ctor_key: "__chromia_orig_intl_pr__",
        orig_ro_key: "__chromia_orig_intl_ro_pr__",
        orig_sl_key: "__chromia_orig_intl_sl_pr__",
    },
    IntlSpec {
        name: "RelativeTimeFormat",
        requires_new: true,
        has_tz: false,
        orig_ctor_key: "__chromia_orig_intl_rtf__",
        orig_ro_key: "__chromia_orig_intl_ro_rtf__",
        orig_sl_key: "__chromia_orig_intl_sl_rtf__",
    },
    IntlSpec {
        name: "DisplayNames",
        requires_new: true,
        has_tz: false,
        orig_ctor_key: "__chromia_orig_intl_dn__",
        orig_ro_key: "__chromia_orig_intl_ro_dn__",
        orig_sl_key: "__chromia_orig_intl_sl_dn__",
    },
    IntlSpec {
        name: "ListFormat",
        requires_new: true,
        has_tz: false,
        orig_ctor_key: "__chromia_orig_intl_lf__",
        orig_ro_key: "__chromia_orig_intl_ro_lf__",
        orig_sl_key: "__chromia_orig_intl_sl_lf__",
    },
    IntlSpec {
        name: "Segmenter",
        requires_new: true,
        has_tz: false,
        orig_ctor_key: "__chromia_orig_intl_seg__",
        orig_ro_key: "__chromia_orig_intl_ro_seg__",
        orig_sl_key: "__chromia_orig_intl_sl_seg__",
    },
    IntlSpec {
        name: "DurationFormat",
        requires_new: true,
        has_tz: false,
        orig_ctor_key: "__chromia_orig_intl_dur__",
        orig_ro_key: "__chromia_orig_intl_ro_dur__",
        orig_sl_key: "__chromia_orig_intl_sl_dur__",
    },
];

fn spec_from_data(scope: &v8::PinScope, data: v8::Local<v8::Value>) -> Option<&'static IntlSpec> {
    let idx = data.uint32_value(scope)? as usize;
    INTL_SPECS.get(idx)
}

fn invoke_orig_intl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    orig_ctor: v8::Local<'s, v8::Function>,
    is_construct: bool,
    receiver: v8::Local<'s, v8::Value>,
    argv: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Value>> {
    if is_construct {
        orig_ctor.new_instance(scope, argv).map(Into::into)
    } else {
        orig_ctor.call(scope, receiver, argv)
    }
}

fn intl_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(spec) = spec_from_data(scope, args.data()) else {
        return;
    };
    let is_construct = args.is_construct_call();
    if spec.requires_new && !is_construct {
        throw_type_error(
            scope,
            &format!("Constructor Intl.{} requires 'new'", spec.name),
        );
        return;
    }
    let Some(orig_ctor) = get_realm_orig_fn(scope, spec.orig_ctor_key) else {
        return;
    };

    let (profile_tz, profile_locale) = profile_tz_locale(scope);
    let raw_locales = args.get(0);
    let raw_options = args.get(1);
    let explicit_locale = !raw_locales.is_undefined();

    let eff_locales: v8::Local<v8::Value> = if explicit_locale {
        raw_locales
    } else if !profile_locale.is_empty() {
        let Some(s) = v8_str(scope, &profile_locale) else {
            return;
        };
        s.into()
    } else {
        raw_locales
    };

    let (eff_options, injected_tz) = if spec.has_tz {
        let Ok(prepared) = prepare_options_with_tz(scope, raw_options, &profile_tz) else {
            return;
        };
        (prepared.value, prepared.injected_tz)
    } else {
        (raw_options, false)
    };

    let receiver: v8::Local<v8::Value> = args.this().into();
    let argv = [eff_locales, eff_options];

    // If we injected profile defaults (not caller-supplied values) and the
    // profile contained an unsupported timezone/locale string, fall back cleanly
    // to caller's raw arguments rather than breaking page scripts. Caller-caused
    // errors (bad caller locale/options, Symbol(), throwing getters) ALWAYS
    // propagate verbatim.
    let instance_val = if injected_tz || (!explicit_locale && !profile_locale.is_empty()) {
        let maybe_inst = {
            v8::tc_scope!(let tc, scope);
            let res = invoke_orig_intl(tc, orig_ctor, is_construct, receiver, &argv);
            if tc.has_caught() {
                let err = tc.exception();
                Err(err)
            } else {
                Ok(res)
            }
        };
        match maybe_inst {
            Ok(Some(v)) => v,
            Ok(None) => return,
            Err(err) => {
                let bad_profile_tz =
                    injected_tz && !is_valid_iana_tz(scope, orig_ctor, &profile_tz);
                let bad_profile_loc = !explicit_locale
                    && !profile_locale.is_empty()
                    && !is_valid_locale(scope, orig_ctor, &profile_locale);
                if bad_profile_tz || bad_profile_loc {
                    let fallback_locales = if bad_profile_loc {
                        v8::undefined(scope).into()
                    } else {
                        eff_locales
                    };
                    let fallback_opts = if bad_profile_tz {
                        raw_options
                    } else {
                        eff_options
                    };
                    let retry = {
                        v8::tc_scope!(let tc, scope);
                        let res = invoke_orig_intl(
                            tc,
                            orig_ctor,
                            is_construct,
                            receiver,
                            &[fallback_locales, fallback_opts],
                        );
                        if tc.has_caught() { None } else { res }
                    };
                    if let Some(v) = retry {
                        v
                    } else {
                        if let Some(e) = err {
                            scope.throw_exception(e);
                        }
                        return;
                    }
                } else {
                    if let Some(e) = err {
                        scope.throw_exception(e);
                    }
                    return;
                }
            }
        }
    } else {
        let Some(v) = invoke_orig_intl(scope, orig_ctor, is_construct, receiver, &argv) else {
            return;
        };
        v
    };

    if let Ok(inst_obj) = v8::Local::<v8::Object>::try_from(instance_val) {
        // Preserve ES6 `class Sub extends Intl.<K> {}` prototype chain when
        // constructed via a subclass (`new.target !== Intl.<K>`).
        if is_construct
            && let Some(this_proto) = args.this().get_prototype(scope)
            && let Some(orig_proto) = get_prop(scope, orig_ctor.into(), "prototype")
            && !this_proto.strict_equals(orig_proto)
        {
            let _ = inst_obj.set_prototype(scope, this_proto);
        }
        let yes = v8::Boolean::new(scope, true);
        set_private(scope, inst_obj, PRIV_WRAPPED_INSTANCE, yes.into());
    }

    rv.set(instance_val);
}

fn intl_supported_locales_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(spec) = spec_from_data(scope, args.data()) else {
        return;
    };
    let Some(orig_ctor) = get_realm_orig_fn(scope, spec.orig_ctor_key) else {
        return;
    };
    let Some(orig_sl) = get_realm_orig_fn(scope, spec.orig_sl_key) else {
        return;
    };
    let argc = args.length().clamp(0, 2);
    let mut fwd = Vec::with_capacity(argc as usize);
    for i in 0..argc {
        fwd.push(args.get(i));
    }
    if let Some(res) = orig_sl.call(scope, orig_ctor.into(), &fwd) {
        rv.set(res);
    }
}

fn intl_resolved_options_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(spec) = spec_from_data(scope, args.data()) else {
        return;
    };
    let Some(orig_ro) = get_realm_orig_fn(scope, spec.orig_ro_key) else {
        return;
    };
    let this_obj = args.this();
    let Some(res_val) = orig_ro.call(scope, this_obj.into(), &[]) else {
        return;
    };
    // Instances constructed through our native wrapper already received the
    // validated profile locale/timeZone (or cleanly fell back if invalid), so
    // V8's `orig_ro` already holds the exact canonicalized `locale` (preserving
    // casing & `-u-*` subtags) and the real `timeZone` matching `format()`.
    // Only synthesize validated profile defaults for pre-install instances.
    let constructed_by_wrapper =
        get_private(scope, this_obj, PRIV_WRAPPED_INSTANCE).is_some_and(|v| v.is_true());
    if !constructed_by_wrapper && let Ok(res_obj) = v8::Local::<v8::Object>::try_from(res_val) {
        let (profile_tz, profile_locale) = profile_tz_locale(scope);
        if let Some(orig_ctor) = get_realm_orig_fn(scope, spec.orig_ctor_key) {
            if spec.has_tz
                && is_valid_iana_tz(scope, orig_ctor, &profile_tz)
                && let (Some(k), Some(v)) = (v8_str(scope, "timeZone"), v8_str(scope, &profile_tz))
            {
                let _ = res_obj.set(scope, k.into(), v.into());
            }
            if is_valid_locale(scope, orig_ctor, &profile_locale)
                && let (Some(k), Some(v)) =
                    (v8_str(scope, "locale"), v8_str(scope, &profile_locale))
            {
                let _ = res_obj.set(scope, k.into(), v.into());
            }
        }
    }
    rv.set(res_val);
}

/// Cache pristine realm-local `Intl.*` built-ins in `v8::Private` slots on
/// `globalThis` and install Chrome-148-exact native wrappers.
pub(super) fn install_in_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(intl_val) = get_prop(scope, global, "Intl") else {
        return;
    };
    let Ok(intl_obj) = v8::Local::<v8::Object>::try_from(intl_val) else {
        return;
    };

    for (idx, spec) in INTL_SPECS.iter().enumerate() {
        let Some(orig_ctor_val) = get_prop(scope, intl_obj, spec.name) else {
            continue;
        };
        let Ok(orig_ctor) = v8::Local::<v8::Function>::try_from(orig_ctor_val) else {
            continue;
        };
        let Some(orig_proto_val) = get_prop(scope, orig_ctor.into(), "prototype") else {
            continue;
        };
        let Ok(orig_proto) = v8::Local::<v8::Object>::try_from(orig_proto_val) else {
            continue;
        };

        set_private(scope, global, spec.orig_ctor_key, orig_ctor.into());

        let tag = v8::Integer::new_from_unsigned(scope, idx as u32);

        // 1. Wrap `Intl.<K>.prototype.resolvedOptions`
        if let Some(orig_ro_val) = get_prop(scope, orig_proto, "resolvedOptions")
            && let Ok(orig_ro) = v8::Local::<v8::Function>::try_from(orig_ro_val)
        {
            set_private(scope, global, spec.orig_ro_key, orig_ro.into());
            if let Some(ro_fn) = v8::Function::builder(intl_resolved_options_cb)
                .data(tag.into())
                .length(0)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope)
            {
                if let Some(n) = v8_str(scope, "resolvedOptions") {
                    ro_fn.set_name(n);
                }
                define_hidden_method(scope, orig_proto, "resolvedOptions", ro_fn.into());
            }
        }

        // 2. Build native wrapper constructor `Intl.<K>` preserving V8's exact
        //    `.length` (e.g. `DisplayNames.length === 2`), `prototype` descriptor,
        //    `orig_proto.constructor === patched_ctor`, and `supportedLocalesOf`.
        let ctor_len = get_prop(scope, orig_ctor.into(), "length")
            .and_then(|v| v.int32_value(scope))
            .unwrap_or(0);
        let Some(patched_ctor) = v8::Function::builder(intl_ctor_cb)
            .data(tag.into())
            .length(ctor_len)
            .constructor_behavior(v8::ConstructorBehavior::Allow)
            .build(scope)
        else {
            continue;
        };
        if let Some(n) = v8_str(scope, spec.name) {
            patched_ctor.set_name(n);
        }
        if let Some(pk) = v8_str(scope, "prototype") {
            let _ = patched_ctor.define_own_property(
                scope,
                pk.into(),
                orig_proto.into(),
                v8::PropertyAttribute::READ_ONLY
                    | v8::PropertyAttribute::DONT_ENUM
                    | v8::PropertyAttribute::DONT_DELETE,
            );
        }
        define_hidden_method(scope, orig_proto, "constructor", patched_ctor.into());

        if let Some(orig_sl_val) = get_prop(scope, orig_ctor.into(), "supportedLocalesOf")
            && let Ok(orig_sl) = v8::Local::<v8::Function>::try_from(orig_sl_val)
        {
            set_private(scope, global, spec.orig_sl_key, orig_sl.into());
            if let Some(sl_fn) = v8::Function::builder(intl_supported_locales_cb)
                .data(tag.into())
                .length(1)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope)
            {
                if let Some(n) = v8_str(scope, "supportedLocalesOf") {
                    sl_fn.set_name(n);
                }
                define_hidden_method(
                    scope,
                    patched_ctor.into(),
                    "supportedLocalesOf",
                    sl_fn.into(),
                );
            }
        }

        define_hidden_method(scope, intl_obj, spec.name, patched_ctor.into());
    }
}
