//! Native V8 implementation of WHATWG HTML §9.6 `BroadcastChannel`
//! (`[Exposed=(Window,Worker)]`, inherits `EventTarget`).
//!
//! Architecture & GC safety:
//! - Zero `unsafe`, zero `#[allow(`, zero `v8::Global` GC-cycle roots.
//! - Live peer discovery uses non-owning `v8::Weak<v8::Object>` handles inside
//!   [`NetApisRegistry::bc_peers`], pruned lazily and cleared on warm reuse.
//! - Channels with an attached `onmessage` handler are additionally anchored in
//!   a per-context `v8::Private` `v8::Map` (`PRIV_BC_ANCHORS`) until `onmessage`
//!   is cleared, `close()` is called, or `reset_for_reuse()` runs — matching
//!   HTML §9.6 GC semantics while guaranteeing 100% cyclic reclamation on close.
//! - `postMessage` clones via native `webidl::clone_encoding::structured_clone_value`
//!   (propagating `DataCloneError` synchronously) and delivers asynchronously to
//!   every open same-origin peer with matching `name` (excluding sender).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::shared::{
    BroadcastPeerEntry, NetApisRegistry, current_generation, current_origin, fire_message_event,
    get_event_handler, schedule_macrotask, set_event_handler,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, clear_global_private_map, get_or_create_global_private_map,
    require_construct_call, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::clone_encoding::{deserialize_from_bytes, serialize_to_bytes};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::tab_context::TabContextBinding;

const PRIV_BC_ONMESSAGE: &str = "__bo_bc_onmessage__";
const PRIV_BC_ONMESSAGEERROR: &str = "__bo_bc_onmessageerror__";
pub(super) const PRIV_BC_ANCHORS: &str = "__bo_bc_anchors__";

struct BroadcastChannelState {
    id: u64,
    name: String,
    origin: String,
    generation: u64,
    closed: bool,
}

fn bc_anchor(scope: &mut v8::PinScope, id: u64, obj: v8::Local<v8::Object>) {
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_BC_ANCHORS) {
        let key = v8::Number::new(scope, id as f64);
        let _ = map.set(scope, key.into(), obj.into());
    }
}

fn bc_unanchor(scope: &mut v8::PinScope, id: u64) {
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_BC_ANCHORS) {
        let key = v8::Number::new(scope, id as f64);
        let _ = map.delete(scope, key.into());
    }
}

fn bc_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "BroadcastChannel") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'BroadcastChannel': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let origin = current_origin(scope);
    let this = args.this();

    let Some(reg_rc) = WebIdlStore::clone_module_rc(scope, || NetApisRegistry::new(false)) else {
        return;
    };
    let (id, generation) = {
        let mut reg = reg_rc.borrow_mut();
        let id = reg.next_bc_id;
        reg.next_bc_id = reg.next_bc_id.wrapping_add(1).max(1);
        let weak = v8::Weak::new(scope, this);
        reg.bc_peers.insert(
            id,
            BroadcastPeerEntry {
                origin: origin.clone(),
                name: name.clone(),
                weak,
            },
        );
        (id, reg.generation)
    };

    let state = Rc::new(RefCell::new(BroadcastChannelState {
        id,
        name,
        origin,
        generation,
        closed: false,
    }));
    WebIdlStore::wrap(scope, this, InterfaceId::BroadcastChannel, state);
}

fn bc_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<BroadcastChannelState>(
        scope,
        args.this().into(),
        InterfaceId::BroadcastChannel,
    ) else {
        return;
    };
    let name = rc.borrow().name.clone();
    if let Some(s) = v8_str(scope, &name) {
        rv.set(s.into());
    }
}

fn bc_get_onmessage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_BC_ONMESSAGE, rv);
}

fn bc_set_onmessage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let val = args.get(0);
    set_event_handler(scope, this, PRIV_BC_ONMESSAGE, val);
    if let Some(rc) = WebIdlStore::clone_rc::<BroadcastChannelState>(
        scope,
        this.into(),
        InterfaceId::BroadcastChannel,
    ) {
        let (id, closed) = {
            let st = rc.borrow();
            (st.id, st.closed)
        };
        if !closed && val.is_object() {
            bc_anchor(scope, id, this);
        } else {
            bc_unanchor(scope, id);
        }
    }
}

fn bc_get_onmessageerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_BC_ONMESSAGEERROR, rv);
}

fn bc_set_onmessageerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_BC_ONMESSAGEERROR, args.get(0));
}

fn deliver_bc_message_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(peer_val) = payload.get_index(scope, 0) else {
        return;
    };
    let Ok(peer_obj) = v8::Local::<v8::Object>::try_from(peer_val) else {
        return;
    };
    let data = payload
        .get_index(scope, 1)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let origin = payload
        .get_index(scope, 2)
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();

    let Some(rc) = WebIdlStore::clone_rc::<BroadcastChannelState>(
        scope,
        peer_obj.into(),
        InterfaceId::BroadcastChannel,
    ) else {
        return;
    };
    let (closed, generation) = {
        let st = rc.borrow();
        (st.closed, st.generation)
    };
    if closed || generation != current_generation(scope) {
        return;
    }
    fire_message_event(scope, peer_obj, "message", data, &origin, "");
}

fn dispatch_trusted_bc_message(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    event_type: &str,
    data: v8::Local<v8::Value>,
    origin: &str,
) {
    let Some(ctor) = WebIdlStore::get_constructor(scope, InterfaceId::MessageEvent) else {
        return;
    };
    let Some(et) = v8_str(scope, event_type) else {
        return;
    };
    let init = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "data") {
        let _ = init.set(scope, k.into(), data);
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "origin"), v8_str(scope, origin)) {
        let _ = init.set(scope, k.into(), v.into());
    }
    v8::tc_scope!(let tc, scope);
    if let Some(ev_obj) = ctor.new_instance(tc, &[et.into(), init.into()]) {
        let _ = events::mark_event_trusted(tc, ev_obj.into());
        let _ = events::dispatch_event_on(tc, target, ev_obj);
    }
}

/// Deliver an incoming cross-tab `BroadcastChannel` message (`CrossTabEvent::BroadcastMessage`)
/// to every open same-origin channel in this isolate matching `channel_name`.
pub(crate) fn deliver_cross_tab_broadcast(
    scope: &mut v8::PinScope,
    origin: &str,
    channel_name: &str,
    payload: &[u8],
) {
    if origin.is_empty() || origin == "null" {
        return;
    }
    // Guard against in-flight messages arriving after a cross-origin navigation.
    if current_origin(scope) != origin {
        return;
    }
    let cur_gen = current_generation(scope);
    let mut live_peers: Vec<v8::Local<v8::Object>> = Vec::new();
    if let Some(reg_rc) = WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope) {
        let mut dead_ids: Vec<u64> = Vec::new();
        {
            let reg = reg_rc.borrow();
            for (&pid, entry) in &reg.bc_peers {
                match entry.weak.to_local(scope) {
                    Some(obj) => {
                        if entry.name == channel_name && entry.origin == origin {
                            live_peers.push(obj);
                        }
                    }
                    None => dead_ids.push(pid),
                }
            }
        }
        if !dead_ids.is_empty() {
            let mut reg = reg_rc.borrow_mut();
            for pid in dead_ids {
                reg.bc_peers.remove(&pid);
            }
        }
    }

    for peer in live_peers {
        let active = WebIdlStore::clone_rc::<BroadcastChannelState>(
            scope,
            peer.into(),
            InterfaceId::BroadcastChannel,
        )
        .is_some_and(|p_rc| {
            let st = p_rc.borrow();
            !st.closed && st.generation == cur_gen
        });
        if !active {
            continue;
        }
        let delivered = {
            v8::tc_scope!(let tc, scope);
            if let Some(cloned) = deserialize_from_bytes(tc, payload) {
                if !tc.has_caught() {
                    dispatch_trusted_bc_message(tc, peer, "message", cloned, origin);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if !delivered {
            let null_v: v8::Local<v8::Value> = v8::null(scope).into();
            dispatch_trusted_bc_message(scope, peer, "messageerror", null_v, origin);
        }
    }
}

fn bc_post_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'postMessage' on 'BroadcastChannel': 1 argument required, but only 0 present.",
        );
        return;
    }
    let this = args.this();
    let Some(rc) = WebIdlStore::clone_rc::<BroadcastChannelState>(
        scope,
        this.into(),
        InterfaceId::BroadcastChannel,
    ) else {
        return;
    };
    let (sender_id, name, origin, closed) = {
        let st = rc.borrow();
        (st.id, st.name.clone(), st.origin.clone(), st.closed)
    };
    if closed {
        throw_dom_exception(scope, "Channel is closed", "InvalidStateError");
        return;
    }

    // Serialize ONCE upfront (HTML §9.6: getters run exactly once regardless of
    // peer count, and DataCloneError propagates synchronously even with 0 peers).
    let msg = args.get(0);
    let Some(serialized_bytes) = serialize_to_bytes(scope, msg) else {
        return;
    };

    // Collect live peer objects & prune GC'd weak handles.
    let mut live_peers: Vec<v8::Local<v8::Object>> = Vec::new();
    if let Some(reg_rc) = WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope) {
        let mut dead_ids: Vec<u64> = Vec::new();
        {
            let reg = reg_rc.borrow();
            for (&pid, entry) in &reg.bc_peers {
                match entry.weak.to_local(scope) {
                    Some(obj) => {
                        if pid != sender_id && entry.name == name && entry.origin == origin {
                            live_peers.push(obj);
                        }
                    }
                    None => dead_ids.push(pid),
                }
            }
        }
        if !dead_ids.is_empty() {
            let mut reg = reg_rc.borrow_mut();
            for pid in dead_ids {
                reg.bc_peers.remove(&pid);
            }
        }
    }

    let origin_v: v8::Local<v8::Value> = v8_str(scope, &origin)
        .map(Into::into)
        .unwrap_or_else(|| v8::undefined(scope).into());

    for peer in live_peers {
        let peer_closed = WebIdlStore::clone_rc::<BroadcastChannelState>(
            scope,
            peer.into(),
            InterfaceId::BroadcastChannel,
        )
        .is_none_or(|p_rc| p_rc.borrow().closed);
        if peer_closed {
            continue;
        }
        let Some(cloned) = deserialize_from_bytes(scope, &serialized_bytes) else {
            return;
        };
        let payload = v8::Array::new_with_elements(scope, &[peer.into(), cloned, origin_v]);
        if let Some(cb) = v8::Function::builder(deliver_bc_message_cb)
            .length(0)
            .data(payload.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            schedule_macrotask(scope, cb, 0);
        }
    }

    // Cross-tab fan-out via SharedBrowserContext (opaque "null"/empty origins
    // never broadcast across tabs per HTML §9.6).
    if !origin.is_empty() && origin != "null" {
        let binding = {
            let op_state_rc = deno_core::JsRuntime::op_state_from(scope);
            let op_state = op_state_rc.borrow();
            op_state.try_borrow::<TabContextBinding>().cloned()
        };
        if let Some(binding) = binding {
            binding.context.broadcast_channel_message(
                &binding.tab_id,
                &origin,
                &name,
                serialized_bytes,
            );
        }
    }
}

fn bc_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = WebIdlStore::clone_rc::<BroadcastChannelState>(
        scope,
        this.into(),
        InterfaceId::BroadcastChannel,
    ) else {
        return;
    };
    let id = {
        let mut st = rc.borrow_mut();
        if st.closed {
            return;
        }
        st.closed = true;
        st.id
    };
    bc_unanchor(scope, id);
    if let Some(reg_rc) = WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope) {
        reg_rc.borrow_mut().bc_peers.remove(&id);
    }
}

pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    clear_global_private_map(scope, PRIV_BC_ANCHORS);
    if let Some(reg_rc) = WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope) {
        reg_rc.borrow_mut().bc_peers.clear();
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::BroadcastChannel, bc_ctor, 1)
        .inherit(InterfaceId::EventTarget)
        .getter("name", bc_get_name)
        .getter_setter("onmessage", bc_get_onmessage, bc_set_onmessage)
        .getter_setter(
            "onmessageerror",
            bc_get_onmessageerror,
            bc_set_onmessageerror,
        )
        .method("postMessage", bc_post_message, 1)
        .method("close", bc_close, 0)
        .finish();
    crate::js_runtime::webidl::register_cross_tab_broadcast_handler(
        scope,
        deliver_cross_tab_broadcast,
    );
}
