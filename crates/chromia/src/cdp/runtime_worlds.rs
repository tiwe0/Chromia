//! Native V8 Isolated Worlds (`Page.createIsolatedWorld`), native V8 bindings
//! (`Runtime.addBinding` / `removeBinding`), and zero-footprint native CDP
//! `console` & `document.{open,write,close}` hooks.
//!
//! Safety & stealth invariants:
//! - ZERO `v8::Global`, ZERO `.js` files, ZERO leaked own properties on main
//!   `window`.
//! - Every isolated world runs via `v8::script_compiler::compile_function` with
//!   a `v8::Proxy` context extension targeting a private `world_store` object
//!   inside `PRIV_CDP_WORLDS`.
//! - Writes (`globalThis.x = 1`, `window.x = 1`, `self.x = 1`, bindings) land
//!   exclusively in `world_store`; constructors (`Element`, `MutationObserver`,
//!   etc.) pass through unbound so `el instanceof Element === true`.

use deno_core::v8;

use crate::cdp::runtime_state::{
    IsolatedWorldMeta, PRIV_CDP_WORLDS, emit_cdp_event, make_context_desc, origin_from_url,
    with_cdp_state, with_cdp_state_mut,
};
use crate::cdp::types::{CdpEventOut, ExecutionContextDesc};
use crate::host::HostError;
use crate::js_runtime::webidl::builder::{
    get_or_create_global_private_map, get_private, get_prop, set_private, v8_str,
};

/// Private slot on a world's `world_store` holding `[world_proxy, bound_cache]`.
const PRIV_WORLD_META: &str = "__chromia_cdp_world_meta__";

fn read_world_pair<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    world_store: v8::Local<v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Map>)> {
    let meta = get_private(scope, world_store, PRIV_WORLD_META)?;
    let arr = v8::Local::<v8::Array>::try_from(meta).ok()?;
    let proxy = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let cache = arr
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Map>::try_from(v).ok())?;
    Some((proxy, cache))
}

fn bind_method_to_global<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    func: v8::Local<'s, v8::Object>,
    main_global: v8::Local<'s, v8::Object>,
    bound_cache: v8::Local<'s, v8::Map>,
) -> v8::Local<'s, v8::Value> {
    if let Some(cached) = bound_cache.get(scope, func.into())
        && cached.is_function()
    {
        return cached;
    }
    let Some(bind_fn) =
        get_prop(scope, func, "bind").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return func.into();
    };
    v8::tc_scope!(let tc, scope);
    if let Some(bound) = bind_fn.call(tc, func.into(), &[main_global.into()])
        && bound.is_function()
    {
        let _ = bound_cache.set(tc, func.into(), bound);
        return bound;
    }
    func.into()
}

fn iso_get_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(target) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let key = args.get(1);
    let unscopables = v8::Symbol::get_unscopables(scope);
    if key.strict_equals(unscopables.into()) {
        rv.set_undefined();
        return;
    }
    let key_str = key.is_string().then(|| key.to_rust_string_lossy(scope));
    if matches!(key_str.as_deref(), Some("globalThis" | "window" | "self"))
        && let Some((proxy, _)) = read_world_pair(scope, target)
    {
        rv.set(proxy.into());
        return;
    }
    if let Ok(name) = v8::Local::<v8::Name>::try_from(key)
        && target.has_own_property(scope, name) == Some(true)
        && let Some(v) = target.get(scope, key)
    {
        rv.set(v);
        return;
    }

    let main_global = scope.get_current_context().global(scope);
    let Some(val) = main_global.get(scope, key) else {
        return;
    };

    if val.strict_equals(main_global.into())
        && let Some((proxy, _)) = read_world_pair(scope, target)
    {
        rv.set(proxy.into());
        return;
    }

    if val.is_function()
        && key_str.as_deref() != Some("eval")
        && let Ok(fn_obj) = v8::Local::<v8::Object>::try_from(val)
        && !fn_obj.is_constructor()
        && let Some((_, bound_cache)) = read_world_pair(scope, target)
    {
        let bound = bind_method_to_global(scope, fn_obj, main_global, bound_cache);
        rv.set(bound);
        return;
    }
    rv.set(val);
}

fn iso_set_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(target) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        rv.set_bool(false);
        return;
    };
    let key = args.get(1);
    let val = args.get(2);
    let ok = target.set(scope, key, val).unwrap_or(false);
    rv.set_bool(ok);
}

fn iso_has_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(target) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        rv.set_bool(false);
        return;
    };
    let key = args.get(1);
    if key.is_string() {
        let s = key.to_rust_string_lossy(scope);
        if matches!(s.as_str(), "globalThis" | "window" | "self") {
            rv.set_bool(true);
            return;
        }
    }
    if let Ok(name) = v8::Local::<v8::Name>::try_from(key)
        && target.has_own_property(scope, name) == Some(true)
    {
        rv.set_bool(true);
        return;
    }
    let main_global = scope.get_current_context().global(scope);
    rv.set_bool(main_global.has(scope, key).unwrap_or(false));
}

fn iso_define_property_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(target) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        rv.set_bool(false);
        return;
    };
    let key = args.get(1);
    let desc = args.get(2);
    let global = scope.get_current_context().global(scope);
    let ok = get_prop(scope, global, "Reflect")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|r| {
            let f = get_prop(scope, r, "defineProperty")
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
            v8::tc_scope!(let tc, scope);
            f.call(tc, r.into(), &[target.into(), key, desc])
                .map(|v| v.boolean_value(tc))
        })
        .unwrap_or(false);
    rv.set_bool(ok);
}

fn iso_delete_property_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(target) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        rv.set_bool(false);
        return;
    };
    let key = args.get(1);
    rv.set_bool(target.delete(scope, key).unwrap_or(true));
}

fn iso_get_own_prop_desc_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(target) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        rv.set_undefined();
        return;
    };
    let Ok(name) = v8::Local::<v8::Name>::try_from(args.get(1)) else {
        rv.set_undefined();
        return;
    };
    if target.has_own_property(scope, name) == Some(true)
        && let Some(desc) = target.get_own_property_descriptor(scope, name)
    {
        rv.set(desc);
        return;
    }
    rv.set_undefined();
}

fn iso_own_keys_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(target) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        rv.set(v8::Array::new(scope, 0).into());
        return;
    };
    let gargs = v8::GetPropertyNamesArgsBuilder::new()
        .property_filter(v8::PropertyFilter::ALL_PROPERTIES)
        .build();
    let arr = target
        .get_own_property_names(scope, gargs)
        .unwrap_or_else(|| v8::Array::new(scope, 0));
    rv.set(arr.into());
}

fn set_trap(
    scope: &mut v8::PinScope,
    handler: v8::Local<v8::Object>,
    name: &str,
    len: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    if let (Some(k), Some(f)) = (
        v8_str(scope, name),
        v8::Function::builder(cb)
            .length(len)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = handler.set(scope, k.into(), f.into());
    }
}

/// Create (or return existing idempotent) isolated world for `world_name`.
pub(crate) fn ensure_isolated_world_in_scope(
    scope: &mut v8::PinScope,
    page_url: &str,
    world_name: Option<&str>,
    explicit_id: Option<i64>,
) -> Result<(i64, ExecutionContextDesc, bool), HostError> {
    let name_str = world_name.unwrap_or("").to_string();
    if !name_str.is_empty()
        && let Some((existing_id, meta)) = with_cdp_state(scope, |st| {
            let id = *st.world_name_to_id.get(&name_str)?;
            let m = st.isolated_worlds.get(&id)?.clone();
            Some((id, m))
        })
    {
        return Ok((
            existing_id,
            make_context_desc(existing_id, meta.origin, meta.name, false),
            false,
        ));
    }

    let origin = origin_from_url(page_url);
    let ctx_id = with_cdp_state_mut(scope, |st| {
        let id = match explicit_id {
            Some(v) if v > 0 => {
                if v >= st.next_context_id {
                    st.next_context_id = v + 1;
                }
                v
            }
            _ => {
                let id = st.next_context_id;
                st.next_context_id += 1;
                id
            }
        };
        st.isolated_worlds.insert(
            id,
            IsolatedWorldMeta {
                id,
                name: name_str.clone(),
                origin: origin.clone(),
            },
        );
        if !name_str.is_empty() {
            st.world_name_to_id.insert(name_str.clone(), id);
        }
        id
    });

    let world_store = v8::Object::new(scope);
    let bound_cache = v8::Map::new(scope);
    let handler = v8::Object::new(scope);
    set_trap(scope, handler, "get", 3, iso_get_trap);
    set_trap(scope, handler, "set", 4, iso_set_trap);
    set_trap(scope, handler, "has", 2, iso_has_trap);
    set_trap(
        scope,
        handler,
        "defineProperty",
        3,
        iso_define_property_trap,
    );
    set_trap(
        scope,
        handler,
        "deleteProperty",
        2,
        iso_delete_property_trap,
    );
    set_trap(
        scope,
        handler,
        "getOwnPropertyDescriptor",
        2,
        iso_get_own_prop_desc_trap,
    );
    set_trap(scope, handler, "ownKeys", 1, iso_own_keys_trap);

    let proxy = v8::Proxy::new(scope, world_store, handler)
        .ok_or_else(|| HostError::Engine("failed to allocate isolated world Proxy".into()))?;
    // `v8::script_compiler::compile_function` requires each context extension to
    // be a real `JSObject` (not a bare `JSProxy`). Wrapping `proxy` as the
    // prototype of a clean empty `JSObject` routes every identifier lookup and
    // property write through `proxy` cleanly while keeping main `window` 100% untouched.
    let scope_ext = v8::Object::with_prototype_and_properties(scope, proxy.into(), &[], &[]);
    let meta_arr = v8::Array::new_with_elements(scope, &[proxy.into(), bound_cache.into()]);
    set_private(scope, world_store, PRIV_WORLD_META, meta_arr.into());

    let entry =
        v8::Array::new_with_elements(scope, &[world_store.into(), proxy.into(), scope_ext.into()]);
    let worlds_map = get_or_create_global_private_map(scope, PRIV_CDP_WORLDS)
        .ok_or_else(|| HostError::Engine("failed to allocate isolated worlds map".into()))?;
    let key = v8_str(scope, &ctx_id.to_string())
        .ok_or_else(|| HostError::Engine("failed to allocate context id key".into()))?;
    let _ = worlds_map.set(scope, key.into(), entry.into());

    let desc = make_context_desc(ctx_id, origin, name_str, false);
    Ok((ctx_id, desc, true))
}

/// Look up `(world_store, world_proxy, scope_ext)` for an isolated world `context_id`.
pub(crate) fn lookup_isolated_world<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context_id: i64,
) -> Option<(
    v8::Local<'s, v8::Object>,
    v8::Local<'s, v8::Object>,
    v8::Local<'s, v8::Object>,
)> {
    let worlds_map = get_or_create_global_private_map(scope, PRIV_CDP_WORLDS)?;
    let key = v8_str(scope, &context_id.to_string())?;
    let entry = worlds_map.get(scope, key.into())?;
    let arr = v8::Local::<v8::Array>::try_from(entry).ok()?;
    let store = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let proxy = arr
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let scope_ext = arr
        .get_index(scope, 2)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    Some((store, proxy, scope_ext))
}

/// Native V8 callback installed by `Runtime.addBinding`.
fn cdp_binding_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(meta) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(name) = meta
        .get_index(scope, 0)
        .map(|v| v.to_rust_string_lossy(scope))
    else {
        return;
    };
    let ctx_id = meta
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .map(|n| n as i64)
        .unwrap_or_else(|| with_cdp_state(scope, |st| st.active_context_id));

    let payload = if args.length() == 0 || args.get(0).is_undefined() {
        String::new()
    } else if args.get(0).is_string() {
        args.get(0).to_rust_string_lossy(scope)
    } else {
        v8::tc_scope!(let tc, scope);
        args.get(0)
            .to_string(tc)
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_default()
    };

    emit_cdp_event(
        scope,
        CdpEventOut::BindingCalled {
            name,
            payload,
            execution_context_id: ctx_id,
        },
    );
}

/// Install a native V8 binding function (`Runtime.addBinding`) into the main
/// world or an already-existing targeted isolated world. When
/// `execution_context_name` refers to a world that does not exist yet, this is
/// a no-op (the tab worker replays persistent bindings once the world is
/// explicitly created via `Page.createIsolatedWorld`).
pub(crate) fn install_binding_in_scope(
    scope: &mut v8::PinScope,
    name: &str,
    execution_context_id: Option<i64>,
    execution_context_name: Option<&str>,
) -> Result<(), HostError> {
    if name.trim().is_empty() {
        return Err(HostError::InvalidConfig(
            "binding name must be non-empty".into(),
        ));
    }
    let default_ctx_id = with_cdp_state(scope, |st| st.default_context_id);
    let (target_obj, target_ctx_id) = if let Some(cid) = execution_context_id {
        if cid == default_ctx_id {
            (scope.get_current_context().global(scope), default_ctx_id)
        } else if let Some((store, _, _)) = lookup_isolated_world(scope, cid) {
            (store, cid)
        } else {
            return Err(HostError::InvalidConfig(format!(
                "Cannot find context with specified id {cid}"
            )));
        }
    } else if let Some(wn) = execution_context_name.filter(|s| !s.is_empty()) {
        let Some(cid) = with_cdp_state(scope, |st| st.world_name_to_id.get(wn).copied()) else {
            return Ok(());
        };
        let (store, _, _) = lookup_isolated_world(scope, cid)
            .ok_or_else(|| HostError::Engine("isolated world store missing".into()))?;
        (store, cid)
    } else {
        (scope.get_current_context().global(scope), default_ctx_id)
    };

    let name_v8 = v8_str(scope, name)
        .ok_or_else(|| HostError::Engine("failed to allocate binding name".into()))?;
    let ctx_num = v8::Number::new(scope, target_ctx_id as f64);
    let data = v8::Array::new_with_elements(scope, &[name_v8.into(), ctx_num.into()]);
    let func = v8::Function::builder(cdp_binding_cb)
        .length(1)
        .data(data.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        .ok_or_else(|| HostError::Engine("failed to allocate binding function".into()))?;
    func.set_name(name_v8);
    let _ = target_obj.set(scope, name_v8.into(), func.into());
    Ok(())
}

/// Remove a binding from main world and every isolated world (`Runtime.removeBinding`).
pub(crate) fn remove_binding_in_scope(scope: &mut v8::PinScope, name: &str) {
    let Some(key) = v8_str(scope, name) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let _ = global.delete(scope, key.into());
    let world_ids: Vec<i64> =
        with_cdp_state(scope, |st| st.isolated_worlds.keys().copied().collect());
    for cid in world_ids {
        if let Some((store, _, _)) = lookup_isolated_world(scope, cid) {
            let _ = store.delete(scope, key.into());
        }
    }
}
