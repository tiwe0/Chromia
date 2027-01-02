//! Native V8 `WorkerLocation` (`506`) and unchecked `FunctionTemplate` helpers
//! for Worker global scopes (`globalThis` uses `set_prototype`, so scope
//! prototype getters/methods enforce explicit `strict_equals(global)` checks).

use deno_core::v8;

use super::OP_WORKER_SELF_URL;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, illegal_constructor_cb, set_private, v8_str,
};
use crate::js_runtime::webidl::store::{INTERNAL_FIELD_COUNT, InterfaceId, WebIdlStore};

const PRIV_WGS_LOCATION: &str = "__chromia_wgs_location__";

pub(super) struct WorkerLocationState {
    pub(super) href: String,
    pub(super) origin: String,
    protocol: String,
    host: String,
    hostname: String,
    port: String,
    pathname: String,
    search: String,
    hash: String,
}

impl WorkerLocationState {
    fn parse(raw: &str) -> Option<Self> {
        let parsed = url::Url::parse(raw).ok()?;
        let scheme = parsed.scheme();
        let protocol = format!("{scheme}:");
        let hostname = parsed.host_str().unwrap_or("").to_string();
        let port = parsed.port().map(|p| p.to_string()).unwrap_or_default();
        let host = if port.is_empty() {
            hostname.clone()
        } else {
            format!("{hostname}:{port}")
        };
        let origin = if scheme == "blob" {
            let rest = raw.strip_prefix("blob:").unwrap_or("");
            url::Url::parse(rest)
                .ok()
                .filter(|u| matches!(u.scheme(), "http" | "https"))
                .map(|u| u.origin().ascii_serialization())
                .unwrap_or_else(|| "null".to_string())
        } else {
            parsed.origin().ascii_serialization()
        };
        let search = parsed
            .query()
            .filter(|q| !q.is_empty())
            .map(|q| format!("?{q}"))
            .unwrap_or_default();
        let hash = parsed
            .fragment()
            .filter(|f| !f.is_empty())
            .map(|f| format!("#{f}"))
            .unwrap_or_default();
        Some(Self {
            href: parsed.as_str().to_string(),
            origin,
            protocol,
            host,
            hostname,
            port,
            pathname: parsed.path().to_string(),
            search,
            hash,
        })
    }
}

macro_rules! wl_getter {
    ($fn_name:ident, $field:ident) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let val = WebIdlStore::with_state::<WorkerLocationState, _>(
                scope,
                args.this().into(),
                InterfaceId::WorkerLocation,
                |st| st.$field.clone(),
            )
            .unwrap_or_default();
            if let Some(s) = v8_str(scope, &val) {
                rv.set(s.into());
            }
        }
    };
}

wl_getter!(wl_href, href);
wl_getter!(wl_origin, origin);
wl_getter!(wl_protocol, protocol);
wl_getter!(wl_host, host);
wl_getter!(wl_hostname, hostname);
wl_getter!(wl_port, port);
wl_getter!(wl_pathname, pathname);
wl_getter!(wl_search, search);
wl_getter!(wl_hash, hash);

fn read_worker_self_url(scope: &mut v8::PinScope) -> String {
    let Some(op) = WebIdlStore::get_captured_fn(scope, OP_WORKER_SELF_URL) else {
        return String::new();
    };
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    v8::tc_scope!(let tc, scope);
    op.call(tc, recv, &[])
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(tc))
        .unwrap_or_default()
}

pub(super) fn ensure_worker_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WGS_LOCATION)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let raw = read_worker_self_url(scope);
    if raw.is_empty() {
        return None;
    }
    let st = WorkerLocationState::parse(&raw)?;
    let loc = WebIdlStore::new_instance(scope, InterfaceId::WorkerLocation, st)?;
    set_private(scope, global, PRIV_WGS_LOCATION, loc.into());
    Some(loc)
}

/// What `location.href` is in the worker of `scope`.
pub(crate) fn href_of_worker(scope: &mut v8::PinScope) -> Option<String> {
    let location = ensure_worker_location(scope)?;
    let href = |state: &WorkerLocationState| state.href.clone();
    WebIdlStore::with_state(scope, location.into(), InterfaceId::WorkerLocation, href)
}

pub(super) fn install_worker_location(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::WorkerLocation)
        .getter("href", wl_href)
        .getter("origin", wl_origin)
        .getter("protocol", wl_protocol)
        .getter("host", wl_host)
        .getter("hostname", wl_hostname)
        .getter("port", wl_port)
        .getter("pathname", wl_pathname)
        .getter("search", wl_search)
        .getter("hash", wl_hash)
        .method("toString", wl_href, 0)
        .finish();
}

// ---------------------------------------------------------------------------
// Unchecked template builders for Worker global scope interfaces
// ---------------------------------------------------------------------------

pub(super) fn new_scope_template<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: InterfaceId,
    parent: InterfaceId,
) -> v8::Local<'s, v8::FunctionTemplate> {
    let name = v8_str(scope, id.name());
    let tmpl = v8::FunctionTemplate::builder(illegal_constructor_cb)
        .length(0)
        .data(name.map_or_else(|| v8::undefined(scope).into(), Into::into))
        .build(scope);
    if let Some(n) = name {
        tmpl.set_class_name(n);
        let tag_sym = v8::Symbol::get_to_string_tag(scope);
        tmpl.prototype_template(scope).set_with_attr(
            tag_sym.into(),
            n.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    tmpl.read_only_prototype();
    tmpl.instance_template(scope)
        .set_internal_field_count(INTERNAL_FIELD_COUNT);
    if let Some(parent_tmpl) = WebIdlStore::get_template(scope, parent) {
        tmpl.inherit(parent_tmpl);
    }
    tmpl
}

pub(super) fn add_getter(
    scope: &mut v8::PinScope,
    tmpl: v8::Local<v8::FunctionTemplate>,
    name: &str,
    get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let getter = v8::FunctionTemplate::builder(get_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(gn) = v8_str(scope, &format!("get {name}")) {
        getter.set_class_name(gn);
    }
    if let Some(k) = v8_str(scope, name) {
        tmpl.prototype_template(scope).set_accessor_property(
            k.into(),
            Some(getter),
            None,
            v8::PropertyAttribute::NONE,
        );
    }
}

pub(super) fn add_getter_setter(
    scope: &mut v8::PinScope,
    tmpl: v8::Local<v8::FunctionTemplate>,
    name: &str,
    get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    set_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let getter = v8::FunctionTemplate::builder(get_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(gn) = v8_str(scope, &format!("get {name}")) {
        getter.set_class_name(gn);
    }
    let setter = v8::FunctionTemplate::builder(set_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(sn) = v8_str(scope, &format!("set {name}")) {
        setter.set_class_name(sn);
    }
    if let Some(k) = v8_str(scope, name) {
        tmpl.prototype_template(scope).set_accessor_property(
            k.into(),
            Some(getter),
            Some(setter),
            v8::PropertyAttribute::NONE,
        );
    }
}

pub(super) fn add_method(
    scope: &mut v8::PinScope,
    tmpl: v8::Local<v8::FunctionTemplate>,
    name: &str,
    len: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let f = v8::FunctionTemplate::builder(cb)
        .length(len)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(k) = v8_str(scope, name) {
        f.set_class_name(k);
        tmpl.prototype_template(scope).set_with_attr(
            k.into(),
            f.into(),
            v8::PropertyAttribute::NONE,
        );
    }
}

pub(super) fn add_constant_u32(
    scope: &mut v8::PinScope,
    tmpl: v8::Local<v8::FunctionTemplate>,
    name: &str,
    value: u32,
) {
    if let Some(k) = v8_str(scope, name) {
        let v = v8::Integer::new_from_unsigned(scope, value);
        tmpl.set_with_attr(
            k.into(),
            v.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
        );
        tmpl.prototype_template(scope).set_with_attr(
            k.into(),
            v.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
        );
    }
}
