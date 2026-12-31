//! Safe per-isolate storage, interface brand registry, and GC-finalized slab
//! for native V8 WebIDL objects.
//!
//! Every native WebIDL instance carries `INTERNAL_FIELD_COUNT` (2) internal
//! fields:
//! - slot 0 (`FIELD_INTERFACE_ID`): `InterfaceId as i32` (fast brand tag)
//! - slot 1 (`FIELD_HANDLE_ID`): unique non-zero `u32` key in [`WebIdlStore`]
//!
//! Each slab entry holds a `v8::Weak<v8::Object>` with a `v8::Weak::with_finalizer`
//! callback so V8 GC automatically reclaims Rust state when a JS object dies.
//! When the isolate itself is torn down, V8's `prepare_annex_for_dispose` drops
//! isolate slots cleanly while the isolate is still valid, cancelling all weak
//! handles and freeing every Rust allocation with zero `unsafe`.

mod interface_id;

pub use interface_id::InterfaceId;

use super::builder::InterfaceSpec;
use deno_core::v8;
use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Number of V8 internal fields reserved on every native WebIDL instance.
pub const INTERNAL_FIELD_COUNT: usize = 2;

/// Internal field index holding the numeric [`InterfaceId`] brand tag.
pub const FIELD_INTERFACE_ID: usize = 0;

/// Internal field index holding the unique non-zero `u32` handle into [`WebIdlStore`].
pub const FIELD_HANDLE_ID: usize = 1;

struct NativeEntry {
    iface: InterfaceId,
    state: Box<dyn Any>,
    /// Keeps the V8 GC finalizer active for the lifetime of this slab entry.
    _weak: v8::Weak<v8::Object>,
}

type ContextHook = fn(&mut v8::PinScope);
type FreeEventTargetHook = fn(&mut dyn Any, u32);

/// Pure-Rust specification for constructing a native WHATWG `Response`
/// directly from peer WebIDL subsystems (`fetch_fn`, `cache_storage`) without
/// any JS bridge symbol.
#[derive(Debug, Clone)]
pub struct NativeResponseSpec {
    pub resp_type: String,
    pub url: String,
    pub redirected: bool,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

/// Pure-Rust snapshot extracted from a native WHATWG `Response` (e.g. for
/// `Cache.put` / `CacheStorage`).
#[derive(Debug, Clone)]
pub struct NativeResponseSnapshot {
    pub resp_type: String,
    pub url: String,
    pub redirected: bool,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub has_stream: bool,
    pub body_used: bool,
}

/// Hook registered by `fetch_types` to construct a native `Response` directly.
pub type NativeResponseCreateHook =
    for<'s> fn(&mut v8::PinScope<'s, '_>, NativeResponseSpec) -> Option<v8::Local<'s, v8::Object>>;

/// Hook registered by `fetch_types` to inspect a native `Response` directly.
pub type NativeResponseInspectHook =
    fn(&mut v8::PinScope, v8::Local<v8::Value>) -> Option<NativeResponseSnapshot>;

/// A registered interface.
enum RegisteredTemplate {
    /// Described by its builder. Nothing in this isolate has used it yet.
    Recorded(Arc<InterfaceSpec>),
    Built(v8::Global<v8::FunctionTemplate>),
}

/// Per-isolate storage for native WebIDL `FunctionTemplate`s, GC-managed
/// instance state, per-context setup hooks, and shared event-listener tables.
pub struct WebIdlStore {
    next_id: u32,
    entries: HashMap<u32, NativeEntry>,
    /// Registration order (parents before children), in which the interfaces
    /// become properties of the global object of a child realm.
    template_order: Vec<InterfaceId>,
    /// By `InterfaceId as usize`.
    templates: RefCell<Vec<Option<RegisteredTemplate>>>,
    /// Per-context post-install hooks (e.g. `DOMException.prototype` ->
    /// `Error.prototype`, `Symbol.iterator` aliases) executed in both main
    /// and child iframe contexts.
    context_hooks: Vec<ContextHook>,
    /// Private V8 key stamping host-created `EventTarget` singletons (such as
    /// `visualViewport`) that cannot carry internal fields. Unreachable from JS.
    host_et_key: Option<v8::Global<v8::Private>>,
    /// Private V8 key marking constructors that already inherit from the
    /// constructor of their parent interface. Unreachable from JS.
    linked_key: Option<v8::Global<v8::Private>>,
    /// Counts the pages of this isolate. A mark of an earlier page is void,
    /// because its scripts may have changed the prototype of the constructor.
    page: i32,
    /// Legacy names of interfaces, such as `webkitURL` for `URL`.
    aliases: Vec<(&'static str, InterfaceId)>,
    /// Shared per-isolate event listener storage owned by `webidl::events`.
    pub(crate) event_tables: Option<Box<dyn Any>>,
    /// Callback registered by `webidl::events` to prune per-handle listeners
    /// automatically when an `EventTarget` (or subtype) instance is GC'd.
    pub(crate) on_free_event_target: Option<FreeEventTargetHook>,
    /// Generic per-isolate extension state keyed by `TypeId` (pure-POD module
    /// registries for Wave 2+ subsystems — NEVER store `v8::Global` GC-cycle
    /// roots here; keep JS values in `v8::Private` slots or private `v8::Map`s).
    module_states: HashMap<TypeId, Box<dyn Any>>,
    /// Direct Rust hooks registered by `fetch_types` for constructing and
    /// inspecting native `Response` instances without JS bridge symbols.
    response_create_hook: Option<NativeResponseCreateHook>,
    response_inspect_hook: Option<NativeResponseInspectHook>,
    /// Per-isolate singleton handles for built-in `Deno.core` / `Deno.core.ops`
    /// functions captured before `cleanup_bootstrap.js` strips `Deno`. Holds
    /// ONLY fixed built-in deno_core ops (zero user JS objects, zero GC
    /// cycles) so child iframe realms created from JS or Rust always inherit
    /// pristine ops reliably.
    captured_ops: HashMap<String, v8::Global<v8::Function>>,
}

impl Default for WebIdlStore {
    fn default() -> Self {
        Self::new()
    }
}

impl WebIdlStore {
    /// Construct an empty store for a fresh V8 isolate.
    pub fn new() -> Self {
        Self {
            next_id: 1,
            entries: HashMap::new(),
            template_order: Vec::new(),
            templates: RefCell::new(Vec::new()),
            context_hooks: Vec::new(),
            host_et_key: None,
            linked_key: None,
            page: 0,
            aliases: Vec::new(),
            event_tables: None,
            on_free_event_target: None,
            module_states: HashMap::new(),
            response_create_hook: None,
            response_inspect_hook: None,
            captured_ops: HashMap::new(),
        }
    }

    /// Ensure a [`WebIdlStore`] is installed in the current isolate's slot.
    /// Idempotent — safe to call multiple times.
    pub fn ensure(scope: &mut v8::PinScope) {
        if scope.get_slot::<Self>().is_none() {
            scope.set_slot(Self::new());
        }
        let needs_key = scope
            .get_slot::<Self>()
            .is_some_and(|s| s.host_et_key.is_none());
        if needs_key {
            let name = v8::String::new(scope, "__bo_host_event_target__");
            let key = v8::Private::new(scope, name);
            let global_key = v8::Global::new(scope, key);
            let linked = v8::Private::new(scope, None);
            let linked = v8::Global::new(scope, linked);
            if let Some(store) = scope.get_slot_mut::<Self>() {
                store.host_et_key = Some(global_key);
                store.linked_key = Some(linked);
            }
        }
    }

    /// Register a `v8::FunctionTemplate` for `id` in the isolate's store.
    pub fn register_template(
        scope: &mut v8::PinScope,
        id: InterfaceId,
        tmpl: v8::Local<v8::FunctionTemplate>,
    ) {
        let tmpl = v8::Global::new(scope, tmpl);
        Self::register(scope, id, RegisteredTemplate::Built(tmpl));
    }

    /// Register the description of `id`, from which its template is made when
    /// something first needs it.
    pub(crate) fn register_spec(
        scope: &mut v8::PinScope,
        id: InterfaceId,
        spec: Arc<InterfaceSpec>,
    ) {
        Self::register(scope, id, RegisteredTemplate::Recorded(spec));
    }

    fn register(scope: &mut v8::PinScope, id: InterfaceId, template: RegisteredTemplate) {
        Self::ensure(scope);
        if let Some(store) = scope.get_slot_mut::<Self>() {
            let templates = store.templates.get_mut();
            let index = id as usize;
            if templates.len() <= index {
                templates.resize_with(index + 1, || None);
            }
            if templates[index].replace(template).is_none() {
                store.template_order.push(id);
            }
        }
    }

    /// Whether `id` exists in this isolate. Unlike [`Self::get_template`], this
    /// does not make its template.
    pub fn is_registered(scope: &v8::PinScope, id: InterfaceId) -> bool {
        scope
            .get_slot::<Self>()
            .is_some_and(|s| matches!(s.templates.borrow().get(id as usize), Some(Some(_))))
    }

    /// Register an idempotent per-context hook to run whenever registered
    /// interfaces are installed into a context (main window or child realm).
    pub fn register_context_hook(scope: &mut v8::PinScope, hook: ContextHook) {
        Self::ensure(scope);
        if let Some(store) = scope.get_slot_mut::<Self>()
            && !store
                .context_hooks
                .iter()
                .any(|h| std::ptr::fn_addr_eq(*h, hook))
        {
            store.context_hooks.push(hook);
        }
    }

    /// Remember `alias` as another name of `id`.
    pub(crate) fn register_alias(scope: &mut v8::PinScope, alias: &'static str, id: InterfaceId) {
        if let Some(store) = scope.get_slot_mut::<Self>()
            && !store.aliases.contains(&(alias, id))
        {
            store.aliases.push((alias, id));
        }
    }

    /// The names of all registered interfaces, legacy ones included.
    pub(crate) fn interface_names(scope: &v8::PinScope) -> Vec<(&'static str, InterfaceId)> {
        let Some(store) = scope.get_slot::<Self>() else {
            return Vec::new();
        };
        let own = store.template_order.iter().map(|&id| (id.name(), id));
        own.chain(store.aliases.iter().copied()).collect()
    }

    /// Return the list of registered [`InterfaceId`]s in registration order.
    pub fn registered_interfaces(scope: &v8::PinScope) -> Vec<InterfaceId> {
        scope
            .get_slot::<Self>()
            .map(|s| s.template_order.clone())
            .unwrap_or_default()
    }

    /// Return all registered per-context hooks.
    pub fn context_hooks(scope: &v8::PinScope) -> Vec<ContextHook> {
        scope
            .get_slot::<Self>()
            .map(|s| s.context_hooks.clone())
            .unwrap_or_default()
    }

    /// Look up the registered `v8::FunctionTemplate` for `id`, making it on
    /// first use.
    pub fn get_template<'s>(
        scope: &v8::PinScope<'s, '_>,
        id: InterfaceId,
    ) -> Option<v8::Local<'s, v8::FunctionTemplate>> {
        let index = id as usize;
        let store = scope.get_slot::<Self>()?;
        let spec = match store.templates.borrow().get(index)?.as_ref()? {
            RegisteredTemplate::Built(tmpl) => return Some(v8::Local::new(scope, tmpl)),
            RegisteredTemplate::Recorded(spec) => Arc::clone(spec),
        };
        // Makes the templates of the parent interfaces too, by calling this.
        // It may collect garbage, which takes the store to free instances, so
        // the store is not held over it.
        let tmpl = spec.build(scope).tmpl;
        let built = RegisteredTemplate::Built(v8::Global::new(scope, tmpl));
        let store = scope.get_slot::<Self>()?;
        store.templates.borrow_mut()[index] = Some(built);
        Some(tmpl)
    }

    /// Return the constructor `v8::Function` for `id` in the current context,
    /// creating it, its prototype object and their methods on first use.
    pub fn get_constructor<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        id: InterfaceId,
    ) -> Option<v8::Local<'s, v8::Function>> {
        let tmpl = Self::get_template(scope, id)?;
        let ctor = tmpl.get_function(scope)?;
        Self::link_constructor(scope, ctor, id.parent(), Self::get_constructor);
        Some(ctor)
    }

    /// Make a constructor inherit from the constructor of its parent interface,
    /// or from `Function.prototype` if it has none.
    ///
    /// WebIDL §3.7.1: an interface inheriting from another WebIDL interface
    /// sets `Object.getPrototypeOf(SubCtor) === SuperCtor` (matching Chrome
    /// for `CustomEvent -> Event`, `AbortSignal -> EventTarget`, `File -> Blob`,
    /// `Range -> AbstractRange`, `AudioContext -> BaseAudioContext`, etc.,
    /// while `DOMException.parent() == None` stays `Function.prototype`).
    /// Templates cannot express this. Later calls for the same `ctor` do
    /// nothing until the next page begins, so that a page may change the
    /// prototype.
    pub fn link_constructor<'s, P>(
        scope: &mut v8::PinScope<'s, '_>,
        ctor: v8::Local<'s, v8::Function>,
        parent: Option<P>,
        constructor_of: impl FnOnce(&mut v8::PinScope<'s, '_>, P) -> Option<v8::Local<'s, v8::Function>>,
    ) {
        let Some(store) = scope.get_slot::<Self>() else {
            return;
        };
        let page = store.page;
        if page == 0 && parent.is_none() {
            return; // It is new.
        }
        let Some(linked) = store
            .linked_key
            .as_ref()
            .map(|key| v8::Local::new(scope, key))
        else {
            return;
        };
        let mark = v8::Integer::new(scope, page);
        let is_linked = ctor
            .get_private(scope, linked)
            .is_some_and(|found| found.strict_equals(mark.into()));
        if is_linked {
            return;
        }
        let prototype = match parent {
            Some(parent) => constructor_of(scope, parent).map(Into::into),
            None => function_prototype(scope),
        };
        if let Some(prototype) = prototype {
            ctor.set_prototype(scope, prototype);
            ctor.set_private(scope, linked, mark.into());
        }
    }

    /// Another page starts in this isolate.
    pub(crate) fn begin_page(scope: &mut v8::PinScope) {
        if let Some(store) = scope.get_slot_mut::<Self>() {
            store.page = store.page.wrapping_add(1);
        }
    }

    /// Return `Ctor.prototype` for `id` in the current context.
    pub fn get_prototype<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        id: InterfaceId,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let ctor = Self::get_constructor(scope, id)?;
        let pk = v8::String::new(scope, "prototype")?;
        let proto = ctor.get(scope, pk.into())?;
        v8::Local::<v8::Object>::try_from(proto).ok()
    }

    /// Allocate a unique non-zero handle ID.
    fn alloc_id(&mut self) -> u32 {
        let mut id = self.next_id;
        while id == 0 || self.entries.contains_key(&id) {
            id = id.wrapping_add(1);
        }
        self.next_id = id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        id
    }

    /// Free a slab entry when its V8 object is collected by GC.
    pub(crate) fn free_slot(&mut self, handle_id: u32) {
        if let Some(entry) = self.entries.remove(&handle_id)
            && entry.iface.is_subtype_of(InterfaceId::EventTarget)
            && let (Some(hook), Some(tables)) =
                (self.on_free_event_target, self.event_tables.as_deref_mut())
        {
            hook(tables, handle_id);
        }
    }

    /// Attach Rust `state` to an existing V8 object (`args.this()` inside a
    /// constructor or an object created via `instance_template().new_instance`),
    /// writing `(id, handle_id)` into internal fields 0 and 1 and installing a
    /// V8 GC finalizer. Returns `handle_id` on success.
    pub fn wrap<T: 'static>(
        scope: &mut v8::PinScope,
        obj: v8::Local<v8::Object>,
        id: InterfaceId,
        state: T,
    ) -> Option<u32> {
        if obj.internal_field_count() < INTERNAL_FIELD_COUNT {
            return None;
        }
        Self::ensure(scope);

        let handle_id = scope.get_slot_mut::<Self>()?.alloc_id();

        let weak = v8::Weak::with_finalizer(
            scope,
            obj,
            Box::new(move |isolate: &mut v8::Isolate| {
                if let Some(store) = isolate.get_slot_mut::<WebIdlStore>() {
                    store.free_slot(handle_id);
                }
            }),
        );

        let id_val = v8::Integer::new(scope, id as i32);
        let handle_val = v8::Integer::new_from_unsigned(scope, handle_id);
        obj.set_internal_field(FIELD_INTERFACE_ID, id_val.into());
        obj.set_internal_field(FIELD_HANDLE_ID, handle_val.into());

        let entry = NativeEntry {
            iface: id,
            state: Box::new(state),
            _weak: weak,
        };
        scope
            .get_slot_mut::<Self>()?
            .entries
            .insert(handle_id, entry);
        Some(handle_id)
    }

    /// Construct a fresh native instance of `id` in the current context
    /// WITHOUT invoking its JS constructor callback (works for
    /// illegal-constructor interfaces like `AbortSignal` as well as internal
    /// factories like `URL.parse`, `Response.json`, `Blob.slice`, etc.).
    pub fn new_instance<'s, T: 'static>(
        scope: &mut v8::PinScope<'s, '_>,
        id: InterfaceId,
        state: T,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let tmpl = Self::get_template(scope, id)?;
        let proto = Self::get_prototype(scope, id)?;
        let obj = tmpl.instance_template(scope).new_instance(scope)?;
        obj.set_prototype(scope, proto.into());
        Self::wrap(scope, obj, id, state)?;
        Some(obj)
    }

    /// Read the exact [`InterfaceId`] brand from `val`'s internal field 0
    /// without requiring an expected base interface (useful for generic host
    /// object detection in `ValueSerializerImpl::is_host_object`).
    pub fn interface_of(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<InterfaceId> {
        let obj = v8::Local::<v8::Object>::try_from(val).ok()?;
        if obj.internal_field_count() < INTERNAL_FIELD_COUNT {
            return None;
        }
        let raw_id = obj.get_internal_field(scope, FIELD_INTERFACE_ID)?;
        let id_val = v8::Local::<v8::Value>::try_from(raw_id).ok()?;
        let id_int = v8::Local::<v8::Integer>::try_from(id_val).ok()?;
        InterfaceId::from_i32(i32::try_from(id_int.value()).ok()?)
    }

    /// Read `(InterfaceId, handle_id)` from `val`'s internal fields if `val`
    /// is an object whose brand is `expected` or a subtype of `expected`.
    pub fn unwrap_handle(
        scope: &v8::PinScope,
        val: v8::Local<v8::Value>,
        expected: InterfaceId,
    ) -> Option<(InterfaceId, u32)> {
        let obj = v8::Local::<v8::Object>::try_from(val).ok()?;
        if obj.internal_field_count() < INTERNAL_FIELD_COUNT {
            return None;
        }
        let raw_id = obj.get_internal_field(scope, FIELD_INTERFACE_ID)?;
        let id_val = v8::Local::<v8::Value>::try_from(raw_id).ok()?;
        let id_int = v8::Local::<v8::Integer>::try_from(id_val).ok()?;
        let iface = InterfaceId::from_i32(i32::try_from(id_int.value()).ok()?)?;
        if !iface.is_subtype_of(expected) {
            return None;
        }
        let raw_handle = obj.get_internal_field(scope, FIELD_HANDLE_ID)?;
        let h_val = v8::Local::<v8::Value>::try_from(raw_handle).ok()?;
        let h_int = v8::Local::<v8::Integer>::try_from(h_val).ok()?;
        let handle_id = u32::try_from(h_int.value()).ok()?;
        if handle_id == 0 {
            return None;
        }
        Some((iface, handle_id))
    }

    /// Returns `true` iff `val` is a native instance of `expected` (or any
    /// WebIDL subtype of `expected`).
    pub fn is_instance(
        scope: &v8::PinScope,
        val: v8::Local<v8::Value>,
        expected: InterfaceId,
    ) -> bool {
        Self::unwrap_handle(scope, val, expected).is_some()
    }

    /// Borrow an immutable reference to the Rust state `T` attached to `val`.
    /// Keep `f` short-lived and do not call back into V8 inside `f`.
    pub fn with_state<T: 'static, R>(
        scope: &v8::PinScope,
        val: v8::Local<v8::Value>,
        expected: InterfaceId,
        f: impl FnOnce(&T) -> R,
    ) -> Option<R> {
        let (_, handle_id) = Self::unwrap_handle(scope, val, expected)?;
        let store = scope.get_slot::<Self>()?;
        let entry = store.entries.get(&handle_id)?;
        let state = entry.state.downcast_ref::<T>()?;
        Some(f(state))
    }

    /// Borrow a mutable reference to the Rust state `T` attached to `val`.
    /// Keep `f` short-lived and do not call back into V8 inside `f`.
    pub fn with_state_mut<T: 'static, R>(
        scope: &mut v8::PinScope,
        val: v8::Local<v8::Value>,
        expected: InterfaceId,
        f: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        let (_, handle_id) = Self::unwrap_handle(scope, val, expected)?;
        let store = scope.get_slot_mut::<Self>()?;
        let entry = store.entries.get_mut(&handle_id)?;
        let state = entry.state.downcast_mut::<T>()?;
        Some(f(state))
    }

    /// Clone an `Rc<RefCell<T>>`-backed state attached to `val` and immediately
    /// release the isolate borrow so the caller can safely invoke JS callbacks
    /// or allocate V8 objects while accessing/mutating `T`.
    pub fn clone_rc<T: 'static>(
        scope: &v8::PinScope,
        val: v8::Local<v8::Value>,
        expected: InterfaceId,
    ) -> Option<Rc<RefCell<T>>> {
        Self::with_state::<Rc<RefCell<T>>, _>(scope, val, expected, Rc::clone)
    }

    /// Stamp a host-owned object (e.g. `visualViewport`) with a V8 private
    /// symbol so native `EventTarget` methods accept it without exposing any
    /// JS-visible property.
    pub fn mark_host_event_target(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) {
        Self::ensure(scope);
        let key = match scope
            .get_slot::<Self>()
            .and_then(|s| s.host_et_key.as_ref())
        {
            Some(g) => v8::Local::new(scope, g),
            None => return,
        };
        let t = v8::Boolean::new(scope, true);
        let _ = obj.set_private(scope, key, t.into());
    }

    /// Returns `true` if `obj` carries the unforgeable host `EventTarget`
    /// private brand.
    pub fn is_host_event_target(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> bool {
        let key = match scope
            .get_slot::<Self>()
            .and_then(|s| s.host_et_key.as_ref())
        {
            Some(g) => v8::Local::new(scope, g),
            None => return false,
        };
        obj.has_private(scope, key).unwrap_or(false)
    }

    /// Clone an `Rc<RefCell<T>>`-backed per-isolate module state, lazily
    /// initializing it via `init` if absent, and immediately release the
    /// isolate borrow.
    ///
    /// Keep `T` pure POD (no `v8::Global` strong roots) and drop any `RefCell`
    /// borrow BEFORE invoking any V8/JS callback.
    pub fn clone_module_rc<T: 'static>(
        scope: &mut v8::PinScope,
        init: impl FnOnce() -> T,
    ) -> Option<Rc<RefCell<T>>> {
        Self::ensure(scope);
        let store = scope.get_slot_mut::<Self>()?;
        let entry = store
            .module_states
            .entry(TypeId::of::<Rc<RefCell<T>>>())
            .or_insert_with(|| Box::new(Rc::new(RefCell::new(init()))));
        entry.downcast_ref::<Rc<RefCell<T>>>().map(Rc::clone)
    }

    /// Borrow an existing per-isolate `Rc<RefCell<T>>` module state without
    /// creating it (useful in `reset_for_reuse` when a subsystem may not have
    /// been initialized yet, e.g. in worker isolates).
    pub fn try_clone_module_rc<T: 'static>(scope: &v8::PinScope) -> Option<Rc<RefCell<T>>> {
        let store = scope.get_slot::<Self>()?;
        let entry = store.module_states.get(&TypeId::of::<Rc<RefCell<T>>>())?;
        entry.downcast_ref::<Rc<RefCell<T>>>().map(Rc::clone)
    }

    /// Total number of currently live wrapped native WebIDL instances in this
    /// isolate (useful for GC finalizer verification and leak audits).
    pub fn live_count(scope: &v8::PinScope) -> usize {
        scope
            .get_slot::<Self>()
            .map(|s| s.entries.len())
            .unwrap_or(0)
    }

    /// Register direct Rust `Response` creation and inspection hooks (called
    /// by `webidl::fetch_types` during `install_wave1`).
    pub fn register_response_hooks(
        scope: &mut v8::PinScope,
        create: NativeResponseCreateHook,
        inspect: NativeResponseInspectHook,
    ) {
        Self::ensure(scope);
        if let Some(store) = scope.get_slot_mut::<Self>() {
            store.response_create_hook = Some(create);
            store.response_inspect_hook = Some(inspect);
        }
    }

    /// Construct a genuine native WHATWG `Response` in the current realm from a
    /// [`NativeResponseSpec`] without going through JS constructors or symbols.
    pub fn new_native_response<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        spec: NativeResponseSpec,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let hook = scope.get_slot::<Self>()?.response_create_hook?;
        hook(scope, spec)
    }

    /// Extract a [`NativeResponseSnapshot`] from a native `Response` JS value.
    pub fn inspect_native_response(
        scope: &mut v8::PinScope,
        val: v8::Local<v8::Value>,
    ) -> Option<NativeResponseSnapshot> {
        let hook = scope.get_slot::<Self>()?.response_inspect_hook?;
        hook(scope, val)
    }

    /// Capture a pristine `Deno.core.ops.<op_name>` function into a
    /// `v8::Private` slot on `globalThis` (or inherit it from the entered
    /// parent realm for child iframe contexts created after
    /// `cleanup_bootstrap.js` strips `Deno`). Zero `v8::Global` roots.
    pub fn capture_deno_op(scope: &mut v8::PinScope, priv_key: &str, op_name: &str) {
        Self::capture_deno_member(scope, priv_key, op_name, true);
    }

    /// Capture a pristine `Deno.core.<fn_name>` function (e.g.
    /// `"unrefOpPromise"`) into a `v8::Private` slot on `globalThis` (with
    /// child-realm inheritance fallback). Zero `v8::Global` roots.
    pub fn capture_deno_core_fn(scope: &mut v8::PinScope, priv_key: &str, fn_name: &str) {
        Self::capture_deno_member(scope, priv_key, fn_name, false);
    }

    fn capture_deno_member(
        scope: &mut v8::PinScope,
        priv_key: &str,
        member_name: &str,
        from_ops: bool,
    ) {
        let global = scope.get_current_context().global(scope);
        let Some(key_str) = v8::String::new(scope, priv_key) else {
            return;
        };
        let pkey = v8::Private::for_api(scope, Some(key_str));
        if global
            .get_private(scope, pkey)
            .is_some_and(|v| v.is_function())
        {
            return;
        }

        // Path 1: read from `globalThis.Deno.core(.ops).<member_name>`.
        let found = v8::String::new(scope, "Deno")
            .and_then(|k| global.get(scope, k.into()))
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .and_then(|deno| {
                let k = v8::String::new(scope, "core")?;
                deno.get(scope, k.into())
            })
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .and_then(|core| {
                let container = if from_ops {
                    let k = v8::String::new(scope, "ops")?;
                    v8::Local::<v8::Object>::try_from(core.get(scope, k.into())?).ok()?
                } else {
                    core
                };
                let mk = v8::String::new(scope, member_name)?;
                container.get(scope, mk.into())
            })
            .filter(|v| v.is_function());

        if let Some(fn_val) = found {
            let _ = global.set_private(scope, pkey, fn_val);
            if let Ok(fn_obj) = v8::Local::<v8::Function>::try_from(fn_val) {
                Self::ensure(scope);
                let g = v8::Global::new(scope, fn_obj);
                if let Some(store) = scope.get_slot_mut::<Self>() {
                    store.captured_ops.insert(priv_key.to_string(), g);
                }
            }
            return;
        }

        // Path 2: child iframe realm created post-cleanup — copy from the
        // isolate's captured built-in op table onto this realm's private slot.
        let cached = scope
            .get_slot::<Self>()
            .and_then(|s| s.captured_ops.get(priv_key))
            .map(|g| v8::Local::new(scope, g));
        if let Some(fn_obj) = cached {
            let _ = global.set_private(scope, pkey, fn_obj.into());
        }
    }

    /// Retrieve a previously captured `Deno.core` / `Deno.core.ops` function
    /// from the current realm's `v8::Private` slot, falling back to the
    /// isolate's captured built-in op table on first use in child realms and
    /// caching it onto the realm's private slot.
    pub fn get_captured_fn<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        priv_key: &str,
    ) -> Option<v8::Local<'s, v8::Function>> {
        let global = scope.get_current_context().global(scope);
        let key_str = v8::String::new(scope, priv_key)?;
        let pkey = v8::Private::for_api(scope, Some(key_str));
        if let Some(val) = global.get_private(scope, pkey)
            && let Ok(f) = v8::Local::<v8::Function>::try_from(val)
        {
            return Some(f);
        }
        let cached = scope
            .get_slot::<Self>()
            .and_then(|s| s.captured_ops.get(priv_key))
            .map(|g| v8::Local::new(scope, g))?;
        let _ = global.set_private(scope, pkey, cached.into());
        Some(cached)
    }
}

/// `Function.prototype` of the current realm, whatever its scripts have done
/// to `Function`.
fn function_prototype<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Value>> {
    fn nothing(_: &mut v8::PinScope, _: v8::FunctionCallbackArguments, _: v8::ReturnValue) {}
    v8::Function::new(scope, nothing)?.get_prototype(scope)
}
