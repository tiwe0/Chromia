//! What an [`InterfaceBuilder`](super::InterfaceBuilder) records about an
//! interface, and how its V8 template is made from that.
//!
//! A V8 template needs an object for every method and accessor. For all
//! interfaces together that is several thousand objects, about two
//! milliseconds and more than a megabyte in every page. A page uses a few dozen
//! interfaces, so the builder only writes down what each one has, and
//! [`WebIdlStore::get_template`] makes the template when something first needs
//! it. All pages of the process share the descriptions.

use super::reflect::ReflectAttr;
use crate::js_runtime::webidl::store::{INTERNAL_FIELD_COUNT, InterfaceId, WebIdlStore};
use deno_core::v8;
use std::sync::OnceLock;

/// An interface as its builder described it.
#[derive(PartialEq)]
pub(crate) struct InterfaceSpec {
    pub(super) id: InterfaceId,
    pub(super) constructor: Callback,
    pub(super) constructor_length: i32,
    pub(super) parent: Option<InterfaceId>,
    pub(super) members: Vec<Member>,
}

/// Object that a member is defined on.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum On {
    Constructor,
    Prototype,
}

#[derive(PartialEq)]
pub(super) enum Member {
    Method {
        on: On,
        name: &'static str,
        callback: Callback,
        length: i32,
        /// Whether V8 throws `Illegal invocation` for a foreign `this`.
        checked: bool,
        /// Whether `[Symbol.iterator]` is the same function.
        is_iterator: bool,
    },
    Accessor {
        on: On,
        name: &'static str,
        get: Callback,
        set: Option<Callback>,
        checked: bool,
    },
    Reflected(ReflectAttr),
    /// Defined on both the constructor and the prototype.
    Constant {
        name: &'static str,
        value: f64,
    },
}

/// A V8 callback that can be compared.
#[derive(Clone, Copy)]
pub(super) struct Callback(v8::FunctionCallback);

impl Callback {
    pub(super) fn new(callback: impl v8::MapFnTo<v8::FunctionCallback>) -> Self {
        Self(callback.map_fn_to())
    }
}

impl PartialEq for Callback {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::fn_addr_eq(self.0, other.0)
    }
}

/// A description that stays for as long as the process.
struct Known {
    spec: InterfaceSpec,
    /// Another one of the same interface. Windows and workers differ in some.
    next: OnceLock<&'static Known>,
}

impl InterfaceSpec {
    /// The same description, which all isolates of the process share.
    ///
    /// Every page asks for each of its interfaces. Nothing that is known is ever
    /// taken away, so many pages can start at once without waiting for each other.
    pub(super) fn share(self) -> &'static Self {
        static KNOWN: [OnceLock<&Known>; InterfaceId::COUNT] =
            [const { OnceLock::new() }; InterfaceId::COUNT];
        let mut place = &KNOWN[self.id as usize];
        while let Some(known) = place.get() {
            if known.spec == self {
                return &known.spec;
            }
            place = &known.next;
        }
        let next = OnceLock::new();
        let known = Box::leak(Box::new(Known { spec: self, next }));
        // If another page was faster, this one keeps a copy of its own.
        let _ = place.set(known);
        &known.spec
    }

    /// Make the template of this interface in the current isolate.
    pub(crate) fn build<'s>(&self, scope: &v8::PinScope<'s, '_>) -> Template<'s> {
        let name = intern(scope, self.id.name());
        let tmpl = v8::FunctionTemplate::builder_raw(self.constructor.0)
            .length(self.constructor_length)
            .data(name.into())
            .build(scope);
        tmpl.set_class_name(name);
        tmpl.prototype_template(scope).set_with_attr(
            v8::Symbol::get_to_string_tag(scope).into(),
            name.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
        tmpl.read_only_prototype();
        tmpl.instance_template(scope)
            .set_internal_field_count(INTERNAL_FIELD_COUNT);
        let template = Template {
            tmpl,
            signature: v8::Signature::new(scope, tmpl),
        };
        if let Some(parent) = self.parent {
            template.inherit(scope, parent);
        }
        for member in &self.members {
            template.add(scope, member);
        }
        template
    }
}

/// The V8 template of an interface, and the signature its methods check.
#[derive(Clone, Copy)]
pub(crate) struct Template<'s> {
    pub(crate) tmpl: v8::Local<'s, v8::FunctionTemplate>,
    signature: v8::Local<'s, v8::Signature>,
}

impl<'s> Template<'s> {
    pub(super) fn inherit(self, scope: &v8::PinScope<'s, '_>, parent: InterfaceId) {
        if let Some(parent) = WebIdlStore::get_template(scope, parent) {
            self.tmpl.inherit(parent);
        }
    }

    pub(super) fn add(self, scope: &v8::PinScope<'s, '_>, member: &Member) {
        match *member {
            Member::Method {
                on,
                name,
                callback,
                length,
                checked,
                is_iterator,
            } => {
                let signature = checked.then_some(self.signature);
                let method = function(scope, name, callback, length, signature, None).into();
                let key = intern(scope, name).into();
                let prototype = self.tmpl.prototype_template(scope);
                let holder: &v8::Template = match on {
                    On::Constructor => &self.tmpl,
                    On::Prototype => &prototype,
                };
                holder.set_with_attr(key, method, v8::PropertyAttribute::NONE);
                if is_iterator {
                    let key = v8::Symbol::get_iterator(scope).into();
                    holder.set_with_attr(key, method, v8::PropertyAttribute::DONT_ENUM);
                }
            }
            Member::Accessor {
                on,
                name,
                get,
                set,
                checked,
            } => {
                let signature = checked.then_some(self.signature);
                let (getter, setter) = accessor(scope, name, get, set, signature, None);
                let key = intern(scope, name).into();
                let attr = v8::PropertyAttribute::NONE;
                match on {
                    On::Constructor => {
                        self.tmpl
                            .set_accessor_property(key, Some(getter), setter, attr);
                    }
                    On::Prototype => self.tmpl.prototype_template(scope).set_accessor_property(
                        key,
                        Some(getter),
                        setter,
                        attr,
                    ),
                }
            }
            Member::Reflected(attribute) => {
                let (get, set, data) = attribute.callbacks();
                let data = v8::String::new(scope, &data);
                let signature = Some(self.signature);
                let (getter, setter) =
                    accessor(scope, attribute.prop, get, Some(set), signature, data);
                self.tmpl.prototype_template(scope).set_accessor_property(
                    intern(scope, attribute.prop).into(),
                    Some(getter),
                    setter,
                    v8::PropertyAttribute::NONE,
                );
            }
            Member::Constant { name, value } => {
                let key = intern(scope, name).into();
                let value = v8::Number::new(scope, value).into();
                let attr = || v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE;
                self.tmpl.set_with_attr(key, value, attr());
                self.tmpl
                    .prototype_template(scope)
                    .set_with_attr(key, value, attr());
            }
        }
    }

    /// A function that throws `Illegal invocation` for a foreign `this`.
    pub(super) fn checked_function(
        self,
        scope: &v8::PinScope<'s, '_>,
        name: &str,
        callback: Callback,
        length: i32,
    ) -> v8::Local<'s, v8::FunctionTemplate> {
        function(scope, name, callback, length, Some(self.signature), None)
    }
}

type FunctionTemplate<'s> = v8::Local<'s, v8::FunctionTemplate>;

fn accessor<'s>(
    scope: &v8::PinScope<'s, '_>,
    name: &str,
    get: Callback,
    set: Option<Callback>,
    signature: Option<v8::Local<'s, v8::Signature>>,
    data: Option<v8::Local<'s, v8::String>>,
) -> (FunctionTemplate<'s>, Option<FunctionTemplate<'s>>) {
    let getter = function(scope, &format!("get {name}"), get, 0, signature, data);
    let setter = set.map(|set| function(scope, &format!("set {name}"), set, 1, signature, data));
    (getter, setter)
}

fn function<'s>(
    scope: &v8::PinScope<'s, '_>,
    name: &str,
    callback: Callback,
    length: i32,
    signature: Option<v8::Local<'s, v8::Signature>>,
    data: Option<v8::Local<'s, v8::String>>,
) -> FunctionTemplate<'s> {
    let mut builder = v8::FunctionTemplate::builder_raw(callback.0)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw);
    if let Some(signature) = signature {
        builder = builder.signature(signature);
    }
    if let Some(data) = data {
        builder = builder.data(data.into());
    }
    let function = builder.build(scope);
    function.set_class_name(intern(scope, name));
    function
}

/// The one V8 string with this text. Names are short, so that creating them
/// cannot fail.
fn intern<'s>(scope: &v8::PinScope<'s, '_>, text: &str) -> v8::Local<'s, v8::String> {
    v8::String::new_from_utf8(scope, text.as_bytes(), v8::NewStringType::Internalized)
        .unwrap_or_else(|| v8::String::empty(scope))
}
