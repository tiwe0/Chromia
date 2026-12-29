//! Native V8 implementation of `Location` (WHATWG HTML §7.4.1).
//!
//! Matches real Chrome's `[LegacyUnforgeable]` layout:
//! - `Location.prototype` carries only `constructor` and `[Symbol.toStringTag]`.
//! - All accessors (`href`, `origin`, `protocol`, `host`, `hostname`, `port`,
//!   `pathname`, `search`, `hash`, `ancestorOrigins`), methods (`assign`,
//!   `replace`, `reload`, `toString`, `valueOf`), and `[Symbol.toPrimitive]`
//!   (`undefined`, non-writable/non-enumerable/non-configurable) live directly
//!   on the `Location` `instance_template` as non-configurable own properties.
//! - Navigation mutations raise [`NavSignal`] directly in `OpState` and write
//!   `{ url, kind }` onto `globalThis._chromia.__pendingNavigation` so
//!   `Page::navigate` and `<meta refresh>` work seamlessly after `Deno` cleanup.

use super::location_members::{
    loc_assign, loc_get_ancestor_origins, loc_get_hash, loc_get_host, loc_get_hostname,
    loc_get_href, loc_get_origin, loc_get_pathname, loc_get_port, loc_get_protocol, loc_get_search,
    loc_reload, loc_replace, loc_set_hash, loc_set_host, loc_set_hostname, loc_set_href,
    loc_set_pathname, loc_set_port, loc_set_protocol, loc_set_search, loc_to_string, loc_value_of,
};
use crate::js_runtime::extensions::nav_ext::NavSignal;
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{v8, JsRuntime};
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_LOCATION_INST: &str = "__bo_location_inst__";

const SPECIAL_SCHEMES: &[&str] = &[
    "about:",
    "data:",
    "javascript:",
    "blob:",
    "mailto:",
    "tel:",
    "chrome:",
    "chrome-extension:",
    "view-source:",
];

/// Pure-POD URL breakdown backing a `Location` instance (zero `v8::Global`s).
#[derive(Debug, Clone)]
pub(super) struct LocationState {
    pub href: String,
    pub origin: String,
    pub protocol: String,
    pub host: String,
    pub hostname: String,
    pub port: String,
    pub pathname: String,
    pub search: String,
    pub hash: String,
}

impl Default for LocationState {
    fn default() -> Self {
        Self::about_blank()
    }
}

impl LocationState {
    pub(super) fn about_blank() -> Self {
        Self {
            href: "about:blank".to_string(),
            origin: "null".to_string(),
            protocol: "about:".to_string(),
            host: String::new(),
            hostname: String::new(),
            port: String::new(),
            pathname: "blank".to_string(),
            search: String::new(),
            hash: String::new(),
        }
    }

    /// Parse `raw` as an absolute URL or resolve it relative to `self.href`.
    ///
    /// Special schemes (`about:`, `data:`, `javascript:`, `blob:`, `mailto:`,
    /// `tel:`, `chrome:`, `chrome-extension:`, `view-source:`) are treated as
    /// absolute and never joined against an `http(s):` base (preserving the
    /// `location.href = 'about:blank'` regression fix).
    pub(super) fn parse_url(&mut self, raw: &str) {
        let lower = raw.to_ascii_lowercase();
        if SPECIAL_SCHEMES.iter().any(|p| lower.starts_with(p)) {
            let scheme = lower.split(':').next().unwrap_or("");
            self.href = raw.to_string();
            self.protocol = format!("{scheme}:");
            self.host.clear();
            self.hostname.clear();
            self.port.clear();
            self.pathname = if lower == "about:blank" {
                "blank".to_string()
            } else {
                String::new()
            };
            self.search.clear();
            self.hash.clear();
            self.origin = "null".to_string();
            return;
        }

        let parsed = if self.href != "about:blank" {
            url::Url::parse(&self.href)
                .ok()
                .and_then(|base| base.join(raw).ok())
                .or_else(|| url::Url::parse(raw).ok())
        } else {
            url::Url::parse(raw).ok()
        };

        if let Some(u) = parsed {
            self.apply_parsed(&u);
        } else {
            self.href = raw.to_string();
        }
    }

    pub(super) fn apply_parsed(&mut self, u: &url::Url) {
        self.href = u.as_str().to_string();
        self.protocol = format!("{}:", u.scheme());
        self.hostname = u.host_str().unwrap_or("").to_string();
        self.port = u.port().map(|p| p.to_string()).unwrap_or_default();
        self.host = if self.port.is_empty() {
            self.hostname.clone()
        } else {
            format!("{}:{}", self.hostname, self.port)
        };
        self.pathname = u.path().to_string();
        self.search = match u.query() {
            Some(q) if !q.is_empty() => format!("?{q}"),
            _ => String::new(),
        };
        self.hash = match u.fragment() {
            Some(f) if !f.is_empty() => format!("#{f}"),
            _ => String::new(),
        };
        self.origin = u.origin().ascii_serialization();
    }
}

/// Raise `NavSignal` directly in `OpState` (no `Deno.core.ops` dependency).
fn raise_nav_signal(scope: &v8::PinScope) {
    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    if let Some(sig) = borrowed.try_borrow::<NavSignal>() {
        sig.raise();
    }
}

/// Look up `globalThis._chromia`, creating a non-enumerable object if it
/// has not yet been created by `window_bootstrap.js`.
fn get_or_create_chromia<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_prop(scope, global, "_chromia") {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let obj = v8::Object::new(scope);
    let key = v8_str(scope, "_chromia")?;
    let _ = global.define_own_property(
        scope,
        key.into(),
        obj.into(),
        v8::PropertyAttribute::DONT_ENUM,
    );
    Some(obj)
}

/// Record `{ url, kind }` in `globalThis._chromia.__pendingNavigation`
/// and raise `NavSignal` in `OpState`.
pub(super) fn signal_navigation(scope: &mut v8::PinScope, url: &str, kind: &str) {
    if let Some(bo) = get_or_create_chromia(scope) {
        let nav = v8::Object::new(scope);
        if let (Some(uk), Some(uv), Some(kk), Some(kv), Some(pk)) = (
            v8_str(scope, "url"),
            v8_str(scope, url),
            v8_str(scope, "kind"),
            v8_str(scope, kind),
            v8_str(scope, "__pendingNavigation"),
        ) {
            nav.set(scope, uk.into(), uv.into());
            nav.set(scope, kk.into(), kv.into());
            bo.set(scope, pk.into(), nav.into());
        }
    }
    raise_nav_signal(scope);
}

pub(super) fn loc_state(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Rc<RefCell<LocationState>>> {
    WebIdlStore::clone_rc::<LocationState>(scope, val, InterfaceId::Location)
}

/// Return the current context's `Location` instance (creating it on demand
/// initialized from `DomState.base_url` if available).
pub(super) fn get_or_create_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_LOCATION_INST) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let mut state = LocationState::about_blank();
    let base_url = {
        let op_state = JsRuntime::op_state_from(scope);
        let borrowed = op_state.borrow();
        borrowed
            .try_borrow::<DomState>()
            .and_then(|d| d.base_url.clone())
    };
    if let Some(u) = base_url {
        state.apply_parsed(&u);
    }
    let inst =
        WebIdlStore::new_instance(scope, InterfaceId::Location, Rc::new(RefCell::new(state)))?;
    set_private(scope, global, PRIV_LOCATION_INST, inst.into());
    Some(inst)
}

/// Read the current context's `location.href` without triggering JS getters.
pub(super) fn current_href(scope: &mut v8::PinScope) -> String {
    let Some(inst) = get_or_create_location(scope) else {
        return "about:blank".to_string();
    };
    loc_state(scope, inst.into())
        .map(|rc| rc.borrow().href.clone())
        .unwrap_or_else(|| "about:blank".to_string())
}

/// Silently update the current context's `Location` URL (used by `History`'s
/// `pushState` / `replaceState` / `back` / `forward` / `go` without triggering
/// a page-reload navigation). Returns `Err(msg)` if a cross-origin URL is
/// supplied on a non-opaque origin.
pub(super) fn silent_update_from_history(
    scope: &mut v8::PinScope,
    url_arg: &str,
) -> Result<String, String> {
    let Some(inst) = get_or_create_location(scope) else {
        return Ok(url_arg.to_string());
    };
    let Some(rc) = loc_state(scope, inst.into()) else {
        return Ok(url_arg.to_string());
    };
    let mut st = rc.borrow_mut();
    if url_arg.is_empty() {
        return Ok(st.href.clone());
    }
    if st.origin == "null" {
        return Ok(url_arg.to_string());
    }
    let base =
        url::Url::parse(&st.href).map_err(|e| format!("Invalid base URL '{}': {e}", st.href))?;
    let resolved = base
        .join(url_arg)
        .map_err(|e| format!("Invalid URL '{url_arg}': {e}"))?;
    let target_origin = resolved.origin().ascii_serialization();
    if target_origin != st.origin {
        return Err(format!(
            "A history state object with URL '{}' cannot be created in a document with origin '{}' and URL '{}'.",
            resolved.as_str(),
            st.origin,
            st.href
        ));
    }
    st.apply_parsed(&resolved);
    Ok(st.href.clone())
}

/// Update the current context's `Location` URL directly without raising
/// `NavSignal` (used when initializing or navigating a child iframe realm).
pub(crate) fn set_context_location_url(scope: &mut v8::PinScope, raw: &str) {
    let Some(inst) = get_or_create_location(scope) else {
        return;
    };
    if let Some(rc) = loc_state(scope, inst.into()) {
        rc.borrow_mut().parse_url(raw);
    }
}

/// Reset the current context's `Location` URL to `about:blank` without raising
/// `NavSignal` (called during `Page::reset_for_reuse`).
pub(super) fn reset_location_for_reuse(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_LOCATION_INST) {
        if let Some(rc) = loc_state(scope, existing) {
            *rc.borrow_mut() = LocationState::about_blank();
        }
    }
}

// ---------------------------------------------------------------------------
// Global `location` & `__pendingNavigation` accessors
// ---------------------------------------------------------------------------

fn win_get_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(inst) = get_or_create_location(scope) {
        rv.set(inst.into());
    }
}

fn win_set_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(inst) = get_or_create_location(scope) else {
        return;
    };
    let val = args.get(0);
    if val.strict_equals(inst.into()) {
        return;
    }
    let Some(raw) = to_rust_string(scope, val) else {
        return;
    };
    let Some(rc) = loc_state(scope, inst.into()) else {
        return;
    };
    let new_href = {
        let mut st = rc.borrow_mut();
        st.parse_url(&raw);
        st.href.clone()
    };
    signal_navigation(scope, &new_href, "assign");
}

fn get_pending_nav_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(bo) =
        get_prop(scope, global, "_chromia").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        if let Some(v) = get_prop(scope, bo, "__pendingNavigation") {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}

fn set_pending_nav_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if let Some(bo) = get_or_create_chromia(scope) {
        if let Some(pk) = v8_str(scope, "__pendingNavigation") {
            bo.set(scope, pk.into(), val);
        }
    }
    if !val.is_null_or_undefined() {
        raise_nav_signal(scope);
    }
}

fn install_location_in_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);

    // Replace Deno's default location property if present, then install
    // unforgeable Chrome-matching `location` getter/setter using GC-collectable
    // `v8::Function`s so child iframe realms never leak isolate-lived templates.
    if let Some(loc_key) = v8_str(scope, "location") {
        let _ = global.delete(scope, loc_key.into());
        let gfn = v8::Function::builder(win_get_location)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope);
        let sfn = v8::Function::builder(win_set_location)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope);
        if let (Some(gfn), Some(sfn)) = (gfn, sfn) {
            if let Some(gn) = v8_str(scope, "get location") {
                gfn.set_name(gn);
            }
            if let Some(sn) = v8_str(scope, "set location") {
                sfn.set_name(sn);
            }
            let mut desc = v8::PropertyDescriptor::new_from_get_set(gfn.into(), sfn.into());
            desc.set_enumerable(true);
            desc.set_configurable(false);
            let _ = global.define_property(scope, loc_key.into(), &desc);
        }
    }

    let _ = get_or_create_location(scope);
}

/// Install the main-window-only `globalThis.__pendingNavigation` mirror
/// forwarding to `_chromia.__pendingNavigation`. Not registered in the
/// child-realm context hook so `iframe.contentWindow` stays completely clean.
fn install_pending_navigation_accessor(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let Some(pn_key) = v8_str(scope, "__pendingNavigation") {
        let gfn = v8::Function::builder(get_pending_nav_cb)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope);
        let sfn = v8::Function::builder(set_pending_nav_cb)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope);
        if let (Some(gfn), Some(sfn)) = (gfn, sfn) {
            let mut desc = v8::PropertyDescriptor::new_from_get_set(gfn.into(), sfn.into());
            desc.set_enumerable(false);
            desc.set_configurable(true);
            let _ = global.define_property(scope, pn_key.into(), &desc);
        }
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    let acc_attr = || v8::PropertyAttribute::DONT_DELETE;
    let meth_attr = || v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE;
    let hidden_attr = || {
        v8::PropertyAttribute::READ_ONLY
            | v8::PropertyAttribute::DONT_ENUM
            | v8::PropertyAttribute::DONT_DELETE
    };
    let sym_to_prim = v8::Symbol::get_to_primitive(scope);
    let undef: v8::Local<v8::Value> = v8::undefined(scope).into();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Location)
        .instance_getter("ancestorOrigins", loc_get_ancestor_origins, acc_attr())
        .instance_getter_setter("href", loc_get_href, loc_set_href, acc_attr())
        .instance_getter("origin", loc_get_origin, acc_attr())
        .instance_getter_setter("protocol", loc_get_protocol, loc_set_protocol, acc_attr())
        .instance_getter_setter("host", loc_get_host, loc_set_host, acc_attr())
        .instance_getter_setter("hostname", loc_get_hostname, loc_set_hostname, acc_attr())
        .instance_getter_setter("port", loc_get_port, loc_set_port, acc_attr())
        .instance_getter_setter("pathname", loc_get_pathname, loc_set_pathname, acc_attr())
        .instance_getter_setter("search", loc_get_search, loc_set_search, acc_attr())
        .instance_getter_setter("hash", loc_get_hash, loc_set_hash, acc_attr())
        .instance_method("assign", loc_assign, 1, meth_attr())
        .instance_method("reload", loc_reload, 0, meth_attr())
        .instance_method("replace", loc_replace, 1, meth_attr())
        .instance_method("toString", loc_to_string, 0, meth_attr())
        .instance_method("valueOf", loc_value_of, 0, hidden_attr())
        .instance_symbol_const(sym_to_prim, undef, hidden_attr())
        .finish();

    install_location_in_context(scope);
    install_pending_navigation_accessor(scope);
    WebIdlStore::register_context_hook(scope, install_location_in_context);
}
