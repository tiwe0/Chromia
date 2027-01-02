//! Per-page CDP Runtime state (`OpState`), bounded `v8::Private` handle table,
//! `RemoteObject` / `ExceptionDetails` serialization, `CallArgument` decoding,
//! and `Runtime.getProperties` / `releaseObject` / `releaseObjectGroup`.
//!
//! GC & stealth invariants:
//! - ZERO `v8::Global`: all retained JS objects, isolated world stores/proxies,
//!   and pending Promises live inside `v8::Private` `v8::Map` slots on
//!   `globalThis` so V8's GC traces and collects them naturally.
//! - Hard handle cap (`MAX_CDP_OBJECT_HANDLES = 4096`) with FIFO eviction from
//!   both Rust metadata maps and the V8 private `v8::Map`.

use std::collections::{HashMap, VecDeque};

use deno_core::{JsRuntime, v8};
use serde_json::{Number, Value};
use tokio::sync::mpsc;

use crate::cdp::types::{CdpEventOut, ExceptionDetails, ExecutionContextDesc, RemoteObject};
use crate::host::HostError;
use crate::js_runtime::webidl::builder::{
    clear_global_private_map, get_or_create_global_private_map, get_prop, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::wrapper::try_node_id;

/// Maximum live `RemoteObject` handles retained per page before FIFO eviction.
pub(crate) const MAX_CDP_OBJECT_HANDLES: usize = 4_096;
/// Maximum pending `awaitPromise` evaluations tracked concurrently per page.
pub(crate) const MAX_PENDING_CDP_PROMISES: usize = 256;

/// Private `v8::Map` on `globalThis`: `objectId (String) -> v8::Value`.
pub(crate) const PRIV_CDP_HANDLES: &str = "__chromia_cdp_handles__";
/// Private `v8::Map` on `globalThis`: `contextId (String) -> [store, proxy, boundCache]`.
pub(crate) const PRIV_CDP_WORLDS: &str = "__chromia_cdp_worlds__";
/// Private `v8::Map` on `globalThis`: `evalId (String) -> v8::Promise`.
pub(crate) const PRIV_CDP_PENDING: &str = "__chromia_cdp_pending__";

#[derive(Debug, Clone)]
pub(crate) struct HandleMeta {
    pub(crate) object_group: Option<String>,
    pub(crate) context_id: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct IsolatedWorldMeta {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) origin: String,
}

/// Pure-Rust POD CDP runtime state stored inside deno_core's `OpState`.
/// Holds ZERO V8 handles.
pub(crate) struct CdpRuntimeState {
    pub(crate) default_context_id: i64,
    pub(crate) next_context_id: i64,
    pub(crate) active_context_id: i64,
    pub(crate) isolated_worlds: HashMap<i64, IsolatedWorldMeta>,
    pub(crate) world_name_to_id: HashMap<String, i64>,
    pub(crate) next_handle_seq: u64,
    pub(crate) handles: HashMap<String, HandleMeta>,
    pub(crate) group_index: HashMap<String, Vec<String>>,
    pub(crate) handle_order: VecDeque<String>,
    pub(crate) next_exception_id: i64,
    pub(crate) next_pending_eval_id: u64,
    pub(crate) event_sink: Option<mpsc::UnboundedSender<CdpEventOut>>,
    pub(crate) hooks_installed: bool,
}

impl Default for CdpRuntimeState {
    fn default() -> Self {
        Self {
            default_context_id: 1,
            next_context_id: 2,
            active_context_id: 1,
            isolated_worlds: HashMap::new(),
            world_name_to_id: HashMap::new(),
            next_handle_seq: 1,
            handles: HashMap::new(),
            group_index: HashMap::new(),
            handle_order: VecDeque::new(),
            next_exception_id: 1,
            next_pending_eval_id: 1,
            event_sink: None,
            hooks_installed: false,
        }
    }
}

pub(crate) fn with_cdp_state<R>(scope: &v8::PinScope, f: impl FnOnce(&CdpRuntimeState) -> R) -> R {
    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    if !borrowed.has::<CdpRuntimeState>() {
        borrowed.put(CdpRuntimeState::default());
    }
    let st = borrowed.borrow::<CdpRuntimeState>();
    f(st)
}

pub(crate) fn with_cdp_state_mut<R>(
    scope: &v8::PinScope,
    f: impl FnOnce(&mut CdpRuntimeState) -> R,
) -> R {
    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    if !borrowed.has::<CdpRuntimeState>() {
        borrowed.put(CdpRuntimeState::default());
    }
    let st = borrowed.borrow_mut::<CdpRuntimeState>();
    f(st)
}

/// Forget all that belongs to the document that leaves the page: the objects that
/// clients know, the isolated worlds and the promises that they wait for. The
/// numbers go on, so that none of them stands for something new.
pub(crate) fn reset_for_reuse(scope: &mut v8::PinScope) {
    with_cdp_state_mut(scope, |st| {
        *st = CdpRuntimeState {
            default_context_id: st.default_context_id,
            next_context_id: st.next_context_id,
            active_context_id: st.default_context_id,
            next_handle_seq: st.next_handle_seq,
            next_exception_id: st.next_exception_id,
            next_pending_eval_id: st.next_pending_eval_id,
            event_sink: st.event_sink.take(),
            hooks_installed: st.hooks_installed,
            ..CdpRuntimeState::default()
        };
    });
    for map in [PRIV_CDP_HANDLES, PRIV_CDP_WORLDS, PRIV_CDP_PENDING] {
        clear_global_private_map(scope, map);
    }
}

/// Emit a [`CdpEventOut`] to the attached sink, silently dropping closed sinks.
pub(crate) fn emit_cdp_event(scope: &v8::PinScope, ev: CdpEventOut) {
    let sink = with_cdp_state(scope, |st| st.event_sink.clone());
    if let Some(tx) = sink
        && tx.send(ev).is_err()
    {
        with_cdp_state_mut(scope, |st| {
            if st
                .event_sink
                .as_ref()
                .is_some_and(mpsc::UnboundedSender::is_closed)
            {
                st.event_sink = None;
            }
        });
    }
}

/// Compute origin string from a document URL (matching Chrome CDP format).
pub(crate) fn origin_from_url(url_str: &str) -> String {
    if let Ok(u) = url::Url::parse(url_str) {
        let origin = u.origin().ascii_serialization();
        if !origin.is_empty() && origin != "null" {
            return origin;
        }
    }
    "://".to_string()
}

/// Build an [`ExecutionContextDesc`] for the main or isolated world.
pub(crate) fn make_context_desc(
    id: i64,
    origin: String,
    name: String,
    is_default: bool,
) -> ExecutionContextDesc {
    ExecutionContextDesc {
        id,
        origin,
        name,
        unique_id: format!("chromia-ctx-{id}"),
        is_default,
        frame_id: "main".to_string(),
    }
}

/// Register a JS value in the per-page `v8::Private` handle map and return its
/// `objectId`, evicting the oldest handle(s) if [`MAX_CDP_OBJECT_HANDLES`] is
/// reached.
pub(crate) fn register_handle(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    object_group: Option<&str>,
    context_id: i64,
) -> String {
    let (object_id, evicted) = with_cdp_state_mut(scope, |st| {
        let seq = st.next_handle_seq;
        st.next_handle_seq = st.next_handle_seq.wrapping_add(1).max(1);
        let id = format!("cdp-obj-{context_id}-{seq}");
        let mut evicted_ids = Vec::new();
        if st.handle_order.len() > MAX_CDP_OBJECT_HANDLES * 2 {
            st.handle_order.retain(|old| st.handles.contains_key(old));
        }
        while st.handles.len() >= MAX_CDP_OBJECT_HANDLES {
            if let Some(old_id) = st.handle_order.pop_front() {
                if let Some(old_meta) = st.handles.remove(&old_id) {
                    if let Some(ref grp) = old_meta.object_group
                        && let Some(list) = st.group_index.get_mut(grp)
                    {
                        list.retain(|k| k != &old_id);
                        if list.is_empty() {
                            st.group_index.remove(grp);
                        }
                    }
                    evicted_ids.push(old_id);
                }
            } else {
                break;
            }
        }
        let grp_owned = object_group.map(str::to_string);
        if let Some(ref g) = grp_owned {
            st.group_index
                .entry(g.clone())
                .or_default()
                .push(id.clone());
        }
        st.handles.insert(
            id.clone(),
            HandleMeta {
                object_group: grp_owned,
                context_id,
            },
        );
        st.handle_order.push_back(id.clone());
        (id, evicted_ids)
    });

    if let Some(map) = get_or_create_global_private_map(scope, PRIV_CDP_HANDLES) {
        for old_id in evicted {
            if let Some(k) = v8_str(scope, &old_id) {
                let _ = map.delete(scope, k.into());
            }
        }
        if let Some(k) = v8_str(scope, &object_id) {
            let _ = map.set(scope, k.into(), val);
        }
    }
    object_id
}

/// Look up a retained JS value and its metadata by `objectId`.
pub(crate) fn lookup_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object_id: &str,
) -> Option<(v8::Local<'s, v8::Value>, HandleMeta)> {
    let meta = with_cdp_state(scope, |st| st.handles.get(object_id).cloned())?;
    let map = get_or_create_global_private_map(scope, PRIV_CDP_HANDLES)?;
    let key = v8_str(scope, object_id)?;
    let val = map.get(scope, key.into())?;
    if val.is_undefined() {
        return None;
    }
    Some((val, meta))
}

/// Release a single `objectId` from both V8 private map and Rust metadata.
pub(crate) fn release_handle(scope: &mut v8::PinScope, object_id: &str) {
    with_cdp_state_mut(scope, |st| {
        if let Some(meta) = st.handles.remove(object_id)
            && let Some(ref grp) = meta.object_group
            && let Some(list) = st.group_index.get_mut(grp)
        {
            list.retain(|k| k != object_id);
            if list.is_empty() {
                st.group_index.remove(grp);
            }
        }
        if st.handle_order.len() > MAX_CDP_OBJECT_HANDLES * 2 {
            st.handle_order.retain(|old| st.handles.contains_key(old));
        }
    });
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_CDP_HANDLES)
        && let Some(k) = v8_str(scope, object_id)
    {
        let _ = map.delete(scope, k.into());
    }
}

/// Release every `objectId` registered in `object_group`.
pub(crate) fn release_handle_group(scope: &mut v8::PinScope, object_group: &str) {
    let ids = with_cdp_state_mut(scope, |st| {
        let removed = st.group_index.remove(object_group).unwrap_or_default();
        for id in &removed {
            st.handles.remove(id);
        }
        if st.handle_order.len() > MAX_CDP_OBJECT_HANDLES * 2 {
            st.handle_order.retain(|old| st.handles.contains_key(old));
        }
        removed
    });
    if ids.is_empty() {
        return;
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_CDP_HANDLES) {
        for id in ids {
            if let Some(k) = v8_str(scope, &id) {
                let _ = map.delete(scope, k.into());
            }
        }
    }
}

/// Stash a pending `v8::Promise` in `PRIV_CDP_PENDING` and return its unique `eval_id`.
pub(crate) fn stash_pending_promise(
    scope: &mut v8::PinScope,
    promise: v8::Local<v8::Promise>,
) -> Result<u64, HostError> {
    let eval_id = with_cdp_state_mut(scope, |st| {
        let id = st.next_pending_eval_id;
        st.next_pending_eval_id = st.next_pending_eval_id.wrapping_add(1).max(1);
        id
    });
    let map = get_or_create_global_private_map(scope, PRIV_CDP_PENDING)
        .ok_or_else(|| HostError::Engine("failed to allocate CDP pending promise map".into()))?;
    if map.size() >= MAX_PENDING_CDP_PROMISES {
        return Err(HostError::Engine(
            "too many concurrent pending CDP promises".into(),
        ));
    }
    let key = v8_str(scope, &eval_id.to_string())
        .ok_or_else(|| HostError::Engine("failed to allocate eval_id string".into()))?;
    let _ = map.set(scope, key.into(), promise.into());
    Ok(eval_id)
}

/// Read a stashed pending `v8::Promise` by `eval_id`.
pub(crate) fn get_pending_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    eval_id: u64,
) -> Option<v8::Local<'s, v8::Promise>> {
    let map = get_or_create_global_private_map(scope, PRIV_CDP_PENDING)?;
    let key = v8_str(scope, &eval_id.to_string())?;
    let val = map.get(scope, key.into())?;
    v8::Local::<v8::Promise>::try_from(val).ok()
}

/// Delete a stashed pending `v8::Promise` by `eval_id`.
pub(crate) fn delete_pending_promise(scope: &mut v8::PinScope, eval_id: u64) {
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_CDP_PENDING)
        && let Some(key) = v8_str(scope, &eval_id.to_string())
    {
        let _ = map.delete(scope, key.into());
    }
}

fn truncate_str(s: String, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s;
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("...");
    out
}

fn format_number_json(n: f64) -> Option<Value> {
    if !n.is_finite() {
        return None;
    }
    if n.fract() == 0.0 && (-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(&n) {
        return Some(Value::Number((n as i64).into()));
    }
    Number::from_f64(n).map(Value::Number)
}

fn describe_object(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    subtype: Option<&str>,
) -> String {
    v8::tc_scope!(let tc, scope);
    match subtype {
        Some("array") => {
            let len = v8::Local::<v8::Array>::try_from(obj)
                .map(|a| a.length())
                .unwrap_or(0);
            format!("Array({len})")
        }
        Some("error") => {
            if let Some(stk) = get_prop(tc, obj, "stack").filter(|v| v.is_string()) {
                return truncate_str(stk.to_rust_string_lossy(tc), 2048);
            }
            obj.to_string(tc)
                .map(|s| truncate_str(s.to_rust_string_lossy(tc), 512))
                .unwrap_or_else(|| "Error".to_string())
        }
        Some("date") | Some("regexp") => obj
            .to_string(tc)
            .map(|s| truncate_str(s.to_rust_string_lossy(tc), 256))
            .unwrap_or_else(|| obj.get_constructor_name().to_rust_string_lossy(tc)),
        Some("node") => {
            let mut desc = get_prop(tc, obj, "nodeName")
                .and_then(|v| to_rust_string(tc, v))
                .unwrap_or_else(|| obj.get_constructor_name().to_rust_string_lossy(tc));
            if let Some(id) = get_prop(tc, obj, "id")
                .filter(|v| v.is_string())
                .map(|v| v.to_rust_string_lossy(tc))
                .filter(|s| !s.is_empty())
            {
                desc = format!("{}#{id}", desc.to_ascii_lowercase());
            } else {
                desc = desc.to_ascii_lowercase();
            }
            desc
        }
        _ => {
            let ctor = obj.get_constructor_name().to_rust_string_lossy(tc);
            if ctor.is_empty() {
                "Object".to_string()
            } else {
                ctor
            }
        }
    }
}

fn detect_object_subtype(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<&'static str> {
    if try_node_id(scope, val).is_some() {
        return Some("node");
    }
    if val.is_array() {
        return Some("array");
    }
    if val.is_reg_exp() {
        return Some("regexp");
    }
    if val.is_date() {
        return Some("date");
    }
    if val.is_map() {
        return Some("map");
    }
    if val.is_set() {
        return Some("set");
    }
    if val.is_weak_map() {
        return Some("weakmap");
    }
    if val.is_weak_set() {
        return Some("weakset");
    }
    if val.is_promise() {
        return Some("promise");
    }
    if val.is_proxy() {
        return Some("proxy");
    }
    if val.is_native_error() {
        return Some("error");
    }
    if val.is_typed_array() {
        return Some("typedarray");
    }
    if val.is_array_buffer() {
        return Some("arraybuffer");
    }
    if val.is_generator_object() {
        return Some("generator");
    }
    if val.is_map_iterator() || val.is_set_iterator() {
        return Some("iterator");
    }
    None
}

/// Serialize a V8 value into an exact CDP [`RemoteObject`].
///
/// When `return_by_value` is `true`, JSON-serializable objects are encoded via
/// native `v8::json::stringify` (zero page `JSON.stringify` trust), while
/// special numbers (`NaN`, `Infinity`, `-Infinity`, `-0`) still emit
/// `unserializableValue` so Playwright/Puppeteer round-trip them faithfully.
pub(crate) fn serialize_remote_object(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    return_by_value: bool,
    object_group: Option<&str>,
    context_id: i64,
) -> Result<RemoteObject, HostError> {
    if val.is_undefined() {
        return Ok(RemoteObject::undefined());
    }
    if val.is_null() {
        return Ok(RemoteObject::null());
    }
    if val.is_boolean() {
        return Ok(RemoteObject {
            r#type: "boolean".to_string(),
            subtype: None,
            class_name: None,
            value: Some(Value::Bool(val.boolean_value(scope))),
            unserializable_value: None,
            description: None,
            object_id: None,
        });
    }
    if val.is_number() {
        let n = val.number_value(scope).unwrap_or(f64::NAN);
        if n.is_nan() {
            return Ok(RemoteObject {
                r#type: "number".to_string(),
                subtype: None,
                class_name: None,
                value: None,
                unserializable_value: Some("NaN".to_string()),
                description: Some("NaN".to_string()),
                object_id: None,
            });
        }
        if n.is_infinite() {
            let tag = if n.is_sign_positive() {
                "Infinity"
            } else {
                "-Infinity"
            };
            return Ok(RemoteObject {
                r#type: "number".to_string(),
                subtype: None,
                class_name: None,
                value: None,
                unserializable_value: Some(tag.to_string()),
                description: Some(tag.to_string()),
                object_id: None,
            });
        }
        if n == 0.0 && n.is_sign_negative() {
            return Ok(RemoteObject {
                r#type: "number".to_string(),
                subtype: None,
                class_name: None,
                value: None,
                unserializable_value: Some("-0".to_string()),
                description: Some("-0".to_string()),
                object_id: None,
            });
        }
        return Ok(RemoteObject {
            r#type: "number".to_string(),
            subtype: None,
            class_name: None,
            value: format_number_json(n),
            unserializable_value: None,
            description: Some(n.to_string()),
            object_id: None,
        });
    }
    if val.is_string() {
        return Ok(RemoteObject::string(val.to_rust_string_lossy(scope)));
    }
    if val.is_big_int() {
        v8::tc_scope!(let tc, scope);
        let s = val
            .to_string(tc)
            .map(|x| format!("{}n", x.to_rust_string_lossy(tc)))
            .unwrap_or_else(|| "0n".to_string());
        return Ok(RemoteObject {
            r#type: "bigint".to_string(),
            subtype: None,
            class_name: None,
            value: None,
            unserializable_value: Some(s.clone()),
            description: Some(s),
            object_id: None,
        });
    }
    if val.is_symbol() {
        let desc = v8::Local::<v8::Symbol>::try_from(val)
            .ok()
            .map(|sym| sym.description(scope))
            .filter(|d| d.is_string())
            .map(|d| format!("Symbol({})", d.to_rust_string_lossy(scope)))
            .unwrap_or_else(|| "Symbol()".to_string());
        let object_id =
            (!return_by_value).then(|| register_handle(scope, val, object_group, context_id));
        return Ok(RemoteObject {
            r#type: "symbol".to_string(),
            subtype: None,
            class_name: None,
            value: None,
            unserializable_value: None,
            description: Some(desc),
            object_id,
        });
    }
    if val.is_function() {
        let desc = {
            v8::tc_scope!(let tc, scope);
            val.to_string(tc)
                .map(|s| truncate_str(s.to_rust_string_lossy(tc), 256))
                .unwrap_or_else(|| "function () { [native code] }".to_string())
        };
        let object_id =
            (!return_by_value).then(|| register_handle(scope, val, object_group, context_id));
        return Ok(RemoteObject {
            r#type: "function".to_string(),
            subtype: None,
            class_name: Some("Function".to_string()),
            value: None,
            unserializable_value: None,
            description: Some(desc),
            object_id,
        });
    }

    if return_by_value {
        v8::tc_scope!(let tc, scope);
        match v8::json::stringify(tc, val) {
            Some(json_str) => {
                let raw = json_str.to_rust_string_lossy(tc);
                if raw == "undefined" {
                    return Ok(RemoteObject::undefined());
                }
                let parsed: Value = serde_json::from_str(&raw)
                    .map_err(|e| HostError::Engine(format!("failed to parse JSON result: {e}")))?;
                return Ok(RemoteObject {
                    r#type: "object".to_string(),
                    subtype: None,
                    class_name: None,
                    value: Some(parsed),
                    unserializable_value: None,
                    description: None,
                    object_id: None,
                });
            }
            None => {
                let msg = tc
                    .exception()
                    .and_then(|e| to_rust_string(tc, e))
                    .unwrap_or_else(|| "Object reference chain is too long".to_string());
                return Err(HostError::Engine(msg));
            }
        }
    }

    let obj = v8::Local::<v8::Object>::try_from(val)
        .map_err(|_| HostError::Engine("failed to coerce V8 object".into()))?;
    let subtype = detect_object_subtype(scope, val);
    let ctor = obj.get_constructor_name().to_rust_string_lossy(scope);
    let class_name = if ctor.is_empty() {
        "Object".to_string()
    } else {
        ctor
    };
    let description = describe_object(scope, obj, subtype);
    let object_id = register_handle(scope, val, object_group, context_id);
    Ok(RemoteObject {
        r#type: "object".to_string(),
        subtype: subtype.map(str::to_string),
        class_name: Some(class_name),
        value: None,
        unserializable_value: None,
        description: Some(description),
        object_id: Some(object_id),
    })
}

/// Build a CDP [`ExceptionDetails`] from an active exception value and optional
/// V8 [`v8::Message`].
pub(crate) fn build_exception_details(
    scope: &mut v8::PinScope,
    exc: v8::Local<v8::Value>,
    msg: Option<v8::Local<v8::Message>>,
    text: &str,
    context_id: i64,
) -> ExceptionDetails {
    let exception_id = with_cdp_state_mut(scope, |st| {
        let id = st.next_exception_id;
        st.next_exception_id = st.next_exception_id.wrapping_add(1).max(1);
        id
    });
    let line_number = msg
        .and_then(|m| m.get_line_number(scope))
        .map(|l| (l as i64).saturating_sub(1))
        .unwrap_or(0);
    let column_number = msg.map(|m| m.get_start_column() as i64).unwrap_or(0);
    let exc_obj = serialize_remote_object(scope, exc, false, None, context_id).ok();
    ExceptionDetails {
        exception_id,
        text: text.to_string(),
        line_number,
        column_number,
        exception: exc_obj,
        execution_context_id: Some(context_id),
    }
}
