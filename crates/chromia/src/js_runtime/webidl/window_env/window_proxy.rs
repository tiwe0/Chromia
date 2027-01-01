//! Native V8 `WindowProxy`, `window.open()`, `window.opener`, `window.closed`,
//! `window.close()`, `window.focus()`, `window.name` tab-sync, and cross-tab
//! `postMessage` delivery (WHATWG HTML §7.2 / §7.3).
//!
//! Architecture & safety invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero cross-isolate V8 handles, zero
//!   instance-held `v8::Global` GC-cycle roots, zero `FunctionTemplate::new`
//!   inside callbacks.
//! - The `WindowProxy` template is built once per context in
//!   [`install_window_proxy_context`] and its private constructor is stored in a
//!   `v8::Private` slot on `globalThis` (unreachable from JS; calling
//!   `new popup.constructor()` throws `TypeError: Illegal constructor`).
//! - Each `WindowProxy` carries pure-POD [`WindowProxyState`] wrapped via
//!   `WebIdlStore::wrap(..., InterfaceId::Window, ...)` so `structuredClone(popup)`
//!   and `postMessage(popup, '*')` automatically throw `DataCloneError`, V8
//!   `v8::Signature` enforces `Illegal invocation`, and GC finalizers reclaim
//!   state automatically.
//! - Instances are cached by `target_tab_id` in a per-context `v8::Private`
//!   `v8::Map` (`PRIV_WIN_PROXY_CACHE`) so `popup === event.source` and
//!   `window.opener === event.source` identity holds and warm reuse clears all
//!   references cleanly.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::{JsRuntime, v8};

use super::PRIV_WIN_PARENT;
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::reflect::resolve_url;
use crate::js_runtime::webidl::builder::{
    clear_global_private_map, delete_private, get_or_create_global_private_map, get_private,
    get_prop, set_private, throw_dom_exception, throw_type_error, to_rust_string,
    try_get_opt_string, try_get_prop, v8_str,
};
use crate::js_runtime::webidl::clone_encoding::{
    deserialize_from_bytes, serialize_to_bytes, structured_clone_value,
};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::navigation::go_to;
use crate::js_runtime::webidl::store::{INTERNAL_FIELD_COUNT, InterfaceId, WebIdlStore};
use crate::tab_context::{MAX_CROSS_TAB_PAYLOAD_BYTES, TabContextBinding, TabId, normalize_origin};

const PRIV_WIN_PROXY_CTOR: &str = "__chromia_win_proxy_ctor__";
const PRIV_WIN_PROXY_CACHE: &str = "__chromia_win_proxy_cache__";
const PRIV_WIN_OPENER_HAS_OVERRIDE: &str = "__chromia_win_opener_has_override__";
const PRIV_WIN_OPENER_OVERRIDE: &str = "__chromia_win_opener_override__";

/// Pure-POD Rust state attached to each native `WindowProxy` wrapper.
struct WindowProxyState {
    target_tab_id: TabId,
}

/// Pure-POD per-isolate flag permitting internal Rust construction of
/// `WindowProxy` instances while rejecting any JS `new` invocation.
#[derive(Default)]
struct WindowProxyModuleState {
    allow_internal_ctor: bool,
}

struct InternalCtorGuard(Rc<RefCell<WindowProxyModuleState>>);

impl Drop for InternalCtorGuard {
    fn drop(&mut self) {
        self.0.borrow_mut().allow_internal_ctor = false;
    }
}

/// Clone the active tab's [`TabContextBinding`] from `OpState` and release the
/// `OpState` borrow immediately.
pub(super) fn current_tab_binding(scope: &v8::PinScope) -> Option<TabContextBinding> {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    op_state.try_borrow::<TabContextBinding>().cloned()
}

/// Returns `true` iff `obj` is a native `WindowProxy` instance.
pub(super) fn is_window_proxy(scope: &v8::PinScope, obj: v8::Local<v8::Object>) -> bool {
    WebIdlStore::with_state::<WindowProxyState, _>(scope, obj.into(), InterfaceId::Window, |_| true)
        .unwrap_or(false)
}

fn target_tab_id_of(scope: &v8::PinScope, obj: v8::Local<v8::Object>) -> Option<TabId> {
    WebIdlStore::with_state::<WindowProxyState, _>(scope, obj.into(), InterfaceId::Window, |st| {
        st.target_tab_id.clone()
    })
}

fn read_location_prop(scope: &mut v8::PinScope, prop: &str) -> Option<String> {
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let loc = v8::Local::<v8::Object>::try_from(get_prop(tc, global, "location")?).ok()?;
    let val = get_prop(tc, loc, prop)?;
    if val.is_undefined() || val.is_null() {
        return None;
    }
    Some(val.to_string(tc)?.to_rust_string_lossy(tc))
}

/// Read this window's current document URL (preferring `location.href`, falling
/// back to `DomState.base_url` or `TabInbox::url`).
fn current_document_href(scope: &mut v8::PinScope) -> Option<String> {
    if let Some(href) = read_location_prop(scope, "href")
        && !href.is_empty()
        && href != "about:blank"
        && href != "javascript:;"
    {
        return Some(href);
    }
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    if let Some(base) = op_state
        .try_borrow::<DomState>()
        .and_then(|d| d.base_url.as_ref())
    {
        return Some(base.as_str().to_string());
    }
    op_state
        .try_borrow::<TabContextBinding>()
        .and_then(|b| b.context.get_inbox(&b.tab_id))
        .map(|inbox| inbox.url())
        .filter(|u| !u.is_empty() && u != "about:blank")
}

/// Read this window's normalized origin (`"scheme://host[:port]"` or `"null"`).
fn current_window_origin(scope: &mut v8::PinScope) -> String {
    if let Some(orig) = read_location_prop(scope, "origin")
        && !orig.is_empty()
        && orig != "undefined"
    {
        return orig;
    }
    if let Some(href) = current_document_href(scope) {
        return normalize_origin(&href);
    }
    current_tab_binding(scope)
        .and_then(|b| b.context.get_inbox(&b.tab_id))
        .map(|i| i.origin())
        .unwrap_or_else(|| "null".to_string())
}

// ---------------------------------------------------------------------------
// WindowProxy construction & per-context cache (zero `v8::Global` cycles)
// ---------------------------------------------------------------------------

fn window_proxy_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let allowed = WebIdlStore::try_clone_module_rc::<WindowProxyModuleState>(scope)
        .is_some_and(|rc| rc.borrow().allow_internal_ctor);
    if !allowed {
        throw_type_error(scope, "Illegal constructor");
    }
}

fn define_wp_accessor_or_method(
    scope: &mut v8::PinScope,
    tmpl: v8::Local<v8::FunctionTemplate>,
    sig: v8::Local<v8::Signature>,
    name: &str,
    length: Option<i32>,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let f = v8::FunctionTemplate::builder(cb)
        .length(length.unwrap_or(0))
        .signature(sig)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    let Some(key) = v8_str(scope, name) else {
        return;
    };
    if length.is_some() {
        f.set_class_name(key);
        tmpl.prototype_template(scope).set_with_attr(
            key.into(),
            f.into(),
            v8::PropertyAttribute::NONE,
        );
    } else {
        if let Some(gname) = v8_str(scope, &format!("get {name}")) {
            f.set_class_name(gname);
        }
        tmpl.prototype_template(scope).set_accessor_property(
            key.into(),
            Some(f),
            None,
            v8::PropertyAttribute::NONE,
        );
    }
}

/// Build the native `WindowProxy` template once per Window context and store
/// its hidden constructor in `PRIV_WIN_PROXY_CTOR` on `globalThis`.
pub(super) fn install_window_proxy_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if get_private(scope, global, PRIV_WIN_PROXY_CTOR).is_some_and(|v| v.is_function()) {
        return;
    }

    let tmpl = v8::FunctionTemplate::builder(window_proxy_ctor_cb)
        .length(0)
        .build(scope);
    if let Some(name) = v8_str(scope, "Window") {
        tmpl.set_class_name(name);
        let tag_sym = v8::Symbol::get_to_string_tag(scope);
        tmpl.prototype_template(scope).set_with_attr(
            tag_sym.into(),
            name.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    tmpl.read_only_prototype();
    tmpl.instance_template(scope)
        .set_internal_field_count(INTERNAL_FIELD_COUNT);
    let sig = v8::Signature::new(scope, tmpl);

    define_wp_accessor_or_method(scope, tmpl, sig, "closed", None, wp_get_closed);
    for prop in ["window", "self", "frames", "top", "parent"] {
        define_wp_accessor_or_method(scope, tmpl, sig, prop, None, wp_get_self);
    }
    define_wp_accessor_or_method(scope, tmpl, sig, "opener", None, wp_get_opener);
    define_wp_accessor_or_method(scope, tmpl, sig, "length", None, wp_get_length);

    define_wp_accessor_or_method(scope, tmpl, sig, "close", Some(0), wp_close);
    define_wp_accessor_or_method(scope, tmpl, sig, "focus", Some(0), wp_focus);
    define_wp_accessor_or_method(scope, tmpl, sig, "blur", Some(0), wp_blur);
    define_wp_accessor_or_method(scope, tmpl, sig, "postMessage", Some(1), wp_post_message);

    let Some(ctor) = tmpl.get_function(scope) else {
        return;
    };
    // Expose `Window` as `proto.constructor` so the private factory function is
    // unreachable from JS and `new popup.constructor()` throws `Illegal constructor`.
    if let (Some(proto_val), Some(win_ctor), Some(ck)) = (
        get_prop(scope, ctor.into(), "prototype"),
        WebIdlStore::get_constructor(scope, InterfaceId::Window),
        v8_str(scope, "constructor"),
    ) && let Ok(proto) = v8::Local::<v8::Object>::try_from(proto_val)
    {
        let _ = proto.define_own_property(
            scope,
            ck.into(),
            win_ctor.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }

    set_private(scope, global, PRIV_WIN_PROXY_CTOR, ctor.into());
}

/// Return the cached native `WindowProxy` for `target_tab_id` (or `globalThis`
/// if `target_tab_id` is this tab itself).
pub(super) fn get_or_create_window_proxy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target_tab_id: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if current_tab_binding(scope).is_some_and(|b| b.tab_id == target_tab_id) {
        return Some(global);
    }

    let cache = get_or_create_global_private_map(scope, PRIV_WIN_PROXY_CACHE)?;
    let key = v8_str(scope, target_tab_id)?;
    if let Some(existing) = cache.get(scope, key.into())
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }

    install_window_proxy_context(scope);
    let ctor =
        v8::Local::<v8::Function>::try_from(get_private(scope, global, PRIV_WIN_PROXY_CTOR)?)
            .ok()?;
    let mod_rc = WebIdlStore::clone_module_rc(scope, WindowProxyModuleState::default)?;
    mod_rc.borrow_mut().allow_internal_ctor = true;
    let _guard = InternalCtorGuard(mod_rc);
    let obj = ctor.new_instance(scope, &[])?;
    drop(_guard);

    WebIdlStore::wrap(
        scope,
        obj,
        InterfaceId::Window,
        WindowProxyState {
            target_tab_id: target_tab_id.to_string(),
        },
    )?;
    let _ = cache.set(scope, key.into(), obj.into());
    Some(obj)
}

// ---------------------------------------------------------------------------
// `WindowProxy` prototype getters & methods
// ---------------------------------------------------------------------------

fn wp_get_closed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let closed = target_tab_id_of(scope, args.this())
        .is_none_or(|id| current_tab_binding(scope).is_none_or(|b| b.context.is_tab_closed(&id)));
    rv.set_bool(closed);
}

fn wp_get_self<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(args.this().into());
}

fn wp_get_opener<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let opener_id = target_tab_id_of(scope, args.this())
        .and_then(|tid| current_tab_binding(scope).and_then(|b| b.context.get_inbox(&tid)))
        .filter(|inbox| !inbox.is_closed())
        .and_then(|inbox| inbox.opener_tab_id());
    if let Some(proxy) = opener_id.and_then(|oid| get_or_create_window_proxy(scope, &oid)) {
        rv.set(proxy.into());
    } else {
        rv.set_null();
    }
}

fn wp_get_length<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(0);
}

fn wp_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let (Some(target_id), Some(binding)) = (
        target_tab_id_of(scope, args.this()),
        current_tab_binding(scope),
    ) {
        binding.context.request_close_tab(&target_id);
    }
}

fn wp_focus<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let (Some(target_id), Some(binding)) = (
        target_tab_id_of(scope, args.this()),
        current_tab_binding(scope),
    ) {
        binding.context.request_focus_tab(&target_id);
    }
}

fn wp_blur<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

/// Parse WHATWG HTML §7.2.4 `postMessage(message, targetOriginOrOptions?, transfer?)`
/// arguments, validating `targetOrigin` syntax (throwing `SyntaxError` on invalid
/// origins).
fn parse_post_message_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<(String, Option<v8::Local<'s, v8::Value>>)> {
    let (raw_target_origin, transfer_val) =
        if args.length() < 2 || args.get(1).is_undefined() || args.get(1).is_null() {
            ("/".to_string(), None)
        } else if args.get(1).is_object() {
            let obj = v8::Local::<v8::Object>::try_from(args.get(1)).ok()?;
            let to = try_get_opt_string(scope, obj, "targetOrigin")
                .ok()?
                .unwrap_or_else(|| "/".to_string());
            let tr_v = try_get_prop(scope, obj, "transfer").ok()?;
            (to, (!tr_v.is_undefined()).then_some(tr_v))
        } else {
            let to = to_rust_string(scope, args.get(1))?;
            let tr = (args.length() >= 3 && !args.get(2).is_undefined()).then(|| args.get(2));
            (to, tr)
        };

    let normalized = if raw_target_origin == "*" || raw_target_origin == "/" {
        raw_target_origin
    } else {
        match url::Url::parse(&raw_target_origin) {
            Ok(parsed) => parsed.origin().ascii_serialization(),
            Err(_) => {
                throw_dom_exception(
                    scope,
                    &format!(
                        "Failed to execute 'postMessage' on 'Window': Invalid target origin '{raw_target_origin}' in a call to 'postMessage'."
                    ),
                    "SyntaxError",
                );
                return None;
            }
        }
    };

    Some((normalized, transfer_val))
}

/// Serialize a `postMessage` payload (honoring `transfer` detachment & throwing
/// `DataCloneError` synchronously on non-cloneable or non-transferable values).
fn serialize_post_message_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: v8::Local<'s, v8::Value>,
    transfer_val: Option<v8::Local<'s, v8::Value>>,
) -> Option<Vec<u8>> {
    let bytes = if let Some(tr) = transfer_val {
        let clone_opts = v8::Object::new(scope);
        if let Some(k) = v8_str(scope, "transfer") {
            let _ = clone_opts.set(scope, k.into(), tr);
        }
        let cloned = structured_clone_value(scope, msg, Some(clone_opts.into()))?;
        serialize_to_bytes(scope, cloned)?
    } else {
        serialize_to_bytes(scope, msg)?
    };
    if bytes.len() > MAX_CROSS_TAB_PAYLOAD_BYTES {
        throw_dom_exception(
            scope,
            "Failed to execute 'postMessage' on 'Window': Message payload exceeds maximum allowed size.",
            "DataCloneError",
        );
        return None;
    }
    Some(bytes)
}

pub(super) fn wp_post_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'postMessage' on 'Window': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(target_id) = target_tab_id_of(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let Some((parsed_target_origin, transfer_val)) = parse_post_message_args(scope, &args) else {
        return;
    };
    let Some(bytes) = serialize_post_message_payload(scope, args.get(0), transfer_val) else {
        return;
    };

    let Some(binding) = current_tab_binding(scope) else {
        return;
    };
    if binding.context.is_tab_closed(&target_id) {
        return;
    }
    let source_origin = current_window_origin(scope);
    let effective_target_origin = if parsed_target_origin == "/" {
        source_origin.clone()
    } else {
        parsed_target_origin
    };
    let _ = binding.context.post_window_message(
        &binding.tab_id,
        &source_origin,
        &target_id,
        &effective_target_origin,
        bytes,
    );
}

// ---------------------------------------------------------------------------
// Cross-tab `WindowMessage` receiver (`drain_cross_tab_events` hook)
// ---------------------------------------------------------------------------

fn dispatch_trusted_window_message(
    scope: &mut v8::PinScope,
    event_type: &str,
    data: v8::Local<v8::Value>,
    source_origin: &str,
    source_obj: Option<v8::Local<v8::Object>>,
) {
    let global = scope.get_current_context().global(scope);
    let (Some(ctor), Some(et)) = (
        WebIdlStore::get_constructor(scope, InterfaceId::MessageEvent),
        v8_str(scope, event_type),
    ) else {
        return;
    };
    let init = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "data") {
        let _ = init.set(scope, k.into(), data);
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "origin"), v8_str(scope, source_origin)) {
        let _ = init.set(scope, k.into(), v.into());
    }
    if let (Some(k), Some(src)) = (v8_str(scope, "source"), source_obj) {
        let _ = init.set(scope, k.into(), src.into());
    }
    v8::tc_scope!(let tc, scope);
    if let Some(ev_obj) = ctor.new_instance(tc, &[et.into(), init.into()]) {
        let _ = events::mark_event_trusted(tc, ev_obj.into());
        let _ = events::dispatch_event_on(tc, global, ev_obj);
    }
}

/// Deliver an incoming `CrossTabEvent::WindowMessage` on `window` after
/// enforcing WHATWG HTML §7.2.4 `targetOrigin` filtering.
pub(crate) fn deliver_cross_tab_window_message(
    scope: &mut v8::PinScope,
    source_tab_id: &str,
    source_origin: &str,
    target_origin: &str,
    payload: &[u8],
) {
    let own_origin = current_window_origin(scope);
    let origin_allowed = if target_origin == "*" {
        true
    } else if target_origin == "/" {
        !source_origin.is_empty() && source_origin != "null" && own_origin == source_origin
    } else {
        !own_origin.is_empty() && own_origin != "null" && own_origin == target_origin
    };
    if !origin_allowed {
        return;
    }

    let source_proxy = get_or_create_window_proxy(scope, source_tab_id);
    let delivered = {
        v8::tc_scope!(let tc, scope);
        match deserialize_from_bytes(tc, payload) {
            Some(data) if !tc.has_caught() => {
                dispatch_trusted_window_message(tc, "message", data, source_origin, source_proxy);
                true
            }
            _ => false,
        }
    };
    if !delivered {
        let null_v: v8::Local<v8::Value> = v8::null(scope).into();
        dispatch_trusted_window_message(scope, "messageerror", null_v, source_origin, source_proxy);
    }
}

// ---------------------------------------------------------------------------
// Global `window.open`, `window.opener`, `window.closed`, `window.close`,
// `window.focus`, `window.name`
// ---------------------------------------------------------------------------

fn feature_value_enabled(val: &str) -> bool {
    let v = val.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("true") {
        true
    } else if v.eq_ignore_ascii_case("no") || v.eq_ignore_ascii_case("false") {
        false
    } else {
        v.parse::<i64>().is_ok_and(|n| n != 0)
    }
}

/// Tokenize WHATWG HTML §7.3.6 `windowFeatures` for `noopener` and `noreferrer`.
fn parse_window_features(features: &str) -> (bool, bool) {
    let (mut noopener, mut noreferrer) = (false, false);
    for part in features.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((raw_k, raw_v)) = part.split_once('=') {
            let (k, on) = (raw_k.trim(), feature_value_enabled(raw_v));
            if k.eq_ignore_ascii_case("noopener") {
                noopener = on;
            } else if k.eq_ignore_ascii_case("noreferrer") {
                noreferrer = on;
            }
        } else {
            for tok in part.split_ascii_whitespace() {
                noopener |= tok.eq_ignore_ascii_case("noopener");
                noreferrer |= tok.eq_ignore_ascii_case("noreferrer");
            }
        }
    }
    (noopener || noreferrer, noreferrer)
}

fn opt_str_arg(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    idx: i32,
    default: &str,
) -> Option<String> {
    if args.length() <= idx || args.get(idx).is_undefined() {
        Some(default.to_string())
    } else {
        to_rust_string(scope, args.get(idx))
    }
}

/// The address that a script wants to open. One that is not valid throws.
fn resolve_open_url(scope: &mut v8::PinScope, raw_url: &str) -> Option<url::Url> {
    let url = if raw_url.is_empty() {
        url::Url::parse("about:blank").ok()
    } else {
        resolve_url(scope, raw_url)
    };
    if url.is_none() {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'open' on 'Window': Unable to open a window with invalid URL '{raw_url}'."
            ),
            "SyntaxError",
        );
    }
    url
}

pub(super) fn win_open_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let (Some(raw_url), Some(target), Some(features)) = (
        opt_str_arg(scope, &args, 0, ""),
        opt_str_arg(scope, &args, 1, "_blank"),
        opt_str_arg(scope, &args, 2, ""),
    ) else {
        return;
    };
    let (noopener, noreferrer) = parse_window_features(&features);
    let Some(resolved_url) = resolve_open_url(scope, &raw_url) else {
        return;
    };
    let effective_target = if target.is_empty() { "_blank" } else { &target };
    if matches!(
        effective_target.to_ascii_lowercase().as_str(),
        "_self" | "_parent" | "_top"
    ) {
        if !raw_url.is_empty() {
            go_to(scope, &resolved_url, "assign");
        }
        if noopener || noreferrer {
            rv.set_null();
        } else {
            rv.set(scope.get_current_context().global(scope).into());
        }
        return;
    }
    let Some(binding) = current_tab_binding(scope) else {
        // Standalone unbound Page: preserve legacy `window.open() === null`.
        rv.set_null();
        return;
    };

    // Chrome's default popup blocker: reject programmatic popup opens unless
    // transient HTML5 user activation is active (within 5s of a trusted input).
    if !crate::js_runtime::internal_state::is_user_activation_active(scope) {
        rv.set_null();
        return;
    }

    let opener_origin = current_window_origin(scope);
    let Some(target_tab_id) = binding.context.request_open_tab(
        &binding.tab_id,
        &opener_origin,
        resolved_url.as_str(),
        effective_target,
        noopener,
        noreferrer,
    ) else {
        rv.set_null();
        return;
    };

    if noopener || noreferrer {
        rv.set_null();
    } else {
        match get_or_create_window_proxy(scope, &target_tab_id) {
            Some(proxy) => rv.set(proxy.into()),
            None => rv.set_null(),
        }
    }
}

pub(super) fn win_opener_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if get_private(scope, global, PRIV_WIN_OPENER_HAS_OVERRIDE)
        .is_some_and(|v| v.boolean_value(scope))
    {
        rv.set(
            get_private(scope, global, PRIV_WIN_OPENER_OVERRIDE)
                .unwrap_or_else(|| v8::undefined(scope).into()),
        );
        return;
    }
    // Child iframes never expose a top-level popup opener.
    if get_private(scope, global, PRIV_WIN_PARENT).is_some_and(|v| v.is_object()) {
        rv.set_null();
        return;
    }
    let opener_id = current_tab_binding(scope).and_then(|b| {
        let oid = b
            .context
            .get_inbox(&b.tab_id)
            .and_then(|i| i.opener_tab_id())
            .or(b.opener_tab_id)?;
        (oid != b.tab_id).then_some(oid)
    });
    if let Some(proxy) = opener_id.and_then(|oid| get_or_create_window_proxy(scope, &oid)) {
        rv.set(proxy.into());
    } else {
        rv.set_null();
    }
}

pub(super) fn win_opener_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    let yes = v8::Boolean::new(scope, true);
    set_private(scope, global, PRIV_WIN_OPENER_HAS_OVERRIDE, yes.into());
    set_private(scope, global, PRIV_WIN_OPENER_OVERRIDE, args.get(0));
}

pub(super) fn win_closed_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let closed = current_tab_binding(scope).is_some_and(|b| b.context.is_tab_closed(&b.tab_id));
    rv.set_bool(closed);
}

pub(super) fn win_close_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(binding) = current_tab_binding(scope) {
        binding.context.request_close_tab(&binding.tab_id);
    }
}

pub(super) fn win_focus_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(binding) = current_tab_binding(scope) {
        binding.context.request_focus_tab(&binding.tab_id);
    }
}

/// Release all cached `WindowProxy` handles and opener overrides on warm reuse.
pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    clear_global_private_map(scope, PRIV_WIN_PROXY_CACHE);
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_WIN_OPENER_HAS_OVERRIDE);
    delete_private(scope, global, PRIV_WIN_OPENER_OVERRIDE);
}
