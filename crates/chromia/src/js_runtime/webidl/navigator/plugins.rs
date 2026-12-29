//! Native V8 implementations of `PluginArray` (`457`), `Plugin` (`458`),
//! `MimeTypeArray` (`459`), and `MimeType` (`460`).
//!
//! Exposes the canonical Chrome PDF plugin & MIME sets live-sliced by
//! `StealthProfile.{plugins_count, mime_types_count}` (empty on `MobileIOS`)
//! with V8 indexed + non-masking named property interceptors and
//! `[Symbol.iterator]`.

use super::shared::{is_mobile_ios, with_profile};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_array_iterator, set_private, throw_type_error,
    to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_PLUGINS_CACHE_LEN: &str = "__bo_plugins_len__";
const PRIV_PLUGINS_ARR: &str = "__bo_plugins_arr__";
const PRIV_MIMES_CACHE_LEN: &str = "__bo_mimes_len__";
const PRIV_MIMES_ARR: &str = "__bo_mimes_arr__";
const PRIV_PLUGIN_MIMES: &str = "__bo_plugin_mimes__";
const PRIV_MIME_ENABLED_PLUGIN: &str = "__bo_mime_enabled_plugin__";

const PDF_DESC: &str = "Portable Document Format";
const PDF_FILE: &str = "internal-pdf-viewer";

const CANONICAL_PLUGINS: [&str; 5] = [
    "PDF Viewer",
    "Chrome PDF Viewer",
    "Chromium PDF Viewer",
    "Microsoft Edge PDF Viewer",
    "WebKit built-in PDF",
];

const CANONICAL_MIMES: [(&str, &str); 2] = [("application/pdf", "pdf"), ("text/pdf", "pdf")];

struct PluginArrayState;
struct MimeTypeArrayState;
struct PluginState {
    name: &'static str,
    description: &'static str,
    filename: &'static str,
}
struct MimeTypeState {
    mime_type: &'static str,
    suffixes: &'static str,
    description: &'static str,
}

fn live_plugins_count(scope: &v8::PinScope) -> u32 {
    if is_mobile_ios(scope) {
        return 0;
    }
    with_profile(scope, |opt| {
        opt.map(|p| p.plugins_count.min(CANONICAL_PLUGINS.len() as u32))
            .unwrap_or(CANONICAL_PLUGINS.len() as u32)
    })
}

fn live_mimes_count(scope: &v8::PinScope) -> u32 {
    if is_mobile_ios(scope) {
        return 0;
    }
    with_profile(scope, |opt| {
        opt.map(|p| p.mime_types_count.min(CANONICAL_MIMES.len() as u32))
            .unwrap_or(CANONICAL_MIMES.len() as u32)
    })
}

/// Ensure per-realm `Plugin` and `MimeType` caches match live profile counts,
/// cross-linking `mimeTypes[i].enabledPlugin === plugins[0]` and
/// `plugins[i][j] === mimeTypes[j]`.
fn ensure_caches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(v8::Local<'s, v8::Array>, v8::Local<'s, v8::Array>)> {
    let global = scope.get_current_context().global(scope);
    let p_count = live_plugins_count(scope);
    let m_count = live_mimes_count(scope);
    let cached_p =
        get_private(scope, global, PRIV_PLUGINS_CACHE_LEN).and_then(|v| v.uint32_value(scope));
    let cached_m =
        get_private(scope, global, PRIV_MIMES_CACHE_LEN).and_then(|v| v.uint32_value(scope));
    if cached_p == Some(p_count) && cached_m == Some(m_count) {
        if let (Some(pa), Some(ma)) = (
            get_private(scope, global, PRIV_PLUGINS_ARR)
                .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok()),
            get_private(scope, global, PRIV_MIMES_ARR)
                .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok()),
        ) {
            return Some((pa, ma));
        }
    }

    let plugins_arr = v8::Array::new(scope, p_count as i32);
    let mimes_arr = v8::Array::new(scope, m_count as i32);
    let mut first_plugin: Option<v8::Local<v8::Object>> = None;
    for (i, &name) in CANONICAL_PLUGINS.iter().take(p_count as usize).enumerate() {
        let Some(pl) = WebIdlStore::new_instance(
            scope,
            InterfaceId::Plugin,
            PluginState {
                name,
                description: PDF_DESC,
                filename: PDF_FILE,
            },
        ) else {
            continue;
        };
        set_private(scope, pl, PRIV_PLUGIN_MIMES, mimes_arr.into());
        if i == 0 {
            first_plugin = Some(pl);
        }
        plugins_arr.set_index(scope, i as u32, pl.into());
    }
    for (i, &(mime_type, suffixes)) in CANONICAL_MIMES.iter().take(m_count as usize).enumerate() {
        let Some(mt) = WebIdlStore::new_instance(
            scope,
            InterfaceId::MimeType,
            MimeTypeState {
                mime_type,
                suffixes,
                description: PDF_DESC,
            },
        ) else {
            continue;
        };
        if let Some(p0) = first_plugin {
            set_private(scope, mt, PRIV_MIME_ENABLED_PLUGIN, p0.into());
        }
        mimes_arr.set_index(scope, i as u32, mt.into());
    }

    let p_len_v = v8::Integer::new_from_unsigned(scope, p_count);
    let m_len_v = v8::Integer::new_from_unsigned(scope, m_count);
    set_private(scope, global, PRIV_PLUGINS_CACHE_LEN, p_len_v.into());
    set_private(scope, global, PRIV_MIMES_CACHE_LEN, m_len_v.into());
    set_private(scope, global, PRIV_PLUGINS_ARR, plugins_arr.into());
    set_private(scope, global, PRIV_MIMES_ARR, mimes_arr.into());
    Some((plugins_arr, mimes_arr))
}

pub(super) fn clear_plugin_mime_caches(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    for key in [
        PRIV_PLUGINS_CACHE_LEN,
        PRIV_MIMES_CACHE_LEN,
        PRIV_PLUGINS_ARR,
        PRIV_MIMES_ARR,
    ] {
        delete_private(scope, global, key);
    }
}

pub(super) fn new_plugin_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::PluginArray, PluginArrayState)
}

pub(super) fn new_mime_type_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::MimeTypeArray, MimeTypeArrayState)
}

fn array_to_vec<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    arr: v8::Local<'s, v8::Array>,
) -> Vec<v8::Local<'s, v8::Value>> {
    (0..arr.length())
        .filter_map(|i| arr.get_index(scope, i))
        .collect()
}

fn is_array_index(s: &str) -> bool {
    s.parse::<u32>()
        .ok()
        .is_some_and(|n| n != u32::MAX && n.to_string() == s)
}

fn find_plugin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    arr: v8::Local<'s, v8::Array>,
    target: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    for i in 0..arr.length() {
        let v = arr.get_index(scope, i)?;
        if WebIdlStore::with_state::<PluginState, _>(scope, v, InterfaceId::Plugin, |st| {
            st.name == target
        })
        .unwrap_or(false)
        {
            return Some(v);
        }
    }
    None
}

fn find_mime<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    arr: v8::Local<'s, v8::Array>,
    target: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    for i in 0..arr.length() {
        let v = arr.get_index(scope, i)?;
        if WebIdlStore::with_state::<MimeTypeState, _>(scope, v, InterfaceId::MimeType, |st| {
            st.mime_type == target
        })
        .unwrap_or(false)
        {
            return Some(v);
        }
    }
    None
}

fn plugin_mimes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    plugin: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    if let Some(v) = get_private(scope, plugin, PRIV_PLUGIN_MIMES) {
        if let Ok(arr) = v8::Local::<v8::Array>::try_from(v) {
            return Some(arr);
        }
    }
    ensure_caches(scope).map(|(_, m)| m)
}

fn item_from_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    iface: &str,
    arr: Option<v8::Local<'s, v8::Array>>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'item' on '{iface}': 1 argument required, but only 0 present."
            ),
        );
        return;
    }
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    if let Some(a) = arr {
        if idx < a.length() {
            if let Some(v) = a.get_index(scope, idx) {
                rv.set(v);
                return;
            }
        }
    }
    rv.set_null();
}

// --- PluginArray (457) ---

fn pa_len<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(live_plugins_count(s));
}
fn pa_item<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let arr = ensure_caches(s).map(|(p, _)| p);
    item_from_array(s, &a, "PluginArray", arr, rv);
}
fn pa_named<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if a.length() < 1 {
        throw_type_error(
            s,
            "Failed to execute 'namedItem' on 'PluginArray': 1 argument required.",
        );
        return;
    }
    let Some(name) = to_rust_string(s, a.get(0)) else {
        return;
    };
    if let Some((arr, _)) = ensure_caches(s) {
        if let Some(v) = find_plugin(s, arr, &name) {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}
fn pa_refresh<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}
fn pa_iter<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let items = ensure_caches(s)
        .map(|(a, _)| array_to_vec(s, a))
        .unwrap_or_default();
    if let Some(it) = make_array_iterator(s, &items) {
        rv.set(it);
    }
}

fn pa_idx_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    idx: u32,
    _a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    if let Some((arr, _)) = ensure_caches(s) {
        if idx < arr.length() {
            if let Some(v) = arr.get_index(s, idx) {
                rv.set(v);
                return v8::Intercepted::kYes;
            }
        }
    }
    v8::Intercepted::kNo
}
fn pa_idx_query<'s>(
    s: &mut v8::PinScope<'s, '_>,
    idx: u32,
    _a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    if idx < live_plugins_count(s) {
        rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}
fn pa_idx_enum<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let len = live_plugins_count(s);
    let out = v8::Array::new(s, len as i32);
    for i in 0..len {
        let v = v8::Integer::new_from_unsigned(s, i);
        out.set_index(s, i, v.into());
    }
    rv.set(out);
}
fn pa_named_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    prop: v8::Local<'s, v8::Name>,
    _a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let name = prop.to_rust_string_lossy(s);
    if !is_array_index(&name) {
        if let Some((arr, _)) = ensure_caches(s) {
            if let Some(v) = find_plugin(s, arr, &name) {
                rv.set(v);
                return v8::Intercepted::kYes;
            }
        }
    }
    v8::Intercepted::kNo
}
fn pa_named_query<'s>(
    s: &mut v8::PinScope<'s, '_>,
    prop: v8::Local<'s, v8::Name>,
    _a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let name = prop.to_rust_string_lossy(s);
    let len = live_plugins_count(s) as usize;
    if !is_array_index(&name) && CANONICAL_PLUGINS[..len].contains(&name.as_str()) {
        let attr = v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM;
        rv.set_int32(attr.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}
fn pa_named_enum<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let len = live_plugins_count(s) as usize;
    let out = v8::Array::new(s, len as i32);
    for (i, &name) in CANONICAL_PLUGINS.iter().take(len).enumerate() {
        if let Some(v) = v8_str(s, name) {
            out.set_index(s, i as u32, v.into());
        }
    }
    rv.set(out);
}

// --- Plugin (458), MimeTypeArray (459), MimeType (460) ---

fn pl_field<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    f: fn(&PluginState) -> &'static str,
) {
    let val = WebIdlStore::with_state::<PluginState, _>(s, a.this().into(), InterfaceId::Plugin, f)
        .unwrap_or("");
    if let Some(st) = v8_str(s, val) {
        rv.set(st.into());
    }
}
fn pl_name<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    pl_field(s, &a, rv, |st| st.name);
}
fn pl_file<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    pl_field(s, &a, rv, |st| st.filename);
}
fn pl_desc<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    pl_field(s, &a, rv, |st| st.description);
}
fn pl_len<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(
        plugin_mimes(s, a.this())
            .map(|arr| arr.length())
            .unwrap_or(0),
    );
}
fn pl_item<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let arr = plugin_mimes(s, a.this());
    item_from_array(s, &a, "Plugin", arr, rv);
}
fn pl_named<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if a.length() < 1 {
        throw_type_error(
            s,
            "Failed to execute 'namedItem' on 'Plugin': 1 argument required.",
        );
        return;
    }
    let Some(name) = to_rust_string(s, a.get(0)) else {
        return;
    };
    if let Some(arr) = plugin_mimes(s, a.this()) {
        if let Some(v) = find_mime(s, arr, &name) {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}
fn pl_iter<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let items = plugin_mimes(s, a.this())
        .map(|arr| array_to_vec(s, arr))
        .unwrap_or_default();
    if let Some(it) = make_array_iterator(s, &items) {
        rv.set(it);
    }
}

fn ma_len<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(live_mimes_count(s));
}
fn ma_item<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let arr = ensure_caches(s).map(|(_, m)| m);
    item_from_array(s, &a, "MimeTypeArray", arr, rv);
}
fn ma_named<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if a.length() < 1 {
        throw_type_error(
            s,
            "Failed to execute 'namedItem' on 'MimeTypeArray': 1 argument required.",
        );
        return;
    }
    let Some(name) = to_rust_string(s, a.get(0)) else {
        return;
    };
    if let Some((_, arr)) = ensure_caches(s) {
        if let Some(v) = find_mime(s, arr, &name) {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}
fn ma_iter<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let items = ensure_caches(s)
        .map(|(_, a)| array_to_vec(s, a))
        .unwrap_or_default();
    if let Some(it) = make_array_iterator(s, &items) {
        rv.set(it);
    }
}

fn holder_mimes<'s>(
    s: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    if WebIdlStore::is_instance(s, holder.into(), InterfaceId::Plugin) {
        plugin_mimes(s, holder)
    } else {
        ensure_caches(s).map(|(_, m)| m)
    }
}
fn m_idx_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    idx: u32,
    a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    if let Some(arr) = holder_mimes(s, a.holder()) {
        if idx < arr.length() {
            if let Some(v) = arr.get_index(s, idx) {
                rv.set(v);
                return v8::Intercepted::kYes;
            }
        }
    }
    v8::Intercepted::kNo
}
fn m_idx_query<'s>(
    s: &mut v8::PinScope<'s, '_>,
    idx: u32,
    a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let len = holder_mimes(s, a.holder())
        .map(|arr| arr.length())
        .unwrap_or(0);
    if idx < len {
        rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}
fn m_idx_enum<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let len = holder_mimes(s, a.holder())
        .map(|arr| arr.length())
        .unwrap_or(0);
    let out = v8::Array::new(s, len as i32);
    for i in 0..len {
        let v = v8::Integer::new_from_unsigned(s, i);
        out.set_index(s, i, v.into());
    }
    rv.set(out);
}
fn m_named_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    prop: v8::Local<'s, v8::Name>,
    a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let name = prop.to_rust_string_lossy(s);
    if !is_array_index(&name) {
        if let Some(arr) = holder_mimes(s, a.holder()) {
            if let Some(v) = find_mime(s, arr, &name) {
                rv.set(v);
                return v8::Intercepted::kYes;
            }
        }
    }
    v8::Intercepted::kNo
}
fn m_named_query<'s>(
    s: &mut v8::PinScope<'s, '_>,
    prop: v8::Local<'s, v8::Name>,
    _a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let name = prop.to_rust_string_lossy(s);
    let len = live_mimes_count(s) as usize;
    if !is_array_index(&name) && CANONICAL_MIMES[..len].iter().any(|(t, _)| *t == name) {
        let attr = v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM;
        rv.set_int32(attr.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}
fn m_named_enum<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let len = live_mimes_count(s) as usize;
    let out = v8::Array::new(s, len as i32);
    for (i, &(t, _)) in CANONICAL_MIMES.iter().take(len).enumerate() {
        if let Some(v) = v8_str(s, t) {
            out.set_index(s, i as u32, v.into());
        }
    }
    rv.set(out);
}

fn mt_field<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    f: fn(&MimeTypeState) -> &'static str,
) {
    let val =
        WebIdlStore::with_state::<MimeTypeState, _>(s, a.this().into(), InterfaceId::MimeType, f)
            .unwrap_or("");
    if let Some(st) = v8_str(s, val) {
        rv.set(st.into());
    }
}
fn mt_type<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mt_field(s, &a, rv, |st| st.mime_type);
}
fn mt_suffixes<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mt_field(s, &a, rv, |st| st.suffixes);
}
fn mt_desc<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mt_field(s, &a, rv, |st| st.description);
}
fn mt_enabled<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(s, a.this(), PRIV_MIME_ENABLED_PLUGIN) {
        if !v.is_undefined() {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}

pub(super) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    let sym_iter = v8::Symbol::get_iterator(scope);
    let pa_idx = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(pa_idx_get)
        .query(pa_idx_query)
        .enumerator(pa_idx_enum);
    let pa_named_cfg = v8::NamedPropertyHandlerConfiguration::new()
        .getter(pa_named_get)
        .query(pa_named_query)
        .enumerator(pa_named_enum)
        .flags(
            v8::PropertyHandlerFlags::NON_MASKING
                | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
        );
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::PluginArray)
        .getter("length", pa_len)
        .method("item", pa_item, 1)
        .method("namedItem", pa_named, 1)
        .method("refresh", pa_refresh, 0)
        .symbol_method(sym_iter, "values", pa_iter, 0)
        .indexed_property_handler(pa_idx)
        .named_property_handler(pa_named_cfg)
        .finish();

    let pl_idx = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(m_idx_get)
        .query(m_idx_query)
        .enumerator(m_idx_enum);
    let pl_named_cfg = v8::NamedPropertyHandlerConfiguration::new()
        .getter(m_named_get)
        .query(m_named_query)
        .enumerator(m_named_enum)
        .flags(
            v8::PropertyHandlerFlags::NON_MASKING
                | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
        );
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Plugin)
        .getter("name", pl_name)
        .getter("filename", pl_file)
        .getter("description", pl_desc)
        .getter("length", pl_len)
        .method("item", pl_item, 1)
        .method("namedItem", pl_named, 1)
        .symbol_method(sym_iter, "values", pl_iter, 0)
        .indexed_property_handler(pl_idx)
        .named_property_handler(pl_named_cfg)
        .finish();

    let ma_idx = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(m_idx_get)
        .query(m_idx_query)
        .enumerator(m_idx_enum);
    let ma_named_cfg = v8::NamedPropertyHandlerConfiguration::new()
        .getter(m_named_get)
        .query(m_named_query)
        .enumerator(m_named_enum)
        .flags(
            v8::PropertyHandlerFlags::NON_MASKING
                | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
        );
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MimeTypeArray)
        .getter("length", ma_len)
        .method("item", ma_item, 1)
        .method("namedItem", ma_named, 1)
        .symbol_method(sym_iter, "values", ma_iter, 0)
        .indexed_property_handler(ma_idx)
        .named_property_handler(ma_named_cfg)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MimeType)
        .getter("type", mt_type)
        .getter("suffixes", mt_suffixes)
        .getter("description", mt_desc)
        .getter("enabledPlugin", mt_enabled)
        .finish();
}
