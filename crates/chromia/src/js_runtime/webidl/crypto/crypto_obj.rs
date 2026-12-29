//! Native V8 W3C `Crypto` interface (`[Exposed=(Window,Worker)]`), canonical
//! `window.crypto` / `self.crypto` accessor, and Chrome-148-accurate
//! `[SecureContext]` gating (zero JS Proxy, zero `v8::Global` cycles).

use super::{fill_csprng, key, new_array_buffer_from_vec, subtle};
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{
    define_on_global, get_private, get_prop, install_template_on_global, set_private,
    throw_dom_exception, throw_type_error, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{v8, JsRuntime};

const PRIV_WIN_CRYPTO: &str = "__bo_win_crypto__";
const PRIV_CRYPTO_SUBTLE: &str = "__bo_crypto_subtle__";
const PRIV_U8_SET: &str = "__bo_crypto_u8_set__";
const HOOK_CRYPTO_SET_SECURE: &str = "__bo_crypto_set_secure";
const MAX_RANDOM_BYTES: usize = 65_536;

struct CryptoState;

fn read_is_secure_context(scope: &v8::PinScope) -> bool {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    op_state
        .try_borrow::<StealthState>()
        .map(|s| s.is_secure_context)
        .unwrap_or(true)
}

fn require_crypto_receiver(scope: &mut v8::PinScope, this: v8::Local<v8::Value>) -> bool {
    if WebIdlStore::is_instance(scope, this, InterfaceId::Crypto) {
        true
    } else {
        throw_type_error(scope, "Illegal invocation");
        false
    }
}

fn is_integer_typed_array(val: v8::Local<v8::Value>) -> bool {
    val.is_int8_array()
        || val.is_uint8_array()
        || val.is_uint8_clamped_array()
        || val.is_int16_array()
        || val.is_uint16_array()
        || val.is_int32_array()
        || val.is_uint32_array()
        || val.is_big_int64_array()
        || val.is_big_uint64_array()
}

/// Capture pristine native `Uint8Array.prototype.set` in a `v8::Private` slot
/// on `globalThis` before any user JS executes so `getRandomValues` writes are
/// fast and immune to JS prototype tampering (zero `unsafe`, zero raw
/// `get_backing_store` slicing).
fn cache_native_u8_set(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if get_private(scope, global, PRIV_U8_SET).is_some_and(|v| v.is_function()) {
        return;
    }
    if let Some(u8_proto) = get_prop(scope, global, "Uint8Array")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|c| get_prop(scope, c, "prototype"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        if let Some(set_fn) = get_prop(scope, u8_proto, "set") {
            if set_fn.is_function() {
                set_private(scope, global, PRIV_U8_SET, set_fn);
            }
        }
    }
}

fn write_bytes_to_view(
    scope: &mut v8::PinScope,
    view: v8::Local<v8::ArrayBufferView>,
    bytes: Vec<u8>,
) {
    let byte_len = bytes.len();
    if byte_len == 0 {
        return;
    }
    let byte_offset = view.byte_offset();
    let Some(ab) = view.buffer(scope) else {
        return;
    };
    if ab.was_detached() {
        return;
    }
    let Some(dst) = v8::Uint8Array::new(scope, ab, byte_offset, byte_len) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    if let Some(set_fn) = get_private(scope, global, PRIV_U8_SET)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        if let Some(src_ab) = new_array_buffer_from_vec(scope, bytes.clone()) {
            if let Some(src) = v8::Uint8Array::new(scope, src_ab, 0, byte_len) {
                v8::tc_scope!(let tc, scope);
                if set_fn.call(tc, dst.into(), &[src.into()]).is_some() {
                    return;
                }
            }
        }
    }
    for (i, &b) in bytes.iter().enumerate() {
        let v = v8::Integer::new_from_unsigned(scope, u32::from(b));
        let _ = dst.set_index(scope, i as u32, v.into());
    }
}

// ---------------------------------------------------------------------------
// Crypto.prototype callbacks
// ---------------------------------------------------------------------------

fn crypto_get_random_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_crypto_receiver(scope, args.this().into()) {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getRandomValues' on 'Crypto': 1 argument required, but only 0 present.",
        );
        return;
    }
    let arg = args.get(0);
    let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(arg) else {
        throw_type_error(
            scope,
            "Failed to execute 'getRandomValues' on 'Crypto': parameter 1 is not of type 'ArrayBufferView'.",
        );
        return;
    };
    if !is_integer_typed_array(arg) {
        throw_dom_exception(
            scope,
            "Failed to execute 'getRandomValues' on 'Crypto': The provided ArrayBufferView value must be an integer-type TypedArray.",
            "TypeMismatchError",
        );
        return;
    }
    let byte_len = view.byte_length();
    if byte_len > MAX_RANDOM_BYTES {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'getRandomValues' on 'Crypto': The ArrayBufferView's byte length ({byte_len}) exceeds the number of bytes of entropy available via this API ({MAX_RANDOM_BYTES})."
            ),
            "QuotaExceededError",
        );
        return;
    }
    let mut bytes = vec![0u8; byte_len];
    fill_csprng(&mut bytes);
    write_bytes_to_view(scope, view, bytes);
    rv.set(arg);
}

fn crypto_random_uuid<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_crypto_receiver(scope, args.this().into()) {
        return;
    }
    let mut b = [0u8; 16];
    fill_csprng(&mut b);
    // RFC 4122 §4.4 version 4 and variant 10xx.
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let uuid = format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    );
    if let Some(s) = v8_str(scope, &uuid) {
        rv.set(s.into());
    }
}

fn crypto_get_subtle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_crypto_receiver(scope, this.into()) {
        return;
    }
    if let Some(existing) = get_private(scope, this, PRIV_CRYPTO_SUBTLE) {
        if WebIdlStore::is_instance(scope, existing, InterfaceId::SubtleCrypto) {
            rv.set(existing);
            return;
        }
    }
    if let Some(s) = subtle::new_subtle_crypto(scope) {
        set_private(scope, this, PRIV_CRYPTO_SUBTLE, s.into());
        rv.set(s.into());
    }
}

// ---------------------------------------------------------------------------
// Global `crypto` getter (`window.crypto` / `self.crypto`) & `[SecureContext]`
// ---------------------------------------------------------------------------

fn get_or_create_crypto<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_CRYPTO) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::Crypto) {
                return Some(obj);
            }
        }
    }
    let obj = WebIdlStore::new_instance(scope, InterfaceId::Crypto, CryptoState)?;
    set_private(scope, global, PRIV_WIN_CRYPTO, obj.into());
    Some(obj)
}

fn global_get_crypto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(c) = get_or_create_crypto(scope) {
        rv.set(c.into());
    }
}

fn install_crypto_accessor(scope: &mut v8::PinScope) {
    let Some(getter) = v8::Function::builder(global_get_crypto)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gname) = v8_str(scope, "get crypto") {
        getter.set_name(gname);
    }
    let Some(key) = v8_str(scope, "crypto") else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let mut desc =
        v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
    desc.set_enumerable(true);
    desc.set_configurable(true);
    let _ = global.define_property(scope, key.into(), &desc);
}

fn install_crypto_secure_members(scope: &mut v8::PinScope, proto: v8::Local<v8::Object>) {
    if let (Some(k), Some(getter)) = (
        v8_str(scope, "subtle"),
        v8::Function::builder(crypto_get_subtle)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        if let Some(gname) = v8_str(scope, "get subtle") {
            getter.set_name(gname);
        }
        let mut desc =
            v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
        desc.set_enumerable(true);
        desc.set_configurable(true);
        let _ = proto.define_property(scope, k.into(), &desc);
    }
    if let (Some(k), Some(func)) = (
        v8_str(scope, "randomUUID"),
        v8::Function::builder(crypto_random_uuid)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        func.set_name(k);
        let _ =
            proto.define_own_property(scope, k.into(), func.into(), v8::PropertyAttribute::NONE);
    }
}

/// Apply Chrome-148-accurate `[SecureContext]` gating to `globalThis` and
/// `Crypto.prototype`:
/// - `is_secure == false`: removes `SubtleCrypto` and `CryptoKey` from
///   `globalThis` AND deletes `subtle` and `randomUUID` from `Crypto.prototype`
///   (exact Chrome `data:` shape, zero JS `Proxy`).
/// - `is_secure == true`: restores `SubtleCrypto`, `CryptoKey`, and
///   `Crypto.prototype.{subtle, randomUUID}`.
pub fn apply_secure_context(scope: &mut v8::PinScope, is_secure: bool) {
    let global = scope.get_current_context().global(scope);
    if is_secure {
        let _ = install_template_on_global(scope, InterfaceId::SubtleCrypto);
        let _ = install_template_on_global(scope, InterfaceId::CryptoKey);
        if let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::Crypto) {
            install_crypto_secure_members(scope, proto);
        }
    } else {
        for name in ["SubtleCrypto", "CryptoKey"] {
            if let Some(k) = v8_str(scope, name) {
                let _ = global.delete(scope, k.into());
            }
        }
        if let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::Crypto) {
            for name in ["subtle", "randomUUID"] {
                if let Some(k) = v8_str(scope, name) {
                    let _ = proto.delete(scope, k.into());
                }
            }
        }
    }
}

fn hook_crypto_set_secure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let is_secure = args.length() >= 1 && args.get(0).boolean_value(scope);
    apply_secure_context(scope, is_secure);
    let global = scope.get_current_context().global(scope);
    if let Some(k) = v8_str(scope, HOOK_CRYPTO_SET_SECURE) {
        let _ = global.delete(scope, k.into());
    }
}

fn install_secure_context_hook(scope: &mut v8::PinScope) {
    // Only expose the transient hook in Window contexts (where `cleanup_bootstrap.js`
    // runs and deletes it); Worker contexts already get exact `[SecureContext]`
    // gating directly from `StealthState.is_secure_context`.
    if WebIdlStore::get_template(scope, InterfaceId::Document).is_none() {
        return;
    }
    if let Some(f) = v8::Function::builder(hook_crypto_set_secure)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        define_on_global(scope, HOOK_CRYPTO_SET_SECURE, f.into());
    }
}

fn crypto_context_hook(scope: &mut v8::PinScope) {
    cache_native_u8_set(scope);
    install_crypto_accessor(scope);
    let is_secure = read_is_secure_context(scope);
    apply_secure_context(scope, is_secure);
}

/// Install `Crypto`, `SubtleCrypto`, `CryptoKey`, `globalThis.crypto`, and
/// `[SecureContext]` gating into the current Window or Worker realm.
pub fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Crypto)
        .method("getRandomValues", crypto_get_random_values, 1)
        .finish();

    subtle::install(scope);
    key::install(scope);

    WebIdlStore::register_context_hook(scope, crypto_context_hook);
    crypto_context_hook(scope);
    install_secure_context_hook(scope);
}

/// Restore canonical `globalThis.crypto` and `[SecureContext]` state on warm
/// page reuse (including `http:` <-> `https:` transitions).
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    cache_native_u8_set(scope);
    install_crypto_accessor(scope);
    let is_secure = read_is_secure_context(scope);
    apply_secure_context(scope, is_secure);
}
