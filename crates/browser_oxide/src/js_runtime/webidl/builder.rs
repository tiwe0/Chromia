//! Ergonomic `InterfaceBuilder` and shared V8 conversion/iterator/exception
//! helpers for defining genuine native WebIDL interfaces.
//!
//! Every constructor, prototype method, getter/setter, and static method built
//! through [`InterfaceBuilder`] is a true `v8::FunctionTemplate` API function:
//! - `Function.prototype.toString` and `class K extends fn {}` natively report
//!   `[native code]` with zero JS source text.
//! - Prototype methods and accessors carry a `v8::Signature` bound to the
//!   interface's `FunctionTemplate`, so `.call({})` throws genuine V8
//!   `TypeError: Illegal invocation`.
//! - Property descriptors match WebIDL / Chrome 148:
//!   * Global constructor: `{ writable: true, enumerable: false, configurable: true }`
//!   * `Ctor.prototype`: `{ writable: false, enumerable: false, configurable: false }`
//!   * Prototype & static methods: `{ writable: true, enumerable: true, configurable: true }`
//!   * Prototype accessors: `{ enumerable: true, configurable: true }`, named `get <p>` / `set <p>`
//!   * Constants (on ctor & proto): `{ writable: false, enumerable: true, configurable: false }`
//!   * `Symbol.toStringTag`: `{ writable: false, enumerable: false, configurable: true }`

use super::dom_exception;
use super::store::{InterfaceId, WebIdlStore, INTERNAL_FIELD_COUNT};
use deno_core::v8;

/// Convenience wrapper for allocating a `v8::String`.
#[inline]
pub fn v8_str<'s>(scope: &mut v8::PinScope<'s, '_>, s: &str) -> Option<v8::Local<'s, v8::String>> {
    v8::String::new(scope, s)
}

/// Throw a V8 `TypeError` with `msg`.
pub fn throw_type_error(scope: &mut v8::PinScope, msg: &str) {
    if let Some(s) = v8::String::new(scope, msg) {
        let err = v8::Exception::type_error(scope, s);
        scope.throw_exception(err);
    }
}

/// Throw a V8 `RangeError` with `msg`.
pub fn throw_range_error(scope: &mut v8::PinScope, msg: &str) {
    if let Some(s) = v8::String::new(scope, msg) {
        let err = v8::Exception::range_error(scope, s);
        scope.throw_exception(err);
    }
}

/// Construct and throw a native `DOMException(msg, name)` (falling back to a
/// generic V8 `Error` only if `DOMException` is not yet registered).
pub fn throw_dom_exception(scope: &mut v8::PinScope, msg: &str, name: &str) {
    if let Some(ex) = dom_exception::new_dom_exception(scope, msg, name) {
        scope.throw_exception(ex.into());
    } else if let Some(s) = v8::String::new(scope, &format!("{name}: {msg}")) {
        let err = v8::Exception::error(scope, s);
        scope.throw_exception(err);
    }
}

/// Guard for WebIDL constructors: verifies `args.is_construct_call()` and
/// throws Chrome's standard `TypeError` if invoked without `new`.
pub fn require_construct_call(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    iface_name: &str,
) -> bool {
    if args.is_construct_call() {
        true
    } else {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': Please use the 'new' operator, \
                 this DOM object constructor cannot be called as a function."
            ),
        );
        false
    }
}

/// Constructor callback for non-constructable interfaces (e.g. `AbortSignal`).
fn illegal_constructor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(scope, "Illegal constructor");
}

/// Read property `key` from `obj`.
pub fn get_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let k = v8::String::new(scope, key)?;
    obj.get(scope, k.into())
}

/// Read an API-private property (`v8::Private::for_api`) from `obj`.
///
/// Private slots live on the V8 JS object itself (unreachable from JS) so V8's
/// GC traces cycles naturally without creating uncollectable Rust `v8::Global`
/// strong roots.
pub fn get_private<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    name: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let key_str = v8::String::new(scope, name)?;
    let key = v8::Private::for_api(scope, Some(key_str));
    obj.get_private(scope, key)
}

/// Set an API-private property (`v8::Private::for_api`) on `obj`.
pub fn set_private(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    value: v8::Local<v8::Value>,
) -> bool {
    let Some(key_str) = v8::String::new(scope, name) else {
        return false;
    };
    let key = v8::Private::for_api(scope, Some(key_str));
    obj.set_private(scope, key, value).unwrap_or(false)
}

/// Delete an API-private property (`v8::Private::for_api`) from `obj`.
pub fn delete_private(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, name: &str) -> bool {
    let Some(key_str) = v8::String::new(scope, name) else {
        return false;
    };
    let key = v8::Private::for_api(scope, Some(key_str));
    obj.delete_private(scope, key).unwrap_or(false)
}

/// Get or lazily create a per-context `v8::Map` stored in a `v8::Private` slot
/// on `context.global(scope)`.
///
/// Storing JS callbacks, targets, or state values inside a private `v8::Map`
/// (keyed by integer IDs or JS objects) avoids holding `v8::Global` handles in
/// Rust structs, letting V8's GC trace and collect cyclic JS graphs cleanly.
pub fn get_or_create_global_private_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    priv_key: &str,
) -> Option<v8::Local<'s, v8::Map>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, priv_key) {
        if let Ok(map) = v8::Local::<v8::Map>::try_from(existing) {
            return Some(map);
        }
    }
    let map = v8::Map::new(scope);
    set_private(scope, global, priv_key, map.into());
    Some(map)
}

/// Clear a per-context `v8::Map` stored via [`get_or_create_global_private_map`]
/// (no-op if never created). Useful in `reset_for_reuse` hooks.
pub fn clear_global_private_map(scope: &mut v8::PinScope, priv_key: &str) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, priv_key) {
        if let Ok(map) = v8::Local::<v8::Map>::try_from(existing) {
            map.clear();
        }
    }
}

/// Expose a legacy Window alias (e.g. `WebKitCSSMatrix === DOMMatrix` or
/// `WebKitMutationObserver === MutationObserver`) non-enumerably on `globalThis`
/// in the current context.
pub fn define_alias_on_global(
    scope: &mut v8::PinScope,
    alias_name: &str,
    target: InterfaceId,
) -> bool {
    let Some(ctor) = WebIdlStore::get_constructor(scope, target) else {
        return false;
    };
    define_on_global(scope, alias_name, ctor.into())
}

/// Read an optional string property from a JS dictionary object.
/// Returns `None` when the property is absent or `undefined`.
pub fn get_opt_string(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Option<String> {
    let val = get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return None;
    }
    Some(val.to_string(scope)?.to_rust_string_lossy(scope))
}

/// Read an optional boolean property from a JS dictionary object.
/// Returns `None` when the property is absent or `undefined`.
pub fn get_opt_bool(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Option<bool> {
    let val = get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return None;
    }
    Some(val.boolean_value(scope))
}

/// Read an optional numeric property from a JS dictionary object.
/// Returns `None` when the property is absent or `undefined`.
pub fn get_opt_f64(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, key: &str) -> Option<f64> {
    let val = get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return None;
    }
    val.number_value(scope)
}

/// Convert any JS value to a Rust `String` using JS `ToString` semantics,
/// returning `None` if `ToString` throws (e.g. a `Symbol`).
pub fn to_rust_string(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Option<String> {
    val.to_string(scope).map(|s| s.to_rust_string_lossy(scope))
}

/// Define a property on the current context's `globalThis` with standard
/// WebIDL constructor attributes (`{ writable: true, enumerable: false, configurable: true }`).
pub fn define_on_global(scope: &mut v8::PinScope, name: &str, value: v8::Local<v8::Value>) -> bool {
    let global = scope.get_current_context().global(scope);
    let Some(key) = v8::String::new(scope, name) else {
        return false;
    };
    global
        .define_own_property(scope, key.into(), value, v8::PropertyAttribute::DONT_ENUM)
        .unwrap_or(false)
}

/// Instantiate a previously registered [`InterfaceId`]'s `FunctionTemplate` in
/// the current context and expose it non-enumerably on `globalThis`.
pub fn install_template_on_global<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: InterfaceId,
) -> Option<v8::Local<'s, v8::Function>> {
    let tmpl = WebIdlStore::get_template(scope, id)?;
    let func = tmpl.get_function(scope)?;
    if let Some(name) = v8::String::new(scope, id.name()) {
        func.set_name(name);
    }
    // WebIDL §3.7.1: an interface inheriting from another WebIDL interface
    // sets `Object.getPrototypeOf(SubCtor) === SuperCtor` (matching Chrome 148
    // for `CustomEvent -> Event`, `AbortSignal -> EventTarget`, `File -> Blob`,
    // while `DOMException.parent() == None` stays `Function.prototype`).
    if let Some(parent_id) = id.parent() {
        if let Some(parent_ctor) = WebIdlStore::get_constructor(scope, parent_id) {
            func.set_prototype(scope, parent_ctor.into());
        }
    }
    define_on_global(scope, id.name(), func.into());
    Some(func)
}

/// Alias `Ctor.prototype[Symbol.iterator] = Ctor.prototype[method_name]` in the
/// current context (`{ writable: true, enumerable: false, configurable: true }`).
pub fn set_symbol_iterator_alias(
    scope: &mut v8::PinScope,
    id: InterfaceId,
    method_name: &str,
) -> bool {
    let Some(proto) = WebIdlStore::get_prototype(scope, id) else {
        return false;
    };
    let Some(method) = get_prop(scope, proto, method_name) else {
        return false;
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    proto
        .define_own_property(
            scope,
            sym_iter.into(),
            method,
            v8::PropertyAttribute::DONT_ENUM,
        )
        .unwrap_or(false)
}

/// Create a genuine native V8 iterator (`%ArrayIterator%`, inheriting from
/// `%IteratorPrototype%` with native `next()`) yielding the elements of `items`.
///
/// Ideal for `URLSearchParams`, `Headers`, and `FormData` `entries()`, `keys()`,
/// `values()`, and `[Symbol.iterator]`.
pub fn make_array_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Value>> {
    let arr = v8::Array::new_with_elements(scope, items);
    let sym_iter = v8::Symbol::get_iterator(scope);
    let iter_fn_val = arr.get(scope, sym_iter.into())?;
    let iter_fn = v8::Local::<v8::Function>::try_from(iter_fn_val).ok()?;
    iter_fn.call(scope, arr.into(), &[])
}

/// Create a native `Promise` resolved with `val`.
pub fn make_resolved_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    resolver.resolve(scope, val);
    Some(resolver.get_promise(scope))
}

/// Create a native `Promise` rejected with `reason`.
pub fn make_rejected_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reason: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    resolver.reject(scope, reason);
    Some(resolver.get_promise(scope))
}

/// Declarative builder for registering a native V8 WebIDL interface.
pub struct InterfaceBuilder<'s, 'p, 'i> {
    scope: &'p mut v8::PinScope<'s, 'i>,
    id: InterfaceId,
    tmpl: v8::Local<'s, v8::FunctionTemplate>,
    sig: v8::Local<'s, v8::Signature>,
}

impl<'s, 'p, 'i> InterfaceBuilder<'s, 'p, 'i> {
    /// Start building a constructable native WebIDL interface.
    pub fn new(
        scope: &'p mut v8::PinScope<'s, 'i>,
        id: InterfaceId,
        ctor: impl v8::MapFnTo<v8::FunctionCallback>,
        ctor_length: i32,
    ) -> Self {
        WebIdlStore::ensure(scope);
        let tmpl = v8::FunctionTemplate::builder(ctor)
            .length(ctor_length)
            .build(scope);
        if let Some(name) = v8::String::new(scope, id.name()) {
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
        Self {
            scope,
            id,
            tmpl,
            sig,
        }
    }

    /// Start building a non-constructable interface (`new Ctor()` throws
    /// `TypeError: Illegal constructor`), such as `AbortSignal`.
    pub fn illegal_constructor(scope: &'p mut v8::PinScope<'s, 'i>, id: InterfaceId) -> Self {
        Self::new(scope, id, illegal_constructor_cb, 0)
    }

    /// Inherit from a previously registered parent WebIDL interface.
    pub fn inherit(self, parent: InterfaceId) -> Self {
        if let Some(parent_tmpl) = WebIdlStore::get_template(self.scope, parent) {
            self.tmpl.inherit(parent_tmpl);
        }
        self
    }

    /// Add a signature-checked prototype method (`Illegal invocation` on invalid
    /// `this`).
    pub fn method(
        self,
        name: &str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
        length: i32,
    ) -> Self {
        let method = v8::FunctionTemplate::builder(cb)
            .length(length)
            .signature(self.sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(key) = v8::String::new(self.scope, name) {
            method.set_class_name(key);
            self.tmpl.prototype_template(self.scope).set_with_attr(
                key.into(),
                method.into(),
                v8::PropertyAttribute::NONE,
            );
        }
        self
    }

    /// Add a prototype method WITHOUT a `v8::Signature` check (for interfaces
    /// like `EventTarget` whose methods must also accept `globalThis`/`Window`
    /// and perform explicit brand validation inside Rust).
    pub fn method_unchecked(
        self,
        name: &str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
        length: i32,
    ) -> Self {
        let method = v8::FunctionTemplate::builder(cb)
            .length(length)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(key) = v8::String::new(self.scope, name) {
            method.set_class_name(key);
            self.tmpl.prototype_template(self.scope).set_with_attr(
                key.into(),
                method.into(),
                v8::PropertyAttribute::NONE,
            );
        }
        self
    }

    /// Add a signature-checked read-only prototype getter (`get <name>`).
    pub fn getter(self, name: &str, get_cb: impl v8::MapFnTo<v8::FunctionCallback>) -> Self {
        let getter = v8::FunctionTemplate::builder(get_cb)
            .length(0)
            .signature(self.sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(gname) = v8::String::new(self.scope, &format!("get {name}")) {
            getter.set_class_name(gname);
        }
        if let Some(key) = v8::String::new(self.scope, name) {
            self.tmpl
                .prototype_template(self.scope)
                .set_accessor_property(key.into(), Some(getter), None, v8::PropertyAttribute::NONE);
        }
        self
    }

    /// Add a signature-checked read-write prototype accessor (`get <name>` and
    /// `set <name>`).
    pub fn getter_setter(
        self,
        name: &str,
        get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
        set_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    ) -> Self {
        let getter = v8::FunctionTemplate::builder(get_cb)
            .length(0)
            .signature(self.sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(gname) = v8::String::new(self.scope, &format!("get {name}")) {
            getter.set_class_name(gname);
        }
        let setter = v8::FunctionTemplate::builder(set_cb)
            .length(1)
            .signature(self.sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(sname) = v8::String::new(self.scope, &format!("set {name}")) {
            setter.set_class_name(sname);
        }
        if let Some(key) = v8::String::new(self.scope, name) {
            self.tmpl
                .prototype_template(self.scope)
                .set_accessor_property(
                    key.into(),
                    Some(getter),
                    Some(setter),
                    v8::PropertyAttribute::NONE,
                );
        }
        self
    }

    /// Add a static method directly on the constructor.
    pub fn static_method(
        self,
        name: &str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
        length: i32,
    ) -> Self {
        let method = v8::FunctionTemplate::builder(cb)
            .length(length)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(key) = v8::String::new(self.scope, name) {
            method.set_class_name(key);
            self.tmpl
                .set_with_attr(key.into(), method.into(), v8::PropertyAttribute::NONE);
        }
        self
    }

    /// Add a static read-only getter directly on the constructor (`get <name>`),
    /// e.g. `PerformanceObserver.supportedEntryTypes`.
    pub fn static_getter(self, name: &str, get_cb: impl v8::MapFnTo<v8::FunctionCallback>) -> Self {
        let getter = v8::FunctionTemplate::builder(get_cb)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(gname) = v8::String::new(self.scope, &format!("get {name}")) {
            getter.set_class_name(gname);
        }
        if let Some(key) = v8::String::new(self.scope, name) {
            self.tmpl.set_accessor_property(
                key.into(),
                Some(getter),
                None,
                v8::PropertyAttribute::NONE,
            );
        }
        self
    }

    /// Add a signature-checked symbol-keyed prototype method (e.g.
    /// `[Symbol.toPrimitive]`) with `{ writable: true, enumerable: false, configurable: true }`.
    pub fn symbol_method(
        self,
        sym: v8::Local<'s, v8::Symbol>,
        fn_name: &str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
        length: i32,
    ) -> Self {
        let method = v8::FunctionTemplate::builder(cb)
            .length(length)
            .signature(self.sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(n) = v8::String::new(self.scope, fn_name) {
            method.set_class_name(n);
        }
        self.tmpl.prototype_template(self.scope).set_with_attr(
            sym.into(),
            method.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
        self
    }

    /// Attach a V8 named-property interceptor on this interface's
    /// `instance_template` (e.g. `Storage` named item getter/setter/deleter/enumerator).
    pub fn named_property_handler(self, cfg: v8::NamedPropertyHandlerConfiguration<'s>) -> Self {
        self.tmpl
            .instance_template(self.scope)
            .set_named_property_handler(cfg);
        self
    }

    /// Attach a V8 indexed-property interceptor on this interface's
    /// `instance_template` (e.g. `Storage` numeric-string keys `localStorage[0]`).
    pub fn indexed_property_handler(
        self,
        cfg: v8::IndexedPropertyHandlerConfiguration<'s>,
    ) -> Self {
        self.tmpl
            .instance_template(self.scope)
            .set_indexed_property_handler(cfg);
        self
    }

    /// Add a signature-checked read-only getter directly on the
    /// `instance_template` (used for `[LegacyUnforgeable]` interfaces like
    /// `Location` where Chrome defines accessors on the instance rather than
    /// `Location.prototype`).
    pub fn instance_getter(
        self,
        name: &str,
        get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
        attr: v8::PropertyAttribute,
    ) -> Self {
        let getter = v8::FunctionTemplate::builder(get_cb)
            .length(0)
            .signature(self.sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(gname) = v8::String::new(self.scope, &format!("get {name}")) {
            getter.set_class_name(gname);
        }
        if let Some(key) = v8::String::new(self.scope, name) {
            self.tmpl
                .instance_template(self.scope)
                .set_accessor_property(key.into(), Some(getter), None, attr);
        }
        self
    }

    /// Add a signature-checked read-write accessor directly on the
    /// `instance_template` (e.g. `Location`'s `[LegacyUnforgeable]` `href`).
    pub fn instance_getter_setter(
        self,
        name: &str,
        get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
        set_cb: impl v8::MapFnTo<v8::FunctionCallback>,
        attr: v8::PropertyAttribute,
    ) -> Self {
        let getter = v8::FunctionTemplate::builder(get_cb)
            .length(0)
            .signature(self.sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(gname) = v8::String::new(self.scope, &format!("get {name}")) {
            getter.set_class_name(gname);
        }
        let setter = v8::FunctionTemplate::builder(set_cb)
            .length(1)
            .signature(self.sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(sname) = v8::String::new(self.scope, &format!("set {name}")) {
            setter.set_class_name(sname);
        }
        if let Some(key) = v8::String::new(self.scope, name) {
            self.tmpl
                .instance_template(self.scope)
                .set_accessor_property(key.into(), Some(getter), Some(setter), attr);
        }
        self
    }

    /// Add a signature-checked method directly on the `instance_template`
    /// (e.g. `Location`'s `[LegacyUnforgeable]` `assign`/`replace`/`reload`/`toString`).
    pub fn instance_method(
        self,
        name: &str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
        length: i32,
        attr: v8::PropertyAttribute,
    ) -> Self {
        let method = v8::FunctionTemplate::builder(cb)
            .length(length)
            .signature(self.sig)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(self.scope);
        if let Some(key) = v8::String::new(self.scope, name) {
            method.set_class_name(key);
            self.tmpl
                .instance_template(self.scope)
                .set_with_attr(key.into(), method.into(), attr);
        }
        self
    }

    /// Define a symbol-keyed constant property directly on the
    /// `instance_template` (e.g. `location[Symbol.toPrimitive] = undefined`).
    pub fn instance_symbol_const(
        self,
        sym: v8::Local<'s, v8::Symbol>,
        value: v8::Local<'s, v8::Value>,
        attr: v8::PropertyAttribute,
    ) -> Self {
        self.tmpl
            .instance_template(self.scope)
            .set_with_attr(sym.into(), value.into(), attr);
        self
    }

    /// Add a read-only, non-configurable, enumerable numeric WebIDL constant
    /// on BOTH the constructor and the prototype.
    pub fn constant_u32(self, name: &str, value: u32) -> Self {
        if let Some(key) = v8::String::new(self.scope, name) {
            let v = v8::Integer::new_from_unsigned(self.scope, value);
            self.tmpl.set_with_attr(
                key.into(),
                v.into(),
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
            );
            self.tmpl.prototype_template(self.scope).set_with_attr(
                key.into(),
                v.into(),
                v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
            );
        }
        self
    }

    /// Register the `FunctionTemplate` in [`WebIdlStore`] and install its
    /// constructor non-enumerably on `globalThis` in the current context.
    pub fn finish(self) -> Option<v8::Local<'s, v8::Function>> {
        WebIdlStore::register_template(self.scope, self.id, self.tmpl);
        install_template_on_global(self.scope, self.id)
    }
}
