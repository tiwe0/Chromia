//! Native V8 W3C CSSOM & CSSOM View interfaces (Wave 3A, `[Exposed=Window]` only):
//! - `CSSStyleDeclaration` (mutable inline / read-only computed / rule-backed)
//! - `StyleSheet`, `CSSStyleSheet`, `StyleSheetList`
//! - `CSSRule`, `CSSStyleRule`, `CSSRuleList`
//! - `MediaQueryList`, `MediaQueryListEvent`
//! - Native `window.getComputedStyle` & `window.matchMedia`
//!
//! Architecture & safety invariants:
//! - Window-only: skipped completely when `is_worker == true`.
//! - Zero `v8::Global` GC-cycle roots: all object links and per-context caches
//!   live in `v8::Private` slots (with a JS `WeakMap` for computed styles).
//! - Zero per-call / per-child-realm `v8::FunctionTemplate` leaks: per-context
//!   window globals and MediaList helpers use GC-collectable `v8::Function::builder`.

mod css_props;
mod media_list;
pub(crate) mod media_query;
mod rules;
mod style_decl;
mod style_engine;
mod stylesheet_list;
mod stylesheets;

/// Construct a native mutable inline `CSSStyleDeclaration` bound to `node_id`.
pub(crate) fn new_inline_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node_id: i32,
) -> Option<v8::Local<'s, v8::Object>> {
    style_decl::new_inline_style(scope, node_id)
}

/// Apply `[PutForwards=cssText]` assignment to an element's `CSSStyleDeclaration`.
pub(crate) fn set_style_css_text(
    scope: &mut v8::PinScope,
    style_obj: v8::Local<v8::Object>,
    raw_val: v8::Local<v8::Value>,
) {
    style_decl::set_style_css_text(scope, style_obj, raw_val);
}

/// Return (or lazily create and cache `[SameObject]`) `doc.styleSheets` scoped
/// to `doc_id` (using main `document.styleSheets` for `NodeId::DOCUMENT`, or a
/// per-document `StyleSheetList` cached on `doc_obj` for iframe/detached docs).
pub(crate) fn get_or_create_document_stylesheets_for_doc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    doc_obj: v8::Local<'s, v8::Object>,
    doc_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    stylesheet_list::get_or_create_document_stylesheets_for_doc(scope, doc_obj, doc_id)
}

use crate::js_runtime::webidl::builder::{
    define_on_global, delete_private, get_private, get_prop, set_private, throw_type_error,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const HOOK_CSSOM_FACTORIES: &str = "__bo_cssom_factories";
const HOOK_BIND_CSSOM_FACTORIES: &str = "__bo_bind_cssom_factories";
const PRIV_COMP_STYLE_CACHE: &str = "__bo_comp_style_cache__";

/// Query `globalThis._browser_oxide._getNodeId(obj)` (falling back to
/// `__browser_oxide._getNodeId` pre-cleanup) to obtain a DOM element's arena
/// `NodeId` (`>= 0`).
fn try_dom_node_id(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> Option<i32> {
    if let Some(id) = crate::js_runtime::webidl::dom::try_node_id_i32(scope, obj.into()) {
        return Some(id);
    }
    let global = scope.get_current_context().global(scope);
    let mut found: Option<(v8::Local<v8::Object>, v8::Local<v8::Function>)> = None;
    for key in ["_browser_oxide", "__browser_oxide"] {
        if let Some(bo_val) = get_prop(scope, global, key) {
            if let Ok(bo) = v8::Local::<v8::Object>::try_from(bo_val) {
                if let Some(fn_val) = get_prop(scope, bo, "_getNodeId") {
                    if let Ok(f) = v8::Local::<v8::Function>::try_from(fn_val) {
                        found = Some((bo, f));
                        break;
                    }
                }
            }
        }
    }
    let (bo, f) = found?;
    v8::tc_scope!(let tc, scope);
    let res = f.call(tc, bo.into(), &[obj.into()])?;
    let id = res.int32_value(tc)?;
    if id >= 0 {
        Some(id)
    } else {
        None
    }
}

fn is_dom_element(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> bool {
    if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::Element) {
        return true;
    }
    let global = scope.get_current_context().global(scope);
    if let Some(ctor_val) = get_prop(scope, global, "Element") {
        if let Ok(ctor_obj) = v8::Local::<v8::Object>::try_from(ctor_val) {
            return obj.instance_of(scope, ctor_obj).unwrap_or(false);
        }
    }
    // Minimal non-DOM runtime without Element template or globalThis.Element: accept any object.
    WebIdlStore::get_template(scope, InterfaceId::Element).is_none()
}

/// Lazily allocate a JS `WeakMap` stored in `PRIV_COMP_STYLE_CACHE` on
/// `globalThis` so detached DOM elements collect cleanly while repeat
/// `getComputedStyle(el)` calls stay O(1) and clear on `reset_for_reuse`.
fn get_or_create_comp_style_weakmap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_COMP_STYLE_CACHE) {
        if let Ok(wm) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(wm);
        }
    }
    let wm_ctor_val = get_prop(scope, global, "WeakMap")?;
    let wm_ctor = v8::Local::<v8::Function>::try_from(wm_ctor_val).ok()?;
    let wm = wm_ctor.new_instance(scope, &[])?;
    set_private(scope, global, PRIV_COMP_STYLE_CACHE, wm.into());
    Some(wm)
}

fn weakmap_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wm: v8::Local<v8::Object>,
    key: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let get_fn =
        get_prop(scope, wm, "get").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let val = get_fn.call(scope, wm.into(), &[key.into()])?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

fn weakmap_set(
    scope: &mut v8::PinScope,
    wm: v8::Local<v8::Object>,
    key: v8::Local<v8::Object>,
    val: v8::Local<v8::Object>,
) {
    if let Some(set_fn) =
        get_prop(scope, wm, "set").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        let _ = set_fn.call(scope, wm.into(), &[key.into(), val.into()]);
    }
}

/// Native `window.getComputedStyle(elt, pseudoElt?)` callback (length 1).
fn get_computed_style_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getComputedStyle' on 'Window': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(elt) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'.",
        );
        return;
    };
    if !is_dom_element(scope, elt) {
        throw_type_error(
            scope,
            "Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'.",
        );
        return;
    }

    let has_pseudo = if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null()
    {
        let Some(ps) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        !ps.trim().is_empty()
    } else {
        false
    };

    if !has_pseudo {
        if let Some(wm) = get_or_create_comp_style_weakmap(scope) {
            if let Some(cached) = weakmap_get(scope, wm, elt) {
                rv.set(cached.into());
                return;
            }
            let node_id = try_dom_node_id(scope, elt).unwrap_or(-1);
            if let Some(style_obj) = style_decl::new_computed_style(scope, node_id) {
                weakmap_set(scope, wm, elt, style_obj);
                rv.set(style_obj.into());
            }
            return;
        }
    }

    let node_id = try_dom_node_id(scope, elt).unwrap_or(-1);
    if let Some(style_obj) = style_decl::new_computed_style(scope, node_id) {
        rv.set(style_obj.into());
    }
}

fn define_window_method(
    scope: &mut v8::PinScope,
    name: &str,
    length: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(func) = v8::Function::builder(cb)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(n) = v8_str(scope, name) {
        func.set_name(n);
        let global = scope.get_current_context().global(scope);
        // Chrome 148: `window.getComputedStyle` & `window.matchMedia` are
        // `{ writable: true, enumerable: true, configurable: true }`.
        let _ =
            global.define_own_property(scope, n.into(), func.into(), v8::PropertyAttribute::NONE);
    }
}

fn install_window_cssom_methods(scope: &mut v8::PinScope) {
    define_window_method(scope, "getComputedStyle", 1, get_computed_style_cb);
    define_window_method(scope, "matchMedia", 1, media_query::match_media_cb);
}

// ---------------------------------------------------------------------------
// Transient zero-leak factory handoff for `dom_bootstrap.js`
// ---------------------------------------------------------------------------

fn factory_create_inline_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let node_id = args.get(0).int32_value(scope).unwrap_or(-1);
    if let Some(style_obj) = style_decl::new_inline_style(scope, node_id) {
        rv.set(style_obj.into());
    }
}

fn factory_create_stylesheet_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(list) = stylesheet_list::get_or_create_document_stylesheets(scope) {
        rv.set(list.into());
    }
}

/// Bind `{ createInlineStyle(nodeId), createStyleSheetList() }` into
/// `dom_bootstrap.js` supporting BOTH snapshot-restore and non-snapshot modes
/// with zero global leaks (main window only, never registered in child realms).
fn bind_cssom_factories(scope: &mut v8::PinScope) {
    let factories = v8::Object::new(scope);
    if let (Some(k), Some(f)) = (
        v8_str(scope, "createInlineStyle"),
        v8::Function::builder(factory_create_inline_style)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = factories.set(scope, k.into(), f.into());
    }
    if let (Some(k), Some(f)) = (
        v8_str(scope, "createStyleSheetList"),
        v8::Function::builder(factory_create_stylesheet_list)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = factories.set(scope, k.into(), f.into());
    }

    let global = scope.get_current_context().global(scope);
    if let Some(binder_val) = get_prop(scope, global, HOOK_BIND_CSSOM_FACTORIES) {
        if let Ok(binder_fn) = v8::Local::<v8::Function>::try_from(binder_val) {
            v8::tc_scope!(let tc, scope);
            let _ = binder_fn.call(tc, global.into(), &[factories.into()]);
            if let Some(bk) = v8_str(tc, HOOK_BIND_CSSOM_FACTORIES) {
                let _ = global.delete(tc, bk.into());
            }
            return;
        }
    }
    define_on_global(scope, HOOK_CSSOM_FACTORIES, factories.into());
}

/// Install all 9 Wave 3A CSSOM interfaces and `getComputedStyle`/`matchMedia`
/// on the isolate and current context.
///
/// No-op when `is_worker == true` (all CSSOM interfaces are Window-only).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    style_decl::install(scope);
    rules::install(scope);
    stylesheets::install(scope);
    stylesheet_list::install(scope);
    media_query::install(scope);

    install_window_cssom_methods(scope);
    WebIdlStore::register_context_hook(scope, install_window_cssom_methods);
    bind_cssom_factories(scope);
}

/// Clear per-context computed-style cache and cached `document.styleSheets`,
/// and restore `window.getComputedStyle` / `window.matchMedia` in case page JS
/// shadowed or deleted them on warm page reuse (`Page::reset_for_reuse`).
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_COMP_STYLE_CACHE);
    stylesheet_list::reset_document_stylesheets(scope);
    install_window_cssom_methods(scope);
}
