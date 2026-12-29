//! Native V8 implementation of WebIDL `DOMException` (WHATWG WebIDL §2.8).
//!
//! Inherits `Error.prototype` (`new DOMException() instanceof Error === true`),
//! exposes all 25 legacy numeric error-code constants on both constructor and
//! prototype, populates `.stack` via `Error.captureStackTrace`, and provides
//! [`new_dom_exception`] for Rust callers.

use super::builder::{get_prop, require_construct_call, to_rust_string, v8_str, InterfaceBuilder};
use super::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

/// Internal Rust state attached to every native `DOMException` instance.
struct DomExceptionState {
    name: String,
    message: String,
    code: u16,
}

/// Legacy WebIDL `DOMException` numeric error codes (§2.8.1).
const LEGACY_CONSTANTS: &[(&str, u32)] = &[
    ("INDEX_SIZE_ERR", 1),
    ("DOMSTRING_SIZE_ERR", 2),
    ("HIERARCHY_REQUEST_ERR", 3),
    ("WRONG_DOCUMENT_ERR", 4),
    ("INVALID_CHARACTER_ERR", 5),
    ("NO_DATA_ALLOWED_ERR", 6),
    ("NO_MODIFICATION_ALLOWED_ERR", 7),
    ("NOT_FOUND_ERR", 8),
    ("NOT_SUPPORTED_ERR", 9),
    ("INUSE_ATTRIBUTE_ERR", 10),
    ("INVALID_STATE_ERR", 11),
    ("SYNTAX_ERR", 12),
    ("INVALID_MODIFICATION_ERR", 13),
    ("NAMESPACE_ERR", 14),
    ("INVALID_ACCESS_ERR", 15),
    ("VALIDATION_ERR", 16),
    ("TYPE_MISMATCH_ERR", 17),
    ("SECURITY_ERR", 18),
    ("NETWORK_ERR", 19),
    ("ABORT_ERR", 20),
    ("URL_MISMATCH_ERR", 21),
    ("QUOTA_EXCEEDED_ERR", 22),
    ("TIMEOUT_ERR", 23),
    ("INVALID_NODE_TYPE_ERR", 24),
    ("DATA_CLONE_ERR", 25),
];

/// Map a standard `DOMException` name to its legacy numeric `.code` value.
pub fn legacy_code_for_name(name: &str) -> u16 {
    match name {
        "IndexSizeError" => 1,
        "HierarchyRequestError" => 3,
        "WrongDocumentError" => 4,
        "InvalidCharacterError" => 5,
        "NoModificationAllowedError" => 7,
        "NotFoundError" => 8,
        "NotSupportedError" => 9,
        "InUseAttributeError" => 10,
        "InvalidStateError" => 11,
        "SyntaxError" => 12,
        "InvalidModificationError" => 13,
        "NamespaceError" => 14,
        "InvalidAccessError" => 15,
        "TypeMismatchError" => 17,
        "SecurityError" => 18,
        "NetworkError" => 19,
        "AbortError" => 20,
        "URLMismatchError" => 21,
        "QuotaExceededError" => 22,
        "TimeoutError" => 23,
        "InvalidNodeTypeError" => 24,
        "DataCloneError" => 25,
        _ => 0,
    }
}

/// Capture V8's native stack trace onto `target` via `Error.captureStackTrace`.
fn capture_stack(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ctor: Option<v8::Local<v8::Value>>,
) {
    let global = scope.get_current_context().global(scope);
    let Some(err_val) = get_prop(scope, global, "Error") else {
        return;
    };
    let Ok(err_obj) = v8::Local::<v8::Object>::try_from(err_val) else {
        return;
    };
    let Some(cap_val) = get_prop(scope, err_obj, "captureStackTrace") else {
        return;
    };
    let Ok(cap_fn) = v8::Local::<v8::Function>::try_from(cap_val) else {
        return;
    };
    if let Some(c) = ctor {
        let _ = cap_fn.call(scope, err_obj.into(), &[target.into(), c]);
    } else {
        let _ = cap_fn.call(scope, err_obj.into(), &[target.into()]);
    }
}

fn dom_exception_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "DOMException") {
        return;
    }

    let message = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        s
    } else {
        String::new()
    };

    let name = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        s
    } else {
        "Error".to_string()
    };

    let code = legacy_code_for_name(&name);
    let this = args.this();
    let state = DomExceptionState {
        name,
        message,
        code,
    };
    WebIdlStore::wrap(scope, this, InterfaceId::DomException, state);
    let ctor_opt = WebIdlStore::get_constructor(scope, InterfaceId::DomException).map(Into::into);
    capture_stack(scope, this, ctor_opt);
}

fn get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<DomExceptionState, _>(
        scope,
        args.this().into(),
        InterfaceId::DomException,
        |s| s.name.clone(),
    );
    if let Some(name) = val {
        if let Some(s) = v8_str(scope, &name) {
            rv.set(s.into());
        }
    }
}

fn get_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<DomExceptionState, _>(
        scope,
        args.this().into(),
        InterfaceId::DomException,
        |s| s.message.clone(),
    );
    if let Some(msg) = val {
        if let Some(s) = v8_str(scope, &msg) {
            rv.set(s.into());
        }
    }
}

fn get_code<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let code = WebIdlStore::with_state::<DomExceptionState, _>(
        scope,
        args.this().into(),
        InterfaceId::DomException,
        |s| s.code,
    );
    if let Some(c) = code {
        rv.set_uint32(u32::from(c));
    }
}

/// Per-context prototype wiring: `DOMException.prototype.__proto__ = Error.prototype`
/// (matching Chrome 148: `DOMException.__proto__ === Function.prototype`, while
/// `DOMException.prototype.__proto__ === Error.prototype`).
fn link_error_prototype(scope: &mut v8::PinScope) {
    let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::DomException) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let Some(err_val) = get_prop(scope, global, "Error") else {
        return;
    };
    let Ok(err_obj) = v8::Local::<v8::Object>::try_from(err_val) else {
        return;
    };
    let Some(err_proto) = get_prop(scope, err_obj, "prototype") else {
        return;
    };
    let _ = proto.set_prototype(scope, err_proto);
}

/// Construct a native `DOMException` instance directly from Rust without
/// invoking JS (`Error.captureStackTrace`). Safe to call inside V8
/// `DisallowJavascriptExecutionScope` callbacks such as `ValueSerializer` /
/// `ValueDeserializer` host-object hooks.
pub(crate) fn new_dom_exception_no_stack<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    message: &str,
    name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = DomExceptionState {
        name: name.to_string(),
        message: message.to_string(),
        code: legacy_code_for_name(name),
    };
    WebIdlStore::new_instance(scope, InterfaceId::DomException, state)
}

/// Read `(name, message)` directly from a native `DOMException`'s internal
/// Rust state without invoking JS property getters (safe inside V8
/// `DisallowJavascriptExecutionScope`).
pub(crate) fn dom_exception_parts(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<(String, String)> {
    WebIdlStore::with_state::<DomExceptionState, _>(scope, val, InterfaceId::DomException, |st| {
        (st.name.clone(), st.message.clone())
    })
}

/// Construct a native `DOMException` instance directly from Rust.
pub fn new_dom_exception<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    message: &str,
    name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = new_dom_exception_no_stack(scope, message, name)?;
    capture_stack(scope, obj, None);
    Some(obj)
}

/// Wrap a `DOMException` subclass (`RTCError`, `GPUPipelineError`) inside its
/// constructor with inherited `DomExceptionState` (`name`, `message`, `code`)
/// and native `.stack` capture; subclass-specific fields live in `v8::Private`.
pub(crate) fn wrap_dom_exception_subclass(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    id: InterfaceId,
    message: String,
    name: String,
) {
    let code = legacy_code_for_name(&name);
    let state = DomExceptionState {
        name,
        message,
        code,
    };
    WebIdlStore::wrap(scope, this, id, state);
    let ctor_opt = WebIdlStore::get_constructor(scope, id).map(Into::into);
    capture_stack(scope, this, ctor_opt);
}

/// Install the native `DOMException` interface into the current context and
/// register its per-context `Error.prototype` linkage for child realms.
pub fn install(scope: &mut v8::PinScope) {
    let mut builder =
        InterfaceBuilder::new(scope, InterfaceId::DomException, dom_exception_ctor, 0)
            .getter("name", get_name)
            .getter("message", get_message)
            .getter("code", get_code);
    for &(const_name, val) in LEGACY_CONSTANTS {
        builder = builder.constant_u32(const_name, val);
    }
    builder.finish();
    link_error_prototype(scope);
    WebIdlStore::register_context_hook(scope, link_error_prototype);
}
