//! Profile-guided lazy WebIDL subsystem registry using native V8
//! `v8::Object::set_lazy_data_property_with_data` (Track N1 Fast-Boot).
//!
//! Defers construction of heavy, rarely-touched WebIDL `FunctionTemplate`s
//! (WebGL, WebGPU, Media/WebRTC, Canvas2D, SVG 71-element hierarchy, Forms,
//! MathML/XML, Web Audio, Speech, Streams, IndexedDB, CacheStorage, NetApis,
//! UI/DOM Events, Geometry, Navigator capability sub-interfaces, and auxiliary
//! Window APIs) until first JS property access OR internal Rust instantiation.
//!
//! Spec & Stealth Invariants:
//! - Every deferred global is registered as a genuine V8 lazy data property
//!   with `PropertyAttribute::DONT_ENUM` (`{ writable: true, enumerable: false,
//!   configurable: true }`, NO `{ get, set }`).
//! - `'Foo' in window`, `hasOwnProperty`, `Object.getOwnPropertyNames(window)`,
//!   and `Object.keys(window)` match eager Chrome 148 bit-for-bit WITHOUT
//!   triggering materialization.
//! - Overwriting (`window.Foo = 123`) or deleting (`delete window.Foo`) before
//!   first read works cleanly per ES/WebIDL spec and is NEVER clobbered when a
//!   sibling interface in the same group materializes (`suppress_global_define`).
//! - ZERO `unsafe`, ZERO `v8::Global` GC-cycle roots, ZERO per-child-realm
//!   template leaks.

mod table;

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{get_private, instantiate_interface_ctor, set_private};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::{
    audio, cache_storage, canvas, dom, events_ui, geometry, indexeddb, media_rtc, navigator,
    net_apis, speech, stealth_cleanup, streams, webgl, webgpu, window_env,
};
use crate::stealth::DeviceClass;
use deno_core::{JsRuntime, v8};
use table::{FF_HIDE, IOS_HIDE, LAZY_ENTRIES, LazyTarget, SC, WIN, WRK};

const PRIV_LAZY_CTX_INIT: &str = "__bo_lazy_ctx_init__";

/// Coarse subsystem groups deferred at V8 runtime boot and materialized on
/// first JS access or internal Rust `WebIdlStore::{new_instance, get_constructor,
/// get_prototype}` / `dom::wrapper::wrap_node` call.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LazyGroup {
    Geometry = 0,
    Audio = 1,
    Speech = 2,
    Streams = 3,
    EventsUi = 4,
    NetApis = 5,
    IndexedDb = 6,
    CacheStorage = 7,
    Canvas = 8,
    WebGl = 9,
    MediaRtc = 10,
    WebGpu = 11,
    Forms = 12,
    MathMlXml = 13,
    SvgElements = 14,
    NavCapabilities = 15,
    WindowExtras = 16,
}

impl LazyGroup {
    #[inline]
    pub(super) const fn bit(self) -> u32 {
        1u32 << (self as u8)
    }

    const ALL: &[Self] = &[
        Self::Geometry,
        Self::Audio,
        Self::Speech,
        Self::Streams,
        Self::EventsUi,
        Self::NetApis,
        Self::IndexedDb,
        Self::CacheStorage,
        Self::Canvas,
        Self::WebGl,
        Self::MediaRtc,
        Self::WebGpu,
        Self::Forms,
        Self::MathMlXml,
        Self::SvgElements,
        Self::NavCapabilities,
        Self::WindowExtras,
    ];
}

/// Isolate-scoped POD bitmask tracking which [`LazyGroup`]s are managed lazily
/// and which have already materialized their `FunctionTemplate`s on this isolate.
#[derive(Default)]
struct LazyRegistry {
    is_worker: bool,
    managed_mask: u32,
    materialized_mask: u32,
}

#[derive(Debug, Clone, Copy)]
struct RealmFlags {
    is_worker: bool,
    is_secure: bool,
    is_ios: bool,
    is_firefox: bool,
}

fn read_realm_flags(scope: &v8::PinScope, is_worker: bool) -> RealmFlags {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    if let Some(st) = op_state.try_borrow::<StealthState>() {
        let (is_ios, is_firefox) = match &st.profile {
            Some(p) => (
                matches!(p.device_class, DeviceClass::MobileIOS),
                p.user_agent.contains("Firefox/"),
            ),
            None => (false, false),
        };
        RealmFlags {
            is_worker,
            is_secure: st.is_secure_context,
            is_ios,
            is_firefox,
        }
    } else {
        RealmFlags {
            is_worker,
            is_secure: true,
            is_ios: false,
            is_firefox: false,
        }
    }
}

#[inline]
const fn is_exposed(flags: u8, rf: RealmFlags) -> bool {
    let in_realm = if rf.is_worker {
        (flags & WRK) != 0
    } else {
        (flags & WIN) != 0
    };
    if !in_realm {
        return false;
    }
    if (flags & SC) != 0 && !rf.is_secure {
        return false;
    }
    if (flags & IOS_HIDE) != 0 && rf.is_ios {
        return false;
    }
    if (flags & FF_HIDE) != 0 && rf.is_firefox {
        return false;
    }
    true
}

/// Map any [`InterfaceId`] to its owning [`LazyGroup`], if deferred lazily.
pub const fn group_for_interface(id: InterfaceId) -> Option<LazyGroup> {
    match id as i32 {
        21..=27 => Some(LazyGroup::Geometry),
        66..=80 => Some(LazyGroup::Audio),
        81..=84 => Some(LazyGroup::Speech),
        102..=116 => Some(LazyGroup::Streams),
        122..=150 => Some(LazyGroup::EventsUi),
        152..=157 => Some(LazyGroup::NetApis),
        158..=168 => Some(LazyGroup::IndexedDb),
        169..=173 => Some(LazyGroup::CacheStorage),
        174..=181 => Some(LazyGroup::Canvas),
        182..=199 => Some(LazyGroup::WebGl),
        200..=236 => Some(LazyGroup::MediaRtc),
        237..=271 => Some(LazyGroup::WebGpu),
        323..=336 | 344 => Some(LazyGroup::Forms),
        343 | 349..=353 => Some(LazyGroup::MathMlXml),
        354..=424 => Some(LazyGroup::SvgElements),
        431..=450 => Some(LazyGroup::WindowExtras),
        456..=500 => Some(LazyGroup::NavCapabilities),
        _ => None,
    }
}

/// Returns `true` iff `group` is registered for lazy management on this isolate.
pub fn is_group_managed(scope: &v8::PinScope, group: LazyGroup) -> bool {
    scope
        .get_slot::<LazyRegistry>()
        .is_some_and(|r| (r.managed_mask & group.bit()) != 0)
}

/// Returns `true` iff `group` has already materialized its `FunctionTemplate`s
/// on this isolate (or is NOT lazy-managed).
pub fn is_group_materialized(scope: &v8::PinScope, group: LazyGroup) -> bool {
    scope.get_slot::<LazyRegistry>().is_none_or(|r| {
        (r.managed_mask & group.bit()) == 0 || (r.materialized_mask & group.bit()) != 0
    })
}

/// Ensure all `FunctionTemplate`s belonging to `group` are registered in
/// [`WebIdlStore`] on the current isolate WITHOUT touching `globalThis`.
pub fn ensure_group_templates(scope: &mut v8::PinScope, group: LazyGroup) {
    let is_worker = {
        let Some(reg) = scope.get_slot_mut::<LazyRegistry>() else {
            return;
        };
        let bit = group.bit();
        if (reg.managed_mask & bit) == 0 || (reg.materialized_mask & bit) != 0 {
            return;
        }
        // Mark materialized BEFORE running installer to prevent re-entrant loops.
        reg.materialized_mask |= bit;
        reg.is_worker
    };

    WebIdlStore::push_suppress_global_define(scope);
    match group {
        LazyGroup::Geometry => geometry::install(scope, is_worker),
        LazyGroup::Audio => audio::install(scope, is_worker),
        LazyGroup::Speech => speech::install(scope, is_worker),
        LazyGroup::Streams => streams::install(scope),
        LazyGroup::EventsUi => events_ui::install(scope, is_worker),
        LazyGroup::NetApis => net_apis::install(scope, is_worker),
        LazyGroup::IndexedDb => indexeddb::install(scope, is_worker),
        LazyGroup::CacheStorage => cache_storage::install(scope, is_worker),
        LazyGroup::Canvas => canvas::install(scope, is_worker),
        LazyGroup::WebGl => webgl::install(scope, is_worker),
        LazyGroup::MediaRtc => media_rtc::install(scope, is_worker),
        LazyGroup::WebGpu => webgpu::install_templates_only(scope),
        LazyGroup::Forms => {
            if !is_worker {
                dom::install_forms_lazy(scope);
            }
        }
        LazyGroup::MathMlXml => {
            if !is_worker {
                dom::install_mathml_xml_lazy(scope);
            }
        }
        LazyGroup::SvgElements => {
            if !is_worker {
                dom::install_svg_lazy(scope);
            }
        }
        LazyGroup::NavCapabilities => navigator::install_capabilities_templates(scope, is_worker),
        LazyGroup::WindowExtras => window_env::install_extras_templates(scope, is_worker),
    }
    WebIdlStore::pop_suppress_global_define(scope);
}

/// Ensure the lazy group owning `id` (if any) has materialized its templates.
#[inline]
pub fn ensure_interface_template(scope: &mut v8::PinScope, id: InterfaceId) {
    if let Some(group) = group_for_interface(id) {
        ensure_group_templates(scope, group);
    }
}

/// Run any one-time per-context prototype / iterator / profile hook for `group`
/// in the current V8 context (guarded by a pure-POD `u32` bitmask in a
/// `v8::Private` slot on `globalThis`).
pub fn ensure_group_context_init(scope: &mut v8::PinScope, group: LazyGroup) {
    if !matches!(
        group,
        LazyGroup::WebGl
            | LazyGroup::WebGpu
            | LazyGroup::MediaRtc
            | LazyGroup::Forms
            | LazyGroup::WindowExtras
    ) {
        return;
    }
    if !is_group_managed(scope, group) {
        return;
    }
    let global = scope.get_current_context().global(scope);
    let bit = group.bit();
    let cur_mask = get_private(scope, global, PRIV_LAZY_CTX_INIT)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    if (cur_mask & bit) != 0 {
        return;
    }
    let next_mask = v8::Integer::new_from_unsigned(scope, cur_mask | bit);
    set_private(scope, global, PRIV_LAZY_CTX_INIT, next_mask.into());

    match group {
        LazyGroup::WebGl => webgl::install_timeout_ignored_in_context(scope),
        LazyGroup::WebGpu => webgpu::wire_setlike_iterators_in_context(scope),
        LazyGroup::MediaRtc => media_rtc::wire_context_extras(scope),
        LazyGroup::Forms => dom::forms::wire_context_iterators(scope),
        LazyGroup::WindowExtras => window_env::apply_ios_payment_request_pruning(scope),
        _ => {}
    }
}

/// Run per-context initialization for `id`'s lazy group (no-op for eager or
/// hook-less interfaces).
#[inline]
pub fn ensure_interface_context_init(scope: &mut v8::PinScope, id: InterfaceId) {
    if let Some(group) = group_for_interface(id) {
        ensure_group_context_init(scope, group);
    }
}

/// Shared V8 lazy data property getter invoked at most ONCE per global property
/// per context. Materializes the owning group's `FunctionTemplate`s without
/// clobbering any sibling globals, wires the full constructor prototype chain,
/// and returns the requested constructor/namespace object so V8 converts the
/// property into a standard `{ writable: true, enumerable: false, configurable: true }`
/// data property.
fn lazy_global_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(idx) = args.data().uint32_value(scope).map(|v| v as usize) else {
        return;
    };
    let Some(entry) = LAZY_ENTRIES.get(idx) else {
        return;
    };
    // Enter the property holder's creation context (critical for cross-realm
    // reads like `iframe.contentWindow.WebGLRenderingContext` from a parent
    // realm so constructors/prototypes belong to the holder's own realm).
    let target_ctx = args
        .holder()
        .get_creation_context(scope)
        .unwrap_or_else(|| scope.get_current_context());
    let cs = &mut v8::ContextScope::new(scope, target_ctx);

    ensure_group_templates(cs, entry.group);
    ensure_group_context_init(cs, entry.group);

    match entry.target {
        LazyTarget::Interface(id) => {
            if let Some(func) = instantiate_interface_ctor(cs, id) {
                if matches!(
                    id,
                    InterfaceId::DeviceMotionEvent | InterfaceId::DeviceOrientationEvent
                ) {
                    stealth_cleanup::maybe_attach_ios_request_permission(cs, func.into());
                }
                rv.set(func.into());
            }
        }
        LazyTarget::WebKitCssMatrixAlias => {
            if let Some(func) = instantiate_interface_ctor(cs, InterfaceId::DomMatrix) {
                rv.set(func.into());
            }
        }
        LazyTarget::NamedOptionCtor => {
            if let Some(func) = dom::forms::instantiate_named_option_ctor(cs) {
                rv.set(func.into());
            }
        }
        LazyTarget::WebGpuNamespace(ns_name) => {
            if let Some(obj) = webgpu::create_namespace_object(cs, ns_name) {
                rv.set(obj.into());
            }
        }
    }
}

#[inline]
fn v8_ascii_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: &str,
) -> Option<v8::Local<'s, v8::String>> {
    v8::String::new_from_one_byte(scope, name.as_bytes(), v8::NewStringType::Internalized)
}

fn sync_entries_for_realm(
    scope: &mut v8::PinScope,
    rf: RealmFlags,
    managed_mask: u32,
    fresh_realm: bool,
) {
    let global = scope.get_current_context().global(scope);
    for (idx, entry) in LAZY_ENTRIES.iter().enumerate() {
        if (managed_mask & entry.group.bit()) == 0 {
            continue;
        }
        let expose = is_exposed(entry.flags, rf);
        if !expose && fresh_realm {
            continue;
        }
        let Some(k) = v8_ascii_key(scope, entry.name) else {
            continue;
        };
        if expose {
            if fresh_realm || global.has_own_property(scope, k.into()) != Some(true) {
                let data = v8::Integer::new_from_unsigned(scope, idx as u32);
                let _ = global.set_lazy_data_property_with_data(
                    scope,
                    k.into(),
                    lazy_global_getter,
                    data.into(),
                    v8::PropertyAttribute::DONT_ENUM,
                    v8::SideEffectType::HasNoSideEffect,
                    v8::SideEffectType::HasSideEffect,
                );
            }
        } else if global.has_own_property(scope, k.into()) == Some(true) {
            let _ = global.delete(scope, k.into());
        }
    }
}

fn lazy_context_hook(scope: &mut v8::PinScope) {
    let Some((is_worker, managed_mask)) = scope
        .get_slot::<LazyRegistry>()
        .map(|r| (r.is_worker, r.managed_mask))
    else {
        return;
    };
    let rf = read_realm_flags(scope, is_worker);
    sync_entries_for_realm(scope, rf, managed_mask, false);
}

/// Register all 17 deferred [`LazyGroup`]s as native V8 lazy data properties
/// on `globalThis` (and register a single per-context hook for child iframes).
pub fn register_all_lazy_groups(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    let mut managed_mask = 0u32;
    for &g in LazyGroup::ALL {
        if is_worker
            && matches!(
                g,
                LazyGroup::Audio
                    | LazyGroup::Speech
                    | LazyGroup::Forms
                    | LazyGroup::MathMlXml
                    | LazyGroup::SvgElements
            )
        {
            continue;
        }
        managed_mask |= g.bit();
    }
    scope.set_slot(LazyRegistry {
        is_worker,
        managed_mask,
        materialized_mask: 0,
    });
    let rf = read_realm_flags(scope, is_worker);
    sync_entries_for_realm(scope, rf, managed_mask, true);
    WebIdlStore::register_context_hook(scope, lazy_context_hook);
}

/// Re-synchronize `[SecureContext]`, Firefox, and MobileIOS visibility across
/// all lazy-managed global entries without eagerly materializing untouched
/// groups.
pub fn apply_secure_context(scope: &mut v8::PinScope, is_secure: bool) {
    let Some((is_worker, managed_mask)) = scope
        .get_slot::<LazyRegistry>()
        .map(|r| (r.is_worker, r.managed_mask))
    else {
        return;
    };
    let mut rf = read_realm_flags(scope, is_worker);
    rf.is_secure = is_secure;
    sync_entries_for_realm(scope, rf, managed_mask, false);
}

/// Re-sync lazy globals on warm page reuse (`Page::reset_for_reuse`).
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    let Some((is_worker, managed_mask)) = scope
        .get_slot::<LazyRegistry>()
        .map(|r| (r.is_worker, r.managed_mask))
    else {
        return;
    };
    let rf = read_realm_flags(scope, is_worker);
    sync_entries_for_realm(scope, rf, managed_mask, false);
}
