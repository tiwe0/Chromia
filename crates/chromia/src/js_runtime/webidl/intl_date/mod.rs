//! Wave 9 Slice C: Native V8 `Intl` and `Date.prototype` timezone/locale
//! wrappers over realm-local pristine built-ins cached in `v8::Private` slots
//! on `globalThis` (zero JS closures, zero `v8::Global` cycles, zero
//! per-child-realm `v8::FunctionTemplate` leaks).
//!
//! Reads [`StealthState`] lazily on every call so cold start, V8 snapshot
//! restore, warm page reuse, child iframe realms, and Dedicated/Shared Workers
//! all share exact DST/offset/locale/timezone fidelity.

mod date;
mod date_ctor;
mod date_setters;
mod intl;
mod locale_protos;

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{get_private, set_private, try_get_prop, v8_str};
use crate::js_runtime::webidl::store::WebIdlStore;
use deno_core::{JsRuntime, v8};

/// Per-realm idempotency sentinel on `globalThis` so repeated installs never
/// double-wrap pristine built-ins.
const PRIV_INTL_DATE_INSTALLED: &str = "__chromia_intl_date_installed__";

/// Private slot holding realm-local pristine `Intl.DateTimeFormat` constructor
/// on `globalThis` (shared by `intl.rs` and `date.rs`).
pub(super) const PRIV_ORIG_DTF: &str = "__chromia_orig_intl_dtf__";

/// Lazily read `(timezone, language)` from the active [`StealthState`] without
/// holding any `OpState` borrow across V8/JS execution.
pub(super) fn profile_tz_locale(scope: &v8::PinScope) -> (String, String) {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    op_state
        .try_borrow::<StealthState>()
        .and_then(|st| st.profile.as_ref())
        .map(|p| (p.timezone.clone(), p.language.clone()))
        .unwrap_or_default()
}

/// Look up a cached realm-local pristine built-in function stored in a
/// `v8::Private` slot on the current context's `globalThis`.
pub(super) fn get_realm_orig_fn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    priv_key: &str,
) -> Option<v8::Local<'s, v8::Function>> {
    let global = scope.get_current_context().global(scope);
    let val = get_private(scope, global, priv_key)?;
    if val.is_undefined() {
        return None;
    }
    v8::Local::<v8::Function>::try_from(val).ok()
}

/// Define a Chrome-148-exact non-enumerable writable configurable property
/// (`{ writable: true, enumerable: false, configurable: true }`).
pub(super) fn define_hidden_method(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    val: v8::Local<v8::Value>,
) {
    if let Some(k) = v8_str(scope, name) {
        let _ = obj.define_own_property(scope, k.into(), val, v8::PropertyAttribute::DONT_ENUM);
    }
}

/// Outcome of inspecting a caller's `options` argument for `timeZone` injection.
pub(super) struct PreparedOptions<'s> {
    /// Effective options value to forward to the pristine V8 `Intl`/`Date` API.
    pub value: v8::Local<'s, v8::Value>,
    /// True iff we injected the profile timezone into a newly created wrapper.
    pub injected_tz: bool,
}

/// Inspect `raw_opts` once (WebIDL §3.2.2 single-read discipline, propagating
/// any throwing `timeZone` getter via `Err(())`) and inject `profile_tz` via a
/// non-mutating prototype-delegating wrapper when the caller omitted `timeZone`.
pub(super) fn prepare_options_with_tz<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    raw_opts: v8::Local<'s, v8::Value>,
    profile_tz: &str,
) -> Result<PreparedOptions<'s>, ()> {
    if raw_opts.is_undefined() {
        if profile_tz.is_empty() {
            return Ok(PreparedOptions {
                value: raw_opts,
                injected_tz: false,
            });
        }
        let tz_key = v8_str(scope, "timeZone").ok_or(())?;
        let tz_val = v8_str(scope, profile_tz).ok_or(())?;
        let obj = v8::Object::new(scope);
        let _ = obj.create_data_property(scope, tz_key.into(), tz_val.into());
        return Ok(PreparedOptions {
            value: obj.into(),
            injected_tz: true,
        });
    }

    let Ok(opts_obj) = v8::Local::<v8::Object>::try_from(raw_opts) else {
        // Primitive/null options — pass verbatim so V8 throws the exact spec TypeError.
        return Ok(PreparedOptions {
            value: raw_opts,
            injected_tz: false,
        });
    };

    let existing_tz = try_get_prop(scope, opts_obj, "timeZone")?;
    let tz_key = v8_str(scope, "timeZone").ok_or(())?;
    if !existing_tz.is_undefined() {
        // Pin the single-read `timeZone` value on a lightweight prototype-delegating
        // wrapper so stateful `timeZone` getters are never double-invoked by V8.
        let wrapped = v8::Object::with_prototype_and_properties(
            scope,
            opts_obj.into(),
            &[tz_key.into()],
            &[existing_tz],
        );
        return Ok(PreparedOptions {
            value: wrapped.into(),
            injected_tz: false,
        });
    }

    if profile_tz.is_empty() {
        let undef: v8::Local<v8::Value> = v8::undefined(scope).into();
        let wrapped = v8::Object::with_prototype_and_properties(
            scope,
            opts_obj.into(),
            &[tz_key.into()],
            &[undef],
        );
        return Ok(PreparedOptions {
            value: wrapped.into(),
            injected_tz: false,
        });
    }

    let tz_val: v8::Local<v8::Value> = v8_str(scope, profile_tz).ok_or(())?.into();
    let wrapped = v8::Object::with_prototype_and_properties(
        scope,
        opts_obj.into(),
        &[tz_key.into()],
        &[tz_val],
    );
    Ok(PreparedOptions {
        value: wrapped.into(),
        injected_tz: true,
    })
}

/// Check whether `tz` is accepted by the realm's pristine `Intl.DateTimeFormat`.
pub(super) fn is_valid_iana_tz(
    scope: &mut v8::PinScope,
    orig_dtf: v8::Local<v8::Function>,
    tz: &str,
) -> bool {
    if tz.is_empty() {
        return false;
    }
    v8::tc_scope!(let tc, scope);
    let Some(loc) = v8_str(tc, "en-US") else {
        return false;
    };
    let Some(tz_k) = v8_str(tc, "timeZone") else {
        return false;
    };
    let Some(tz_v) = v8_str(tc, tz) else {
        return false;
    };
    let opts = v8::Object::new(tc);
    let _ = opts.create_data_property(tc, tz_k.into(), tz_v.into());
    orig_dtf
        .new_instance(tc, &[loc.into(), opts.into()])
        .is_some()
        && !tc.has_caught()
}

/// Check whether `locale` is accepted by the realm's pristine `Intl.DateTimeFormat`
/// (works uniformly for constructors like `Intl.DisplayNames` that require an
/// options object on direct construction).
pub(super) fn is_valid_locale(
    scope: &mut v8::PinScope,
    orig_ctor: v8::Local<v8::Function>,
    locale: &str,
) -> bool {
    if locale.is_empty() {
        return false;
    }
    let validator = get_realm_orig_fn(scope, PRIV_ORIG_DTF).unwrap_or(orig_ctor);
    v8::tc_scope!(let tc, scope);
    let Some(loc) = v8_str(tc, locale) else {
        return false;
    };
    validator.new_instance(tc, &[loc.into()]).is_some() && !tc.has_caught()
}

/// Idempotently install native `Intl` and `Date.prototype` timezone/locale
/// wrappers into the CURRENT `v8::Context` (main Window, child iframe realm,
/// or Dedicated/Shared Worker).
pub fn install_in_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if get_private(scope, global, PRIV_INTL_DATE_INSTALLED).is_some_and(|v| v.is_true()) {
        return;
    }
    let marker = v8::Boolean::new(scope, true);
    set_private(scope, global, PRIV_INTL_DATE_INSTALLED, marker.into());
    intl::install_in_context(scope);
    date::install_in_context(scope);
    date_ctor::install_in_context(scope);
    date_setters::install_in_context(scope);
    locale_protos::install_in_context(scope);
}

/// Install native `Intl` and `Date.prototype` timezone/locale wrappers in the
/// current realm and register the per-context hook so every child iframe realm
/// automatically receives its own realm-local wrappers.
pub fn install(scope: &mut v8::PinScope, _is_worker: bool) {
    WebIdlStore::register_context_hook(scope, install_in_context);
    install_in_context(scope);
}

/// Reset transient per-document Wave 9 Slice C state on warm page reuse.
///
/// All profile timezone/locale lookups are performed lazily from [`StealthState`]
/// on each invocation, so no stale per-document cache needs clearing.
pub fn reset_for_reuse(_scope: &mut v8::PinScope) {}
