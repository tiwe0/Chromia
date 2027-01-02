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
mod spec;

pub use helpers::*;
pub(crate) use helpers::{
    collect_iterable, define_interface_on_global, named_constructor, try_get_opt_bool,
    try_get_opt_f64, try_get_opt_i32, try_get_opt_string, try_get_opt_u32, try_get_prop, was_ended,
};
pub use reflect::{ReflectAttr, ReflectKind, parse_html_f64, parse_html_i32, parse_html_u32};

pub(crate) use spec::InterfaceSpec;

use super::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use spec::{Callback, Member, On, Template};

/// Constructor callback for non-constructable interfaces (e.g. `AbortSignal`).
/// Its data is the name of the interface.
pub(super) fn illegal_constructor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.is_construct_call() {
        let name = args.data().to_rust_string_lossy(scope);
        let message = format!("Failed to construct '{name}': Illegal constructor");
        throw_type_error(scope, &message);
    } else {
        throw_type_error(scope, "Illegal constructor");
    }
}

/// Constructor callback for the interfaces of HTML elements. They can only be
/// called by a custom element that extends them.
fn html_constructor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let name = args.data().to_rust_string_lossy(scope);
    if require_construct_call(scope, &args, &name) {
        illegal_constructor_cb(scope, args, rv);
    }
}

/// Declarative builder for registering a native V8 WebIDL interface.
///
/// It records the interface and leaves the V8 template to the first use. Only
/// calls that cannot be recorded, such as those that take V8 handles, need the
/// template at once.
pub struct InterfaceBuilder<'s, 'p, 'i> {
    scope: &'p mut v8::PinScope<'s, 'i>,
    spec: InterfaceSpec,
    /// The template, once a call needed it.
    built: Option<Template<'s>>,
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
        Self {
            scope,
            spec: InterfaceSpec {
                id,
                constructor: Callback::new(ctor),
                constructor_length: ctor_length,
                parent: None,
                members: Vec::new(),
            },
            built: None,
        }
    }

    /// Start building a non-constructable interface (`new Ctor()` throws
    /// `TypeError: Illegal constructor`), such as `AbortSignal`.
    pub fn illegal_constructor(scope: &'p mut v8::PinScope<'s, 'i>, id: InterfaceId) -> Self {
        if id.has_html_constructor() {
            Self::new(scope, id, html_constructor_cb, 0)
        } else {
            Self::new(scope, id, illegal_constructor_cb, 0)
        }
    }

    fn add(mut self, member: Member) -> Self {
        match self.built {
            Some(template) => template.add(self.scope, &member),
            None => self.spec.members.push(member),
        }
        self
    }

    /// The template with everything recorded so far.
    fn template(&mut self) -> Template<'s> {
        *self
            .built
            .get_or_insert_with(|| self.spec.build(self.scope))
    }

    /// Inherit from a previously registered parent WebIDL interface.
    pub fn inherit(mut self, parent: InterfaceId) -> Self {
        if let Some(template) = self.built {
            template.inherit(self.scope, parent);
        } else if WebIdlStore::is_registered(self.scope, parent) {
            self.spec.parent = Some(parent);
        }
        self
    }

    /// Add a signature-checked prototype method (`Illegal invocation` on invalid
    /// `this`).
    pub fn method(
        self,
        name: &'static str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
        length: i32,
    ) -> Self {
        self.add(Member::Method {
            on: On::Prototype,
            name,
            callback: Callback::new(cb),
            length,
            checked: true,
            is_iterator: false,
        })
    }

    /// Like [`Self::method`], for the one that `[Symbol.iterator]` is as well.
    pub fn iterator_method(
        self,
        name: &'static str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
    ) -> Self {
        self.add(Member::Method {
            on: On::Prototype,
            name,
            callback: Callback::new(cb),
            length: 0,
            checked: true,
            is_iterator: true,
        })
    }

    /// Add a prototype method WITHOUT a `v8::Signature` check (for interfaces
    /// like `EventTarget` whose methods must also accept `globalThis`/`Window`
    /// and perform explicit brand validation inside Rust).
    pub fn method_unchecked(
        self,
        name: &'static str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
        length: i32,
    ) -> Self {
        self.add(Member::Method {
            on: On::Prototype,
            name,
            callback: Callback::new(cb),
            length,
            checked: false,
            is_iterator: false,
        })
    }

    /// Add a signature-checked read-only prototype getter (`get <name>`).
    pub fn getter(
        self,
        name: &'static str,
        get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    ) -> Self {
        self.add(Member::Accessor {
            on: On::Prototype,
            name,
            get: Callback::new(get_cb),
            set: None,
            checked: true,
        })
    }

    /// Add a signature-checked read-write prototype accessor (`get <name>` and
    /// `set <name>`).
    pub fn getter_setter(
        self,
        name: &'static str,
        get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
        set_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    ) -> Self {
        self.add(Member::Accessor {
            on: On::Prototype,
            name,
            get: Callback::new(get_cb),
            set: Some(Callback::new(set_cb)),
            checked: true,
        })
    }

    /// Add a static method directly on the constructor.
    pub fn static_method(
        self,
        name: &'static str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
        length: i32,
    ) -> Self {
        self.add(Member::Method {
            on: On::Constructor,
            name,
            callback: Callback::new(cb),
            length,
            checked: false,
            is_iterator: false,
        })
    }

    /// Add a static read-only getter directly on the constructor (`get <name>`),
    /// e.g. `PerformanceObserver.supportedEntryTypes`.
    pub fn static_getter(
        self,
        name: &'static str,
        get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    ) -> Self {
        self.add(Member::Accessor {
            on: On::Constructor,
            name,
            get: Callback::new(get_cb),
            set: None,
            checked: false,
        })
    }

    /// Add a signature-checked symbol-keyed prototype method (e.g.
    /// `[Symbol.toPrimitive]`) with `{ writable: true, enumerable: false, configurable: true }`.
    pub fn symbol_method(
        mut self,
        sym: v8::Local<'s, v8::Symbol>,
        fn_name: &str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
        length: i32,
    ) -> Self {
        let template = self.template();
        let method = template.checked_function(self.scope, fn_name, Callback::new(cb), length);
        template.tmpl.prototype_template(self.scope).set_with_attr(
            sym.into(),
            method.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
        self
    }

    /// Attach a V8 named-property interceptor on this interface's
    /// `instance_template` (e.g. `Storage`, `HTMLCollection`, `CSSStyleDeclaration`).
    pub fn named_property_handler(
        mut self,
        cfg: v8::NamedPropertyHandlerConfiguration<'s>,
    ) -> Self {
        let tmpl = self.template().tmpl;
        tmpl.instance_template(self.scope)
            .set_named_property_handler(cfg);
        self
    }

    /// Attach a V8 indexed-property interceptor on this interface's
    /// `instance_template` (e.g. `Storage`, `DOMTokenList`, `NodeList`, `HTMLCollection`).
    pub fn indexed_property_handler(
        mut self,
        cfg: v8::IndexedPropertyHandlerConfiguration<'s>,
    ) -> Self {
        let tmpl = self.template().tmpl;
        tmpl.instance_template(self.scope)
            .set_indexed_property_handler(cfg);
        self
    }

    /// Add a signature-checked read-only getter directly on the
    /// `instance_template` (used for `[LegacyUnforgeable]` interfaces like
    /// `Location` where Chrome defines accessors on the instance rather than
    /// `Location.prototype`).
    pub fn instance_getter(
        mut self,
        name: &str,
        get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
        attr: v8::PropertyAttribute,
    ) -> Self {
        let template = self.template();
        let getter = Callback::new(get_cb);
        let getter = template.checked_function(self.scope, &format!("get {name}"), getter, 0);
        if let Some(key) = v8::String::new(self.scope, name) {
            let instance = template.tmpl.instance_template(self.scope);
            instance.set_accessor_property(key.into(), Some(getter), None, attr);
        }
        self
    }

    /// Add a signature-checked read-write accessor directly on the
    /// `instance_template` (e.g. `Location`'s `[LegacyUnforgeable]` `href`).
    pub fn instance_getter_setter(
        mut self,
        name: &str,
        get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
        set_cb: impl v8::MapFnTo<v8::FunctionCallback>,
        attr: v8::PropertyAttribute,
    ) -> Self {
        let template = self.template();
        let (getter, setter) = (Callback::new(get_cb), Callback::new(set_cb));
        let getter = template.checked_function(self.scope, &format!("get {name}"), getter, 0);
        let setter = template.checked_function(self.scope, &format!("set {name}"), setter, 1);
        if let Some(key) = v8::String::new(self.scope, name) {
            let instance = template.tmpl.instance_template(self.scope);
            instance.set_accessor_property(key.into(), Some(getter), Some(setter), attr);
        }
        self
    }

    /// Add a signature-checked method directly on the `instance_template`
    /// (e.g. `Location`'s `[LegacyUnforgeable]` `assign`/`replace`/`reload`/`toString`).
    pub fn instance_method(
        mut self,
        name: &str,
        cb: impl v8::MapFnTo<v8::FunctionCallback>,
        length: i32,
        attr: v8::PropertyAttribute,
    ) -> Self {
        let template = self.template();
        let method = template.checked_function(self.scope, name, Callback::new(cb), length);
        if let Some(key) = v8::String::new(self.scope, name) {
            let instance = template.tmpl.instance_template(self.scope);
            instance.set_with_attr(key.into(), method.into(), attr);
        }
        self
    }

    /// Define a symbol-keyed constant property directly on the
    /// `instance_template` (e.g. `location[Symbol.toPrimitive] = undefined`).
    pub fn instance_symbol_const(
        mut self,
        sym: v8::Local<'s, v8::Symbol>,
        value: v8::Local<'s, v8::Value>,
        attr: v8::PropertyAttribute,
    ) -> Self {
        let tmpl = self.template().tmpl;
        tmpl.instance_template(self.scope)
            .set_with_attr(sym.into(), value.into(), attr);
        self
    }

    /// Add a read-only, non-configurable, enumerable numeric WebIDL constant
    /// on BOTH the constructor and the prototype.
    pub fn constant_u32(self, name: &'static str, value: u32) -> Self {
        let value = f64::from(value);
        self.add(Member::Constant { name, value })
    }

    /// [`Self::constant_u32`] for a negative constant.
    pub fn constant_i32(self, name: &'static str, value: i32) -> Self {
        let value = f64::from(value);
        self.add(Member::Constant { name, value })
    }

    /// Register the interface in [`WebIdlStore`] and expose it non-enumerably
    /// on `globalThis` in the current context.
    pub fn finish(self) {
        let id = self.spec.id;
        match self.built {
            Some(template) => WebIdlStore::register_template(self.scope, id, template.tmpl),
            None => WebIdlStore::register_spec(self.scope, id, self.spec.share()),
        }
        install_template_on_global(self.scope, id);
    }
}
