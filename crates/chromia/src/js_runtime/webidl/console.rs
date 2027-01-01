//! Native V8 WHATWG Console API (`[Exposed=(Window,Worker)]`).
//!
//! Replaces `console_bootstrap.js` with genuine native V8 API functions
//! (`v8::Function::builder` + `ConstructorBehavior::Throw`) writing directly to
//! `DomState.console_output` in `OpState`.
//!
//! Anti-bot / V8-inspector safety (G9 / svebaa):
//! - NEVER invokes page-defined property getters (e.g. `Error.stack` trap) or
//!   prototype-chain `Proxy` traps (e.g. `Object.create(proxyWithOwnKeys)`).
//! - Inspects only non-proxy own data descriptors via
//!   `v8::Object::get_own_property_descriptor` and `get_constructor_name()`.
//! - Per-context `console` uses `v8::Function::builder` (zero per-realm
//!   `v8::FunctionTemplate` leaks) and stores count/timer/group state as pure
//!   POD in `WebIdlStore` (zero `v8::Global` GC roots).

use std::collections::HashMap;
use std::time::Instant;

use deno_core::{JsRuntime, v8};

use super::builder::{define_on_global, v8_str};
use super::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::internal_state::with_internal_state_mut;
use crate::js_runtime::state::{ConsoleLevel, ConsoleMessage, DomState};

const MAX_FORMAT_DEPTH: usize = 3;
const MAX_FORMAT_KEYS: usize = 48;
const MAX_FORMAT_CHARS: usize = 4096;

/// Pure-POD per-isolate console counters, timers, and group depth.
struct ConsoleCounters {
    counts: HashMap<String, u32>,
    timers: HashMap<String, Instant>,
    group_depth: usize,
}

impl ConsoleCounters {
    fn new() -> Self {
        Self {
            counts: HashMap::new(),
            timers: HashMap::new(),
            group_depth: 0,
        }
    }

    fn reset(&mut self) {
        self.counts.clear();
        self.timers.clear();
        self.group_depth = 0;
    }
}

/// Install native `globalThis.console` in the current context and register the
/// per-context hook so child iframe realms receive their own native `console`.
pub fn install(scope: &mut v8::PinScope) {
    install_console_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_console_in_context);
}

/// Clear transient per-page console counters, timers, and group depth on warm reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<ConsoleCounters>(scope) {
        rc.borrow_mut().reset();
    }
}

fn install_console_in_context(scope: &mut v8::PinScope) {
    // Match Chrome 148: `Object.getPrototypeOf(console)` is an empty namespace
    // prototype inheriting from `Object.prototype`.
    let proto = v8::Object::new(scope);
    let console_obj = v8::Object::new(scope);
    let _ = console_obj.set_prototype(scope, proto.into());

    if let Some(tag_val) = v8_str(scope, "console") {
        let sym_tag = v8::Symbol::get_to_string_tag(scope);
        let _ = console_obj.define_own_property(
            scope,
            sym_tag.into(),
            tag_val.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }

    define_console_method(scope, console_obj, "log", console_log_cb);
    define_console_method(scope, console_obj, "info", console_log_cb);
    define_console_method(scope, console_obj, "debug", console_log_cb);
    define_console_method(scope, console_obj, "warn", console_warn_cb);
    define_console_method(scope, console_obj, "error", console_error_cb);
    define_console_method(scope, console_obj, "trace", console_trace_cb);
    define_console_method(scope, console_obj, "assert", console_assert_cb);
    define_console_method(scope, console_obj, "count", console_count_cb);
    define_console_method(scope, console_obj, "countReset", console_count_reset_cb);
    define_console_method(scope, console_obj, "time", console_time_cb);
    define_console_method(scope, console_obj, "timeLog", console_time_log_cb);
    define_console_method(scope, console_obj, "timeEnd", console_time_end_cb);
    define_console_method(scope, console_obj, "group", console_group_cb);
    define_console_method(scope, console_obj, "groupCollapsed", console_group_cb);
    define_console_method(scope, console_obj, "groupEnd", console_group_end_cb);
    define_console_method(scope, console_obj, "clear", console_noop_cb);
    define_console_method(scope, console_obj, "dir", console_noop_cb);
    define_console_method(scope, console_obj, "dirxml", console_noop_cb);
    define_console_method(scope, console_obj, "table", console_noop_cb);
    define_console_method(scope, console_obj, "timeStamp", console_noop_cb);
    define_console_method(scope, console_obj, "profile", console_noop_cb);
    define_console_method(scope, console_obj, "profileEnd", console_noop_cb);

    define_on_global(scope, "console", console_obj.into());
}

fn define_console_method(
    scope: &mut v8::PinScope,
    console_obj: v8::Local<v8::Object>,
    name: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    if let Some(fn_obj) = v8::Function::builder(cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        && let Some(k) = v8_str(scope, name)
    {
        fn_obj.set_name(k);
        let _ = console_obj.define_own_property(
            scope,
            k.into(),
            fn_obj.into(),
            v8::PropertyAttribute::NONE,
        );
    }
}

fn push_console_message(scope: &v8::PinScope, level: ConsoleLevel, text: String) {
    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    if let Some(dom_state) = borrowed.try_borrow_mut::<DomState>() {
        dom_state.console_output.push(ConsoleMessage {
            level,
            args: vec![text],
        });
    }
}

/// Read an own **data** property on `obj` (or its non-proxy prototype chain)
/// WITHOUT invoking any accessor getter or `Proxy` trap.
fn safe_data_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key_name: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let key = v8_str(scope, key_name)?;
    let value_key = v8_str(scope, "value")?;
    let mut cur: v8::Local<v8::Value> = obj.into();
    for _ in 0..32 {
        if cur.is_null_or_undefined() || cur.is_proxy() {
            return None;
        }
        let Ok(cur_obj) = v8::Local::<v8::Object>::try_from(cur) else {
            return None;
        };
        v8::tc_scope!(let tc, scope);
        if let Some(desc_val) = cur_obj.get_own_property_descriptor(tc, key.into())
            && let Ok(desc_obj) = v8::Local::<v8::Object>::try_from(desc_val)
        {
            if desc_obj.has_own_property(tc, value_key.into()) == Some(true) {
                return desc_obj.get(tc, value_key.into());
            }
            // Found an accessor descriptor — stop immediately without calling getter.
            return None;
        }
        cur = cur_obj.get_prototype(tc)?;
    }
    None
}

/// Read an own **data** property directly on `obj` (no prototype walk, no getters).
fn safe_own_data_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    key: v8::Local<'s, v8::Name>,
) -> Option<v8::Local<'s, v8::Value>> {
    if obj.is_proxy() {
        return None;
    }
    let value_key = v8_str(scope, "value")?;
    v8::tc_scope!(let tc, scope);
    let desc_val = obj.get_own_property_descriptor(tc, key)?;
    let desc_obj = v8::Local::<v8::Object>::try_from(desc_val).ok()?;
    if desc_obj.has_own_property(tc, value_key.into()) == Some(true) {
        desc_obj.get(tc, value_key.into())
    } else {
        None
    }
}

/// Call a genuine native prototype getter on `iface`'s prototype with `obj` as
/// receiver (bypasses any user-planted own accessor on `obj`).
fn read_native_proto_getter_str(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    iface: InterfaceId,
    prop_name: &str,
) -> Option<String> {
    let proto = WebIdlStore::get_prototype(scope, iface)?;
    let key = v8_str(scope, prop_name)?;
    let get_key = v8_str(scope, "get")?;
    v8::tc_scope!(let tc, scope);
    let desc_val = proto.get_own_property_descriptor(tc, key.into())?;
    let desc_obj = v8::Local::<v8::Object>::try_from(desc_val).ok()?;
    let getter_val = desc_obj.get(tc, get_key.into())?;
    let getter = v8::Local::<v8::Function>::try_from(getter_val).ok()?;
    let res = getter.call(tc, obj.into(), &[])?;
    res.is_string().then(|| res.to_rust_string_lossy(tc))
}

fn format_primitive(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Option<String> {
    if val.is_undefined() {
        return Some("[undefined]".to_string());
    }
    if val.is_null() {
        return Some("[null]".to_string());
    }
    if val.is_boolean() {
        return Some(format!("[boolean] {}", val.boolean_value(scope)));
    }
    if val.is_number() {
        let n = val.number_value(scope).unwrap_or(f64::NAN);
        return Some(format!("[number] {n}"));
    }
    if val.is_string() {
        return Some(format!("[string] {}", val.to_rust_string_lossy(scope)));
    }
    if val.is_big_int() {
        v8::tc_scope!(let tc, scope);
        let s = val
            .to_string(tc)
            .map(|x| x.to_rust_string_lossy(tc))
            .unwrap_or_else(|| "0".to_string());
        return Some(format!("[bigint] {s}"));
    }
    if val.is_symbol() {
        v8::tc_scope!(let tc, scope);
        let desc = v8::Local::<v8::Symbol>::try_from(val)
            .ok()
            .map(|sym| sym.description(tc))
            .filter(|d| d.is_string())
            .map(|d| d.to_rust_string_lossy(tc))
            .unwrap_or_default();
        return Some(format!("[symbol] Symbol({desc})"));
    }
    if val.is_function() {
        let name = v8::Local::<v8::Function>::try_from(val)
            .ok()
            .map(|f| f.get_name(scope).to_rust_string_lossy(scope))
            .unwrap_or_default();
        return Some(format!("[function] {name}"));
    }
    None
}

fn format_json_safe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    depth: usize,
    seen: &mut Vec<v8::Local<'s, v8::Object>>,
) -> String {
    if val.is_undefined() {
        return "undefined".to_string();
    }
    if val.is_null() {
        return "null".to_string();
    }
    if val.is_boolean() {
        return val.boolean_value(scope).to_string();
    }
    if val.is_number() {
        let n = val.number_value(scope).unwrap_or(f64::NAN);
        return if n.is_finite() {
            format!("{n}")
        } else {
            "null".to_string()
        };
    }
    if val.is_string() {
        let s = val.to_rust_string_lossy(scope);
        return serde_json::to_string(&s).unwrap_or_else(|_| "\"\"".to_string());
    }
    if val.is_proxy() {
        return "\"[Proxy]\"".to_string();
    }
    if val.is_function() {
        return "\"[Function]\"".to_string();
    }
    if val.is_symbol() || val.is_big_int() {
        return format_primitive(scope, val)
            .and_then(|s| serde_json::to_string(&s).ok())
            .unwrap_or_else(|| "\"\"".to_string());
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return "null".to_string();
    };
    if depth >= MAX_FORMAT_DEPTH || seen.contains(&obj) {
        return "\"[Circular]\"".to_string();
    }
    seen.push(obj);

    let out = if obj.is_array() {
        let len = v8::Local::<v8::Array>::try_from(val)
            .map(|a| a.length() as usize)
            .unwrap_or(0)
            .min(MAX_FORMAT_KEYS);
        let mut parts = Vec::with_capacity(len);
        for i in 0..len {
            if let Some(k) = v8_str(scope, &i.to_string()) {
                if let Some(el) = safe_own_data_prop(scope, obj, k.into()) {
                    parts.push(format_json_safe(scope, el, depth + 1, seen));
                } else {
                    parts.push("null".to_string());
                }
            }
        }
        format!("[{}]", parts.join(","))
    } else {
        v8::tc_scope!(let tc, scope);
        let args = v8::GetPropertyNamesArgsBuilder::new()
            .property_filter(v8::PropertyFilter::ONLY_ENUMERABLE | v8::PropertyFilter::SKIP_SYMBOLS)
            .build();
        let mut parts = Vec::new();
        if let Some(keys) = obj.get_own_property_names(tc, args) {
            let count = (keys.length() as usize).min(MAX_FORMAT_KEYS);
            for i in 0..count {
                let Some(kval) = keys.get_index(tc, i as u32) else {
                    continue;
                };
                let Ok(kname) = v8::Local::<v8::Name>::try_from(kval) else {
                    continue;
                };
                if let Some(prop_val) = safe_own_data_prop(tc, obj, kname)
                    && !prop_val.is_undefined()
                    && !prop_val.is_function()
                {
                    let kstr = kval.to_rust_string_lossy(tc);
                    let kjson = serde_json::to_string(&kstr).unwrap_or_default();
                    let vjson = format_json_safe(tc, prop_val, depth + 1, seen);
                    parts.push(format!("{kjson}:{vjson}"));
                }
            }
        }
        format!("{{{}}}", parts.join(","))
    };

    seen.pop();
    out
}

fn format_arg<'s>(scope: &mut v8::PinScope<'s, '_>, val: v8::Local<'s, v8::Value>) -> String {
    if let Some(prim) = format_primitive(scope, val) {
        return prim;
    }
    if val.is_proxy() {
        return "[Proxy]".to_string();
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return "[object]".to_string();
    };
    let ctor_name = obj.get_constructor_name().to_rust_string_lossy(scope);
    let ctor = if ctor_name.is_empty() {
        "Object"
    } else {
        &ctor_name
    };

    if val.is_native_error() {
        let nm = safe_data_prop(scope, obj, "name")
            .filter(|v| v.is_string())
            .map(|v| v.to_rust_string_lossy(scope))
            .unwrap_or_else(|| ctor.to_string());
        let msg = safe_data_prop(scope, obj, "message")
            .filter(|v| v.is_string())
            .map(|v| v.to_rust_string_lossy(scope))
            .unwrap_or_default();
        let stk = safe_data_prop(scope, obj, "stack")
            .filter(|v| v.is_string())
            .map(|v| v.to_rust_string_lossy(scope));
        return match stk {
            Some(s) => format!("[Error:{ctor}] {nm}: {msg}\n{s}"),
            None => format!("[Error:{ctor}] {nm}: {msg}"),
        };
    }

    if WebIdlStore::is_instance(scope, val, InterfaceId::DomException) {
        let nm = read_native_proto_getter_str(scope, obj, InterfaceId::DomException, "name")
            .unwrap_or_else(|| "DOMException".to_string());
        let msg = read_native_proto_getter_str(scope, obj, InterfaceId::DomException, "message")
            .unwrap_or_default();
        return format!("[DOMException] {nm}: {msg}");
    }

    let mut seen = Vec::new();
    let mut rendered = format!(
        "[Object:{ctor}] {}",
        format_json_safe(scope, val, 0, &mut seen)
    );
    if rendered.len() > MAX_FORMAT_CHARS {
        let mut end = MAX_FORMAT_CHARS;
        while end > 0 && !rendered.is_char_boundary(end) {
            end -= 1;
        }
        rendered.truncate(end);
        rendered.push_str("...");
    }
    rendered
}

fn format_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    start: i32,
) -> String {
    let len = args.length();
    if start >= len {
        return String::new();
    }
    let mut parts = Vec::with_capacity((len - start) as usize);
    for i in start..len {
        parts.push(format_arg(scope, args.get(i)));
    }
    parts.join(" ")
}

fn read_label(scope: &mut v8::PinScope, args: &v8::FunctionCallbackArguments, idx: i32) -> String {
    if args.length() <= idx || args.get(idx).is_undefined() {
        return "default".to_string();
    }
    v8::tc_scope!(let tc, scope);
    args.get(idx)
        .to_string(tc)
        .map(|s| s.to_rust_string_lossy(tc))
        .unwrap_or_else(|| "default".to_string())
}

fn console_log_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let msg = format_args(scope, &args, 0);
    push_console_message(scope, ConsoleLevel::Log, msg);
}

fn console_warn_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let msg = format_args(scope, &args, 0);
    push_console_message(scope, ConsoleLevel::Warn, msg);
}

fn console_error_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if (0..args.length()).any(|i| args.get(i).is_native_error()) {
        with_internal_state_mut(scope, |state| state.has_failed = true);
    }
    let msg = format_args(scope, &args, 0);
    push_console_message(scope, ConsoleLevel::Error, msg);
}

fn console_trace_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let body = format_args(scope, &args, 0);
    let msg = if body.is_empty() {
        "Trace".to_string()
    } else {
        format!("Trace: {body}")
    };
    push_console_message(scope, ConsoleLevel::Log, msg);
}

fn console_assert_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let cond = args.length() >= 1 && args.get(0).boolean_value(scope);
    if !cond {
        let rest = format_args(scope, &args, 1);
        let msg = if rest.is_empty() {
            "Assertion failed".to_string()
        } else {
            format!("Assertion failed: {rest}")
        };
        push_console_message(scope, ConsoleLevel::Error, msg);
    }
}

fn console_count_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let label = read_label(scope, &args, 0);
    let count = if let Some(rc) = WebIdlStore::clone_module_rc(scope, ConsoleCounters::new) {
        let mut st = rc.borrow_mut();
        let entry = st.counts.entry(label.clone()).or_insert(0);
        *entry = entry.saturating_add(1);
        *entry
    } else {
        1
    };
    push_console_message(scope, ConsoleLevel::Log, format!("{label}: {count}"));
}

fn console_count_reset_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let label = read_label(scope, &args, 0);
    let existed = if let Some(rc) = WebIdlStore::clone_module_rc(scope, ConsoleCounters::new) {
        rc.borrow_mut().counts.remove(&label).is_some()
    } else {
        false
    };
    if !existed {
        push_console_message(
            scope,
            ConsoleLevel::Warn,
            format!("Count for '{label}' does not exist"),
        );
    }
}

fn console_time_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let label = read_label(scope, &args, 0);
    let already_exists = if let Some(rc) = WebIdlStore::clone_module_rc(scope, ConsoleCounters::new)
    {
        let mut st = rc.borrow_mut();
        if st.timers.contains_key(&label) {
            true
        } else {
            st.timers.insert(label.clone(), Instant::now());
            false
        }
    } else {
        false
    };
    if already_exists {
        push_console_message(
            scope,
            ConsoleLevel::Warn,
            format!("Timer '{label}' already exists"),
        );
    }
}

fn console_time_log_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let label = read_label(scope, &args, 0);
    let elapsed = WebIdlStore::clone_module_rc(scope, ConsoleCounters::new).and_then(|rc| {
        rc.borrow()
            .timers
            .get(&label)
            .map(|t| t.elapsed().as_secs_f64() * 1000.0)
    });
    match elapsed {
        Some(ms) => {
            let rest = format_args(scope, &args, 1);
            let msg = if rest.is_empty() {
                format!("{label}: {ms:.3} ms")
            } else {
                format!("{label}: {ms:.3} ms {rest}")
            };
            push_console_message(scope, ConsoleLevel::Log, msg);
        }
        None => push_console_message(
            scope,
            ConsoleLevel::Warn,
            format!("Timer '{label}' does not exist"),
        ),
    }
}

fn console_time_end_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let label = read_label(scope, &args, 0);
    let elapsed = WebIdlStore::clone_module_rc(scope, ConsoleCounters::new).and_then(|rc| {
        rc.borrow_mut()
            .timers
            .remove(&label)
            .map(|t| t.elapsed().as_secs_f64() * 1000.0)
    });
    match elapsed {
        Some(ms) => {
            push_console_message(scope, ConsoleLevel::Log, format!("{label}: {ms:.3} ms"));
        }
        None => push_console_message(
            scope,
            ConsoleLevel::Warn,
            format!("Timer '{label}' does not exist"),
        ),
    }
}

fn console_group_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, ConsoleCounters::new) {
        let mut st = rc.borrow_mut();
        st.group_depth = st.group_depth.saturating_add(1);
    }
    if args.length() > 0 {
        let msg = format_args(scope, &args, 0);
        push_console_message(scope, ConsoleLevel::Log, msg);
    }
}

fn console_group_end_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    // Deliberately does NOT inspect any arguments (svebaa G9 parity).
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, ConsoleCounters::new) {
        let mut st = rc.borrow_mut();
        st.group_depth = st.group_depth.saturating_sub(1);
    }
}

fn console_noop_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    // Deliberately does NOT inspect arguments (svebaa G9 parity).
}
