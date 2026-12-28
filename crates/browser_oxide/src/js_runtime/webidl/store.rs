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

use deno_core::v8;
use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Number of V8 internal fields reserved on every native WebIDL instance.
pub const INTERNAL_FIELD_COUNT: usize = 2;

/// Internal field index holding the numeric [`InterfaceId`] brand tag.
pub const FIELD_INTERFACE_ID: usize = 0;

/// Internal field index holding the unique non-zero `u32` handle into [`WebIdlStore`].
pub const FIELD_HANDLE_ID: usize = 1;

/// Stable numeric brand identifying every native WebIDL interface in Waves 1–2.
#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InterfaceId {
    // === Wave 1 (1..=20) ===
    DomException = 1,
    Event = 2,
    CustomEvent = 3,
    ErrorEvent = 4,
    MessageEvent = 5,
    PromiseRejectionEvent = 6,
    EventTarget = 7,
    AbortController = 8,
    AbortSignal = 9,
    Url = 10,
    UrlSearchParams = 11,
    TextEncoder = 12,
    TextDecoder = 13,
    Headers = 14,
    FormData = 15,
    Request = 16,
    Response = 17,
    Blob = 18,
    File = 19,
    FileReader = 20,

    // === Wave 2: Geometry (21..=27) ===
    DomRectReadOnly = 21,
    DomRect = 22,
    DomPointReadOnly = 23,
    DomPoint = 24,
    DomMatrixReadOnly = 25,
    DomMatrix = 26,
    DomQuad = 27,

    // === Wave 2: Messaging (28..=29) ===
    MessageChannel = 28,
    MessagePort = 29,

    // === Wave 2: Navigation & Storage (30..=33) ===
    History = 30,
    Location = 31,
    Storage = 32,
    StorageEvent = 33,

    // === Wave 2: Observers (34..=40) ===
    MutationObserver = 34,
    MutationRecord = 35,
    ResizeObserver = 36,
    ResizeObserverEntry = 37,
    ResizeObserverSize = 38,
    IntersectionObserver = 39,
    IntersectionObserverEntry = 40,

    // === Wave 2: Performance (41..=48) ===
    Performance = 41,
    PerformanceEntry = 42,
    PerformanceMark = 43,
    PerformanceMeasure = 44,
    PerformanceResourceTiming = 45,
    PerformanceNavigationTiming = 46,
    PerformanceObserver = 47,
    PerformanceObserverEntryList = 48,
}

impl InterfaceId {
    /// Convert a raw internal-field integer back into an [`InterfaceId`].
    pub const fn from_i32(v: i32) -> Option<Self> {
        match v {
            1 => Some(Self::DomException),
            2 => Some(Self::Event),
            3 => Some(Self::CustomEvent),
            4 => Some(Self::ErrorEvent),
            5 => Some(Self::MessageEvent),
            6 => Some(Self::PromiseRejectionEvent),
            7 => Some(Self::EventTarget),
            8 => Some(Self::AbortController),
            9 => Some(Self::AbortSignal),
            10 => Some(Self::Url),
            11 => Some(Self::UrlSearchParams),
            12 => Some(Self::TextEncoder),
            13 => Some(Self::TextDecoder),
            14 => Some(Self::Headers),
            15 => Some(Self::FormData),
            16 => Some(Self::Request),
            17 => Some(Self::Response),
            18 => Some(Self::Blob),
            19 => Some(Self::File),
            20 => Some(Self::FileReader),
            21 => Some(Self::DomRectReadOnly),
            22 => Some(Self::DomRect),
            23 => Some(Self::DomPointReadOnly),
            24 => Some(Self::DomPoint),
            25 => Some(Self::DomMatrixReadOnly),
            26 => Some(Self::DomMatrix),
            27 => Some(Self::DomQuad),
            28 => Some(Self::MessageChannel),
            29 => Some(Self::MessagePort),
            30 => Some(Self::History),
            31 => Some(Self::Location),
            32 => Some(Self::Storage),
            33 => Some(Self::StorageEvent),
            34 => Some(Self::MutationObserver),
            35 => Some(Self::MutationRecord),
            36 => Some(Self::ResizeObserver),
            37 => Some(Self::ResizeObserverEntry),
            38 => Some(Self::ResizeObserverSize),
            39 => Some(Self::IntersectionObserver),
            40 => Some(Self::IntersectionObserverEntry),
            41 => Some(Self::Performance),
            42 => Some(Self::PerformanceEntry),
            43 => Some(Self::PerformanceMark),
            44 => Some(Self::PerformanceMeasure),
            45 => Some(Self::PerformanceResourceTiming),
            46 => Some(Self::PerformanceNavigationTiming),
            47 => Some(Self::PerformanceObserver),
            48 => Some(Self::PerformanceObserverEntryList),
            _ => None,
        }
    }

    /// Exact WebIDL interface name (used for `class_name`, `Symbol.toStringTag`,
    /// global property name, and error messages).
    pub const fn name(self) -> &'static str {
        match self {
            Self::DomException => "DOMException",
            Self::Event => "Event",
            Self::CustomEvent => "CustomEvent",
            Self::ErrorEvent => "ErrorEvent",
            Self::MessageEvent => "MessageEvent",
            Self::PromiseRejectionEvent => "PromiseRejectionEvent",
            Self::EventTarget => "EventTarget",
            Self::AbortController => "AbortController",
            Self::AbortSignal => "AbortSignal",
            Self::Url => "URL",
            Self::UrlSearchParams => "URLSearchParams",
            Self::TextEncoder => "TextEncoder",
            Self::TextDecoder => "TextDecoder",
            Self::Headers => "Headers",
            Self::FormData => "FormData",
            Self::Request => "Request",
            Self::Response => "Response",
            Self::Blob => "Blob",
            Self::File => "File",
            Self::FileReader => "FileReader",
            Self::DomRectReadOnly => "DOMRectReadOnly",
            Self::DomRect => "DOMRect",
            Self::DomPointReadOnly => "DOMPointReadOnly",
            Self::DomPoint => "DOMPoint",
            Self::DomMatrixReadOnly => "DOMMatrixReadOnly",
            Self::DomMatrix => "DOMMatrix",
            Self::DomQuad => "DOMQuad",
            Self::MessageChannel => "MessageChannel",
            Self::MessagePort => "MessagePort",
            Self::History => "History",
            Self::Location => "Location",
            Self::Storage => "Storage",
            Self::StorageEvent => "StorageEvent",
            Self::MutationObserver => "MutationObserver",
            Self::MutationRecord => "MutationRecord",
            Self::ResizeObserver => "ResizeObserver",
            Self::ResizeObserverEntry => "ResizeObserverEntry",
            Self::ResizeObserverSize => "ResizeObserverSize",
            Self::IntersectionObserver => "IntersectionObserver",
            Self::IntersectionObserverEntry => "IntersectionObserverEntry",
            Self::Performance => "Performance",
            Self::PerformanceEntry => "PerformanceEntry",
            Self::PerformanceMark => "PerformanceMark",
            Self::PerformanceMeasure => "PerformanceMeasure",
            Self::PerformanceResourceTiming => "PerformanceResourceTiming",
            Self::PerformanceNavigationTiming => "PerformanceNavigationTiming",
            Self::PerformanceObserver => "PerformanceObserver",
            Self::PerformanceObserverEntryList => "PerformanceObserverEntryList",
        }
    }

    /// Direct parent WebIDL interface, if any, within the Waves 1–2 hierarchy.
    pub const fn parent(self) -> Option<Self> {
        match self {
            Self::CustomEvent
            | Self::ErrorEvent
            | Self::MessageEvent
            | Self::PromiseRejectionEvent
            | Self::StorageEvent => Some(Self::Event),
            Self::AbortSignal | Self::FileReader | Self::MessagePort | Self::Performance => {
                Some(Self::EventTarget)
            }
            Self::File => Some(Self::Blob),
            Self::DomRect => Some(Self::DomRectReadOnly),
            Self::DomPoint => Some(Self::DomPointReadOnly),
            Self::DomMatrix => Some(Self::DomMatrixReadOnly),
            Self::PerformanceMark | Self::PerformanceMeasure | Self::PerformanceResourceTiming => {
                Some(Self::PerformanceEntry)
            }
            Self::PerformanceNavigationTiming => Some(Self::PerformanceResourceTiming),
            _ => None,
        }
    }

    /// Returns `true` iff this interface is `[Exposed=Window]` only and must
    /// NOT be installed into `DedicatedWorkerGlobalScope`.
    pub const fn is_window_only(self) -> bool {
        matches!(
            self,
            Self::History
                | Self::Location
                | Self::Storage
                | Self::StorageEvent
                | Self::MutationObserver
                | Self::MutationRecord
                | Self::ResizeObserver
                | Self::ResizeObserverEntry
                | Self::ResizeObserverSize
                | Self::IntersectionObserver
                | Self::IntersectionObserverEntry
                | Self::PerformanceNavigationTiming
        )
    }

    /// Returns `true` iff `self` is `base` or inherits (directly or transitively)
    /// from `base`.
    pub const fn is_subtype_of(self, base: Self) -> bool {
        let mut cur = Some(self);
        while let Some(id) = cur {
            if id as i32 == base as i32 {
                return true;
            }
            cur = id.parent();
        }
        false
    }
}

struct NativeEntry {
    iface: InterfaceId,
    state: Box<dyn Any>,
    /// Keeps the V8 GC finalizer active for the lifetime of this slab entry.
    _weak: v8::Weak<v8::Object>,
}

type ContextHook = fn(&mut v8::PinScope);
type FreeEventTargetHook = fn(&mut dyn Any, u32);

/// Per-isolate storage for native WebIDL `FunctionTemplate`s, GC-managed
/// instance state, per-context setup hooks, and shared event-listener tables.
pub struct WebIdlStore {
    next_id: u32,
    entries: HashMap<u32, NativeEntry>,
    /// Templates in registration order (parents before children) so child
    /// realms can instantiate constructors in deterministic inheritance order.
    template_order: Vec<InterfaceId>,
    templates: HashMap<InterfaceId, v8::Global<v8::FunctionTemplate>>,
    /// Per-context post-install hooks (e.g. `DOMException.prototype` ->
    /// `Error.prototype`, `Symbol.iterator` aliases) executed in both main
    /// and child iframe contexts.
    context_hooks: Vec<ContextHook>,
    /// Private V8 key stamping host-created `EventTarget` singletons (such as
    /// `speechSynthesis`) that cannot carry internal fields. Unreachable from JS.
    host_et_key: Option<v8::Global<v8::Private>>,
    /// Shared per-isolate event listener storage owned by `webidl::events`.
    pub(crate) event_tables: Option<Box<dyn Any>>,
    /// Callback registered by `webidl::events` to prune per-handle listeners
    /// automatically when an `EventTarget` (or subtype) instance is GC'd.
    pub(crate) on_free_event_target: Option<FreeEventTargetHook>,
    /// Generic per-isolate extension state keyed by `TypeId` (pure-POD module
    /// registries for Wave 2 subsystems — NEVER store `v8::Global` GC-cycle
    /// roots here; keep JS values in `v8::Private` slots or private `v8::Map`s).
    module_states: HashMap<TypeId, Box<dyn Any>>,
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
            templates: HashMap::new(),
            context_hooks: Vec::new(),
            host_et_key: None,
            event_tables: None,
            on_free_event_target: None,
            module_states: HashMap::new(),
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
            if let Some(store) = scope.get_slot_mut::<Self>() {
                store.host_et_key = Some(global_key);
            }
        }
    }

    /// Register a `v8::FunctionTemplate` for `id` in the isolate's store.
    pub fn register_template(
        scope: &mut v8::PinScope,
        id: InterfaceId,
        tmpl: v8::Local<v8::FunctionTemplate>,
    ) {
        Self::ensure(scope);
        let global_tmpl = v8::Global::new(scope, tmpl);
        if let Some(store) = scope.get_slot_mut::<Self>() {
            if !store.templates.contains_key(&id) {
                store.template_order.push(id);
            }
            store.templates.insert(id, global_tmpl);
        }
    }

    /// Register an idempotent per-context hook to run whenever Wave 1
    /// interfaces are installed into a context (main window or child realm).
    pub fn register_context_hook(scope: &mut v8::PinScope, hook: ContextHook) {
        Self::ensure(scope);
        if let Some(store) = scope.get_slot_mut::<Self>() {
            if !store
                .context_hooks
                .iter()
                .any(|h| std::ptr::fn_addr_eq(*h, hook))
            {
                store.context_hooks.push(hook);
            }
        }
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

    /// Look up the registered `v8::FunctionTemplate` for `id`.
    pub fn get_template<'s>(
        scope: &v8::PinScope<'s, '_>,
        id: InterfaceId,
    ) -> Option<v8::Local<'s, v8::FunctionTemplate>> {
        let global = scope.get_slot::<Self>()?.templates.get(&id)?;
        Some(v8::Local::new(scope, global))
    }

    /// Return the constructor `v8::Function` for `id` in the current context.
    pub fn get_constructor<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        id: InterfaceId,
    ) -> Option<v8::Local<'s, v8::Function>> {
        let tmpl = Self::get_template(scope, id)?;
        tmpl.get_function(scope)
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
        if let Some(entry) = self.entries.remove(&handle_id) {
            if entry.iface.is_subtype_of(InterfaceId::EventTarget) {
                if let (Some(hook), Some(tables)) =
                    (self.on_free_event_target, self.event_tables.as_deref_mut())
                {
                    hook(tables, handle_id);
                }
            }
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

    /// Stamp a host-owned object (e.g. `speechSynthesis`) with a V8 private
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
}
