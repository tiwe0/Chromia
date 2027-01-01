//! `Runtime.getProperties` and `Runtime.CallArgument` decoding helpers
//! factored out of `runtime_state.rs` to keep every file strictly under 800L.

use deno_core::v8;

use crate::cdp::runtime_state::{lookup_handle, serialize_remote_object};
use crate::cdp::types::{
    CallArgument, GetPropertiesParams, GetPropertiesResult, PropertyDescriptor,
};
use crate::host::HostError;
use crate::js_runtime::webidl::builder::{get_prop, v8_str};

/// Maximum own properties returned by a single `Runtime.getProperties` call.
const MAX_PROPERTIES_RETURNED: usize = 1_024;

/// Convert a CDP [`CallArgument`] into a live V8 value.
pub(crate) fn resolve_call_argument<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    arg: &CallArgument,
) -> Result<v8::Local<'s, v8::Value>, HostError> {
    if let Some(ref oid) = arg.object_id {
        let (val, _) = lookup_handle(scope, oid).ok_or_else(|| {
            HostError::ElementNotFound(format!("Could not find object with given id '{oid}'"))
        })?;
        return Ok(val);
    }
    if let Some(ref unserializable) = arg.unserializable_value {
        return match unserializable.as_str() {
            "NaN" => Ok(v8::Number::new(scope, f64::NAN).into()),
            "Infinity" => Ok(v8::Number::new(scope, f64::INFINITY).into()),
            "-Infinity" => Ok(v8::Number::new(scope, f64::NEG_INFINITY).into()),
            "-0" => Ok(v8::Number::new(scope, -0.0).into()),
            "undefined" => Ok(v8::undefined(scope).into()),
            s if s.ends_with('n') => {
                let digits = &s[..s.len() - 1];
                let unsigned = digits.strip_prefix('-').unwrap_or(digits);
                if unsigned.is_empty() || !unsigned.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(HostError::InvalidConfig(format!(
                        "invalid unserializableValue '{s}'"
                    )));
                }
                if let Ok(iv) = digits.parse::<i64>() {
                    return Ok(v8::BigInt::new_from_i64(scope, iv).into());
                }
                let src = v8_str(scope, &format!("{digits}n"))
                    .ok_or_else(|| HostError::InvalidConfig("invalid bigint string".into()))?;
                v8::tc_scope!(let tc, scope);
                v8::Script::compile(tc, src, None)
                    .and_then(|sc| sc.run(tc))
                    .ok_or_else(|| {
                        HostError::InvalidConfig(format!("invalid unserializableValue '{s}'"))
                    })
            }
            other => Err(HostError::InvalidConfig(format!(
                "unsupported unserializableValue '{other}'"
            ))),
        };
    }
    if let Some(ref val) = arg.value {
        let serialized = serde_json::to_string(val)
            .map_err(|e| HostError::InvalidConfig(format!("failed to encode argument: {e}")))?;
        let s = v8_str(scope, &serialized)
            .ok_or_else(|| HostError::Engine("failed to allocate V8 JSON string".into()))?;
        v8::tc_scope!(let tc, scope);
        return v8::json::parse(tc, s)
            .ok_or_else(|| HostError::InvalidConfig("failed to parse argument JSON".into()));
    }
    Ok(v8::undefined(scope).into())
}

/// Implementation of `Runtime.getProperties` backed directly by V8 object inspection.
pub(crate) fn get_properties_in_scope(
    scope: &mut v8::PinScope,
    params: &GetPropertiesParams,
) -> Result<GetPropertiesResult, HostError> {
    let (val, meta) = lookup_handle(scope, &params.object_id).ok_or_else(|| {
        HostError::ElementNotFound(format!(
            "Could not find object with given id '{}'",
            params.object_id
        ))
    })?;
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return Ok(GetPropertiesResult {
            result: Vec::new(),
            exception_details: None,
        });
    };

    let args = v8::GetPropertyNamesArgsBuilder::new()
        .property_filter(v8::PropertyFilter::SKIP_SYMBOLS)
        .key_conversion(v8::KeyConversionMode::ConvertToString)
        .build();
    let names_opt = if params.own_properties {
        obj.get_own_property_names(scope, args)
    } else {
        obj.get_property_names(scope, args)
    };
    let Some(names) = names_opt else {
        return Ok(GetPropertiesResult {
            result: Vec::new(),
            exception_details: None,
        });
    };

    let count = (names.length() as usize).min(MAX_PROPERTIES_RETURNED);
    let mut out = Vec::with_capacity(count);
    let grp = meta.object_group.as_deref();
    let ctx_id = meta.context_id;

    for i in 0..count {
        let Some(key_val) = names.get_index(scope, i as u32) else {
            continue;
        };
        let Ok(key_name) = v8::Local::<v8::Name>::try_from(key_val) else {
            continue;
        };
        let prop_name = key_val.to_rust_string_lossy(scope);
        let is_own = obj.has_own_property(scope, key_name).unwrap_or(false);

        let desc_obj = {
            v8::tc_scope!(let tc, scope);
            obj.get_own_property_descriptor(tc, key_name)
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        };
        let configurable = desc_obj
            .and_then(|d| get_prop(scope, d, "configurable"))
            .map(|v| v.boolean_value(scope))
            .unwrap_or(true);
        let enumerable = desc_obj
            .and_then(|d| get_prop(scope, d, "enumerable"))
            .map(|v| v.boolean_value(scope))
            .unwrap_or(true);
        let writable = desc_obj
            .and_then(|d| get_prop(scope, d, "writable"))
            .filter(|v| !v.is_undefined())
            .map(|v| v.boolean_value(scope));
        let getter = desc_obj
            .and_then(|d| get_prop(scope, d, "get"))
            .filter(|v| v.is_function());
        let setter = desc_obj
            .and_then(|d| get_prop(scope, d, "set"))
            .filter(|v| v.is_function());

        if params.accessor_properties_only && getter.is_none() && setter.is_none() {
            continue;
        }

        let (value, was_thrown) = if getter.is_none() && setter.is_none() {
            let (prop_val, thrown) = {
                v8::tc_scope!(let tc, scope);
                match obj.get(tc, key_name.into()) {
                    Some(v) => (Some(v), false),
                    None => (tc.exception(), true),
                }
            };
            let ser =
                prop_val.and_then(|v| serialize_remote_object(scope, v, false, grp, ctx_id).ok());
            (ser, thrown.then_some(true))
        } else {
            (None, None)
        };

        let get_ro =
            getter.and_then(|v| serialize_remote_object(scope, v, false, grp, ctx_id).ok());
        let set_ro =
            setter.and_then(|v| serialize_remote_object(scope, v, false, grp, ctx_id).ok());

        out.push(PropertyDescriptor {
            name: prop_name,
            value,
            writable,
            get: get_ro,
            set: set_ro,
            configurable,
            enumerable,
            was_thrown,
            is_own: Some(is_own),
        });
    }

    Ok(GetPropertiesResult {
        result: out,
        exception_details: None,
    })
}
