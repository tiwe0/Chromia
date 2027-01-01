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
//! - Property descriptors match WebIDL / Chrome:
//!   * Global constructor: `{ writable: true, enumerable: false, configurable: true }`
//!   * `Ctor.prototype`: `{ writable: false, enumerable: false, configurable: false }`
//!   * Prototype & static methods: `{ writable: true, enumerable: true, configurable: true }`
//!   * Prototype accessors: `{ enumerable: true, configurable: true }`, named `get <p>` / `set <p>`
//!   * Constants (on ctor & proto): `{ writable: false, enumerable: true, configurable: false }`
//!   * `Symbol.toStringTag`: `{ writable: false, enumerable: false, configurable: true }`

mod helpers;
pub mod reflect;

pub use helpers::*;
pub(crate) use helpers::{
    try_get_opt_bool, try_get_opt_f64, try_get_opt_i32, try_get_opt_string, try_get_opt_u32,
    try_get_prop,
};
pub use reflect::{
    ReflectAttr, ReflectKind, parse_html_f64, parse_html_i32, parse_html_u32, resolve_reflected_url,
};

use super::store::{INTERNAL_FIELD_COUNT, InterfaceId, WebIdlStore};
use deno_core::v8;

/// Constructor callback for non-constructable interfaces (e.g. `AbortSignal`).
fn illegal_constructor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(scope, "Illegal constructor");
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

    /// Inherit from a previously registered parent WebIDL interface (materializing
    /// any deferred lazy parent subsystem on demand).
    pub fn inherit(self, parent: InterfaceId) -> Self {
        let parent_tmpl = match WebIdlStore::get_template(self.scope, parent) {
            Some(t) => Some(t),
            None => {
                crate::js_runtime::webidl::lazy::ensure_interface_template(self.scope, parent);
                WebIdlStore::get_template(self.scope, parent)
            }
        };
        if let Some(parent_tmpl) = parent_tmpl {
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
    /// `instance_template` (e.g. `Storage`, `HTMLCollection`, `CSSStyleDeclaration`).
    pub fn named_property_handler(self, cfg: v8::NamedPropertyHandlerConfiguration<'s>) -> Self {
        self.tmpl
            .instance_template(self.scope)
            .set_named_property_handler(cfg);
        self
    }

    /// Attach a V8 indexed-property interceptor on this interface's
    /// `instance_template` (e.g. `Storage`, `DOMTokenList`, `NodeList`, `HTMLCollection`).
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
