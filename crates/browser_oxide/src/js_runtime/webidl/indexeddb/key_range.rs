//! Native V8 `IDBKeyRange` (`InterfaceId::IdbKeyRange`) and pure-Rust
//! [`KeyRangeSpec`] query matcher.

use std::cmp::Ordering;

use deno_core::v8;

use super::key::{idb_key_to_v8, v8_to_idb_key, IdbKey, KeyConvErr};
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_dom_exception, throw_type_error, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_KR_LOWER: &str = "__bo_idb_kr_lower__";
const PRIV_KR_UPPER: &str = "__bo_idb_kr_upper__";

// ============================================================================
// KeyRangeSpec & native IDBKeyRange interface (InterfaceId::IdbKeyRange)
// ============================================================================

/// Pure-Rust representation of an `IDBKeyRange`.
#[derive(Debug, Clone)]
pub(crate) struct KeyRangeSpec {
    pub(crate) lower: Option<IdbKey>,
    pub(crate) upper: Option<IdbKey>,
    pub(crate) lower_open: bool,
    pub(crate) upper_open: bool,
}

impl KeyRangeSpec {
    pub(crate) fn only(key: IdbKey) -> Self {
        Self {
            lower: Some(key.clone()),
            upper: Some(key),
            lower_open: false,
            upper_open: false,
        }
    }

    pub(crate) fn includes(&self, key: &IdbKey) -> bool {
        if let Some(ref lo) = self.lower {
            match key.cmp(lo) {
                Ordering::Less => return false,
                Ordering::Equal if self.lower_open => return false,
                _ => {}
            }
        }
        if let Some(ref hi) = self.upper {
            match key.cmp(hi) {
                Ordering::Greater => return false,
                Ordering::Equal if self.upper_open => return false,
                _ => {}
            }
        }
        true
    }
}

/// Convert an optional JS query (`undefined`/`null` | `IDBKeyRange` | key) to
/// `Option<KeyRangeSpec>`.
pub(crate) fn resolve_query_to_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Result<Option<KeyRangeSpec>, KeyConvErr> {
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    if let Some(spec) = WebIdlStore::with_state::<KeyRangeSpec, _>(
        scope,
        val,
        InterfaceId::IdbKeyRange,
        Clone::clone,
    ) {
        return Ok(Some(spec));
    }
    let key = v8_to_idb_key(scope, val)?;
    Ok(Some(KeyRangeSpec::only(key)))
}

fn new_key_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    spec: KeyRangeSpec,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::IdbKeyRange, spec)
}

fn kr_only<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'only' on 'IDBKeyRange': 1 argument required, but only 0 present.",
        );
        return;
    }
    match v8_to_idb_key(scope, args.get(0)) {
        Ok(k) => {
            if let Some(obj) = new_key_range(scope, KeyRangeSpec::only(k)) {
                rv.set(obj.into());
            }
        }
        Err(e) => e.throw_on(scope, "Failed to execute 'only' on 'IDBKeyRange'"),
    }
}

fn kr_lower_bound<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'lowerBound' on 'IDBKeyRange': 1 argument required, but only 0 present.",
        );
        return;
    }
    let lower_open = args.length() >= 2 && args.get(1).boolean_value(scope);
    match v8_to_idb_key(scope, args.get(0)) {
        Ok(lo) => {
            let spec = KeyRangeSpec {
                lower: Some(lo),
                upper: None,
                lower_open,
                upper_open: true,
            };
            if let Some(obj) = new_key_range(scope, spec) {
                rv.set(obj.into());
            }
        }
        Err(e) => e.throw_on(scope, "Failed to execute 'lowerBound' on 'IDBKeyRange'"),
    }
}

fn kr_upper_bound<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'upperBound' on 'IDBKeyRange': 1 argument required, but only 0 present.",
        );
        return;
    }
    let upper_open = args.length() >= 2 && args.get(1).boolean_value(scope);
    match v8_to_idb_key(scope, args.get(0)) {
        Ok(hi) => {
            let spec = KeyRangeSpec {
                lower: None,
                upper: Some(hi),
                lower_open: true,
                upper_open,
            };
            if let Some(obj) = new_key_range(scope, spec) {
                rv.set(obj.into());
            }
        }
        Err(e) => e.throw_on(scope, "Failed to execute 'upperBound' on 'IDBKeyRange'"),
    }
}

fn kr_bound<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'bound' on 'IDBKeyRange': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let lo = match v8_to_idb_key(scope, args.get(0)) {
        Ok(k) => k,
        Err(e) => {
            e.throw_on(scope, "Failed to execute 'bound' on 'IDBKeyRange'");
            return;
        }
    };
    let hi = match v8_to_idb_key(scope, args.get(1)) {
        Ok(k) => k,
        Err(e) => {
            e.throw_on(scope, "Failed to execute 'bound' on 'IDBKeyRange'");
            return;
        }
    };
    let lower_open = args.length() >= 3 && args.get(2).boolean_value(scope);
    let upper_open = args.length() >= 4 && args.get(3).boolean_value(scope);
    match lo.cmp(&hi) {
        Ordering::Greater => {
            throw_dom_exception(
                scope,
                "Failed to execute 'bound' on 'IDBKeyRange': The lower key is greater than the upper key.",
                "DataError",
            );
            return;
        }
        Ordering::Equal if lower_open || upper_open => {
            throw_dom_exception(
                scope,
                "Failed to execute 'bound' on 'IDBKeyRange': The lower key and upper key are equal and one of the bounds is open.",
                "DataError",
            );
            return;
        }
        _ => {}
    }
    let spec = KeyRangeSpec {
        lower: Some(lo),
        upper: Some(hi),
        lower_open,
        upper_open,
    };
    if let Some(obj) = new_key_range(scope, spec) {
        rv.set(obj.into());
    }
}

fn kr_get_lower<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(cached) = get_private(scope, this, PRIV_KR_LOWER) {
        if !cached.is_undefined() {
            rv.set(cached);
            return;
        }
    }
    let key_opt = WebIdlStore::with_state::<KeyRangeSpec, _>(
        scope,
        this.into(),
        InterfaceId::IdbKeyRange,
        |s| s.lower.clone(),
    )
    .flatten();
    if let Some(k) = key_opt {
        if let Some(v) = idb_key_to_v8(scope, &k) {
            set_private(scope, this, PRIV_KR_LOWER, v);
            rv.set(v);
            return;
        }
    }
    rv.set_undefined();
}

fn kr_get_upper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(cached) = get_private(scope, this, PRIV_KR_UPPER) {
        if !cached.is_undefined() {
            rv.set(cached);
            return;
        }
    }
    let key_opt = WebIdlStore::with_state::<KeyRangeSpec, _>(
        scope,
        this.into(),
        InterfaceId::IdbKeyRange,
        |s| s.upper.clone(),
    )
    .flatten();
    if let Some(k) = key_opt {
        if let Some(v) = idb_key_to_v8(scope, &k) {
            set_private(scope, this, PRIV_KR_UPPER, v);
            rv.set(v);
            return;
        }
    }
    rv.set_undefined();
}

fn kr_get_lower_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<KeyRangeSpec, _>(
        scope,
        args.this().into(),
        InterfaceId::IdbKeyRange,
        |s| s.lower_open,
    )
    .unwrap_or(false);
    rv.set_bool(v);
}

fn kr_get_upper_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<KeyRangeSpec, _>(
        scope,
        args.this().into(),
        InterfaceId::IdbKeyRange,
        |s| s.upper_open,
    )
    .unwrap_or(false);
    rv.set_bool(v);
}

fn kr_includes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'includes' on 'IDBKeyRange': 1 argument required, but only 0 present.",
        );
        return;
    }
    let key = match v8_to_idb_key(scope, args.get(0)) {
        Ok(k) => k,
        Err(e) => {
            e.throw_on(scope, "Failed to execute 'includes' on 'IDBKeyRange'");
            return;
        }
    };
    let ok = WebIdlStore::with_state::<KeyRangeSpec, _>(
        scope,
        args.this().into(),
        InterfaceId::IdbKeyRange,
        |s| s.includes(&key),
    )
    .unwrap_or(false);
    rv.set_bool(ok);
}

/// Register the native `IDBKeyRange` interface (`InterfaceId::IdbKeyRange`).
pub(super) fn install_key_range(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdbKeyRange)
        .static_method("only", kr_only, 1)
        .static_method("lowerBound", kr_lower_bound, 1)
        .static_method("upperBound", kr_upper_bound, 1)
        .static_method("bound", kr_bound, 2)
        .getter("lower", kr_get_lower)
        .getter("upper", kr_get_upper)
        .getter("lowerOpen", kr_get_lower_open)
        .getter("upperOpen", kr_get_upper_open)
        .method("includes", kr_includes, 1)
        .finish();
}
