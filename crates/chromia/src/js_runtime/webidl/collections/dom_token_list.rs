//! Native V8 implementation of WHATWG DOM §7.1 `DOMTokenList`.
//!
//! Backed live by `DomState.dom` via `JsRuntime::op_state_from(scope)` so reads
//! and mutations stay synchronously aligned with `element.getAttribute('class')`
//! and `element.className`, with zero `v8::Global` GC-cycle roots and zero
//! `RefCell` borrows held across V8/JS execution.

use crate::dom::NodeId;
use crate::dom::node::{Attribute, QualName};
use crate::js_runtime::state::{DomState, root_document_id};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::cssom::layout_invalidation::style_attr_affects_layout;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{JsRuntime, v8};

/// Pure-POD Rust backing state for a native `DOMTokenList` instance.
#[derive(Debug, Clone)]
struct DomTokenListState {
    node_id: u32,
    attr_name: String,
}

/// WHATWG Infra §1.4 ASCII whitespace (U+0009, U+000A, U+000C, U+000D, U+0020).
#[inline]
fn is_ascii_whitespace(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ')
}

/// WHATWG Infra §5.1.1 ordered set parser on ASCII whitespace.
fn parse_ordered_set(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for part in raw.split(is_ascii_whitespace) {
        if !part.is_empty() && !tokens.iter().any(|t: &String| t == part) {
            tokens.push(part.to_string());
        }
    }
    tokens
}

/// Validate a token per WHATWG DOM §7.1 (`SyntaxError` if empty,
/// `InvalidCharacterError` if it contains ASCII whitespace).
fn validate_token(scope: &mut v8::PinScope, token: &str, method: &str) -> bool {
    if token.is_empty() {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute '{method}' on 'DOMTokenList': \
                 The token provided must not be empty."
            ),
            "SyntaxError",
        );
        return false;
    }
    if token.chars().any(is_ascii_whitespace) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute '{method}' on 'DOMTokenList': \
                 The token provided ('{token}') contains HTML space characters, \
                 which are not valid in tokens."
            ),
            "InvalidCharacterError",
        );
        return false;
    }
    true
}

fn state_of(scope: &v8::PinScope, obj: v8::Local<v8::Object>) -> Option<DomTokenListState> {
    WebIdlStore::with_state::<DomTokenListState, _>(
        scope,
        obj.into(),
        InterfaceId::DomTokenList,
        Clone::clone,
    )
}

/// Read the raw attribute value from `DomState`, returning `None` if either
/// the element or the attribute does not exist.
fn read_raw_attr(scope: &v8::PinScope, st: &DomTokenListState) -> Option<String> {
    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    let dom = borrowed.try_borrow::<DomState>()?;
    let elem = dom.dom.get(NodeId::from_raw(st.node_id))?.as_element()?;
    elem.attrs
        .iter()
        .find(|a| a.name.local.eq_ignore_ascii_case(&st.attr_name))
        .map(|a| a.value.clone())
}

/// Write `value` to the element's associated attribute in `DomState` and mark
/// layout dirty ONLY when the attribute actually changed on a connected element
/// and can affect layout (skipping no-op `classList` ops and disconnected nodes).
fn write_raw_attr(scope: &v8::PinScope, st: &DomTokenListState, value: String) {
    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    let Some(dom) = borrowed.try_borrow_mut::<DomState>() else {
        return;
    };
    let nid = NodeId::from_raw(st.node_id);
    let mut old_val: Option<String> = None;
    let mut attr_changed = false;
    if let Some(node) = dom.dom.get_mut(nid)
        && let Some(elem) = node.as_element_mut()
    {
        if let Some(attr) = elem
            .attrs
            .iter_mut()
            .find(|a| a.name.local.eq_ignore_ascii_case(&st.attr_name))
        {
            if attr.value == value {
                return;
            }
            old_val = Some(std::mem::replace(&mut attr.value, value.clone()));
            attr_changed = true;
        } else {
            elem.attrs.push(Attribute {
                name: QualName::new(&st.attr_name),
                value: value.clone(),
            });
            attr_changed = true;
        }
    }
    if !attr_changed {
        return;
    }
    let Some(root_doc) = root_document_id(&dom.dom, nid) else {
        return;
    };
    let attr_lower = st.attr_name.to_ascii_lowercase();
    let dirty = if attr_lower == "class" {
        let old_tokens = old_val
            .as_deref()
            .map(parse_ordered_set)
            .unwrap_or_default();
        let new_tokens = parse_ordered_set(&value);
        old_tokens != new_tokens || dom.attr_affects_layout(root_doc, "class")
    } else if attr_lower == "style" {
        style_attr_affects_layout(old_val.as_deref(), Some(value.as_str()))
            || dom.attr_affects_layout(root_doc, "style")
    } else {
        dom.attr_affects_layout(root_doc, &attr_lower)
    };
    if dirty {
        dom.layout_engine.mark_node_style_dirty(nid);
    }
}

/// Chrome 148 / WHATWG HTML supported token sets for `DOMTokenList.supports()`.
const LINK_REL_SUPPORTED_TOKENS: &[&str] = &[
    "alternate",
    "apple-touch-icon",
    "apple-touch-icon-precomposed",
    "canonical",
    "compression-dictionary",
    "dns-prefetch",
    "icon",
    "manifest",
    "modulepreload",
    "next",
    "preconnect",
    "prefetch",
    "preload",
    "prerender",
    "stylesheet",
];

const ANCHOR_REL_SUPPORTED_TOKENS: &[&str] = &["noopener", "noreferrer", "opener"];

const IFRAME_SANDBOX_SUPPORTED_TOKENS: &[&str] = &[
    "allow-downloads",
    "allow-forms",
    "allow-modals",
    "allow-orientation-lock",
    "allow-pointer-lock",
    "allow-popups",
    "allow-popups-to-escape-sandbox",
    "allow-presentation",
    "allow-same-origin",
    "allow-same-site-none-cookies",
    "allow-scripts",
    "allow-storage-access-by-user-activation",
    "allow-top-navigation",
    "allow-top-navigation-by-user-activation",
];

const BLOCKING_SUPPORTED_TOKENS: &[&str] = &["render"];

const CONTROLS_LIST_SUPPORTED_TOKENS: &[&str] = &[
    "nodownload",
    "nofullscreen",
    "noplaybackrate",
    "noremoteplayback",
];

/// Return the WHATWG/Chrome 148 supported token set for `(tag_lower, attr)`,
/// or `None` when the token list has no defined supported tokens (e.g. `classList`).
fn supported_tokens_for(tag_lower: &str, attr_name: &str) -> Option<&'static [&'static str]> {
    if attr_name.eq_ignore_ascii_case("rel") {
        match tag_lower {
            "link" => Some(LINK_REL_SUPPORTED_TOKENS),
            "a" | "area" | "form" => Some(ANCHOR_REL_SUPPORTED_TOKENS),
            _ => None,
        }
    } else if attr_name.eq_ignore_ascii_case("sandbox") && tag_lower == "iframe" {
        Some(IFRAME_SANDBOX_SUPPORTED_TOKENS)
    } else if attr_name.eq_ignore_ascii_case("blocking")
        && matches!(tag_lower, "link" | "script" | "style")
    {
        Some(BLOCKING_SUPPORTED_TOKENS)
    } else if attr_name.eq_ignore_ascii_case("controlslist")
        && matches!(tag_lower, "audio" | "video")
    {
        Some(CONTROLS_LIST_SUPPORTED_TOKENS)
    } else {
        None
    }
}

fn read_element_tag_name(scope: &v8::PinScope, st: &DomTokenListState) -> Option<String> {
    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    let dom = borrowed.try_borrow::<DomState>()?;
    let elem = dom.dom.get(NodeId::from_raw(st.node_id))?.as_element()?;
    Some(elem.name.local.to_ascii_lowercase())
}

fn read_tokens(scope: &v8::PinScope, st: &DomTokenListState) -> Vec<String> {
    match read_raw_attr(scope, st) {
        Some(raw) => parse_ordered_set(&raw),
        None => Vec::new(),
    }
}

/// Construct a native `DOMTokenList` backed live by `(node_id, attr_name)` in
/// `DomState`.
pub fn new_dom_token_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node_id: u32,
    attr_name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = DomTokenListState {
        node_id,
        attr_name: attr_name.to_string(),
    };
    WebIdlStore::new_instance(scope, InterfaceId::DomTokenList, state)
}

// ---------------------------------------------------------------------------
// DOMTokenList.prototype accessors & methods
// ---------------------------------------------------------------------------

fn dtl_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(st) = state_of(scope, args.this()) else {
        return;
    };
    let len = read_tokens(scope, &st).len() as u32;
    rv.set_uint32(len);
}

fn dtl_get_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(st) = state_of(scope, args.this()) else {
        return;
    };
    let raw = read_raw_attr(scope, &st).unwrap_or_default();
    if let Some(s) = v8_str(scope, &raw) {
        rv.set(s.into());
    }
}

fn dtl_set_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to set the 'value' property on 'DOMTokenList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(st) = state_of(scope, args.this()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    write_raw_attr(scope, &st, val);
}

fn dtl_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'DOMTokenList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(st) = state_of(scope, args.this()) else {
        return;
    };
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    let tokens = read_tokens(scope, &st);
    match tokens.get(idx as usize) {
        Some(tok) => {
            if let Some(s) = v8_str(scope, tok) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

fn dtl_contains<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'contains' on 'DOMTokenList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(st) = state_of(scope, args.this()) else {
        return;
    };
    let Some(tok) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let present = read_tokens(scope, &st).iter().any(|t| t == &tok);
    rv.set_bool(present);
}

fn dtl_add<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(st) = state_of(scope, args.this()) else {
        return;
    };
    let mut incoming = Vec::with_capacity(args.length() as usize);
    for i in 0..args.length() {
        let Some(tok) = to_rust_string(scope, args.get(i)) else {
            return;
        };
        if !validate_token(scope, &tok, "add") {
            return;
        }
        incoming.push(tok);
    }
    let mut tokens = read_tokens(scope, &st);
    for tok in incoming {
        if !tokens.iter().any(|t| t == &tok) {
            tokens.push(tok);
        }
    }
    // Matches Chrome: `add()` (even with 0 args) runs the attribute update
    // step so an absent attribute becomes `""`.
    write_raw_attr(scope, &st, tokens.join(" "));
}

fn dtl_remove<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(st) = state_of(scope, args.this()) else {
        return;
    };
    let mut to_remove = Vec::with_capacity(args.length() as usize);
    for i in 0..args.length() {
        let Some(tok) = to_rust_string(scope, args.get(i)) else {
            return;
        };
        if !validate_token(scope, &tok, "remove") {
            return;
        }
        to_remove.push(tok);
    }
    let Some(raw) = read_raw_attr(scope, &st) else {
        // Matches Chrome & WHATWG §7.1: removing from an absent attribute with
        // an empty token set must not create an empty attribute.
        return;
    };
    let mut tokens = parse_ordered_set(&raw);
    tokens.retain(|t| !to_remove.iter().any(|r| r == t));
    write_raw_attr(scope, &st, tokens.join(" "));
}

fn dtl_toggle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'toggle' on 'DOMTokenList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(st) = state_of(scope, args.this()) else {
        return;
    };
    let Some(tok) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if !validate_token(scope, &tok, "toggle") {
        return;
    }
    let force = if args.length() >= 2 && !args.get(1).is_undefined() {
        Some(args.get(1).boolean_value(scope))
    } else {
        None
    };

    let raw_opt = read_raw_attr(scope, &st);
    let mut tokens = raw_opt
        .as_deref()
        .map(parse_ordered_set)
        .unwrap_or_default();
    let has_tok = tokens.iter().any(|t| t == &tok);

    let result = match (has_tok, force) {
        (true, None | Some(false)) => {
            tokens.retain(|t| t != &tok);
            write_raw_attr(scope, &st, tokens.join(" "));
            false
        }
        (true, Some(true)) => true,
        (false, None | Some(true)) => {
            tokens.push(tok);
            write_raw_attr(scope, &st, tokens.join(" "));
            true
        }
        (false, Some(false)) => false,
    };
    rv.set_bool(result);
}

fn dtl_replace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'replace' on 'DOMTokenList': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(st) = state_of(scope, args.this()) else {
        return;
    };
    let Some(old_tok) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(new_tok) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    if !validate_token(scope, &old_tok, "replace") || !validate_token(scope, &new_tok, "replace") {
        return;
    }
    let Some(raw) = read_raw_attr(scope, &st) else {
        rv.set_bool(false);
        return;
    };
    let tokens = parse_ordered_set(&raw);
    if !tokens.iter().any(|t| t == &old_tok) {
        rv.set_bool(false);
        return;
    }
    // WHATWG Infra ordered set replace: replace the first instance of either
    // `old_tok` or `new_tok` with `new_tok` and remove any subsequent instance.
    let mut updated = Vec::with_capacity(tokens.len());
    let mut placed = false;
    for t in tokens {
        if t == old_tok || t == new_tok {
            if !placed {
                updated.push(new_tok.clone());
                placed = true;
            }
        } else {
            updated.push(t);
        }
    }
    write_raw_attr(scope, &st, updated.join(" "));
    rv.set_bool(true);
}

fn dtl_supports<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'supports' on 'DOMTokenList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(st) = state_of(scope, args.this()) else {
        return;
    };
    let Some(token) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let supported =
        read_element_tag_name(scope, &st).and_then(|tag| supported_tokens_for(&tag, &st.attr_name));
    let Some(tokens) = supported else {
        throw_type_error(
            scope,
            "Failed to execute 'supports' on 'DOMTokenList': DOMTokenList has no supported tokens.",
        );
        return;
    };
    rv.set_bool(tokens.iter().any(|t| t.eq_ignore_ascii_case(&token)));
}

// ---------------------------------------------------------------------------
// V8 Indexed-property interceptor (`classList[0]`, `'0' in classList`,
// `Object.keys(classList)`)
// ---------------------------------------------------------------------------

fn indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Some(st) = state_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let tokens = read_tokens(scope, &st);
    if let Some(tok) = tokens.get(index as usize) {
        if let Some(s) = v8_str(scope, tok) {
            rv.set(s.into());
        }
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Some(st) = state_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let len = read_tokens(scope, &st).len();
    if (index as usize) < len {
        // `{ writable: false, enumerable: true, configurable: true }`
        rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let Some(st) = state_of(scope, args.holder()) else {
        return;
    };
    let len = read_tokens(scope, &st).len();
    let arr = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let v = v8::Integer::new_from_unsigned(scope, i as u32);
        arr.set_index(scope, i as u32, v.into());
    }
    rv.set(arr);
}

/// Register the native `DOMTokenList` template.
pub(super) fn install(scope: &mut v8::PinScope) {
    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(indexed_getter)
        .query(indexed_query)
        .enumerator(indexed_enumerator);

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::DomTokenList)
        .getter("length", dtl_get_length)
        .getter_setter("value", dtl_get_value, dtl_set_value)
        .method("add", dtl_add, 0)
        .method("contains", dtl_contains, 1)
        .method("item", dtl_item, 1)
        .method("remove", dtl_remove, 0)
        .method("replace", dtl_replace, 2)
        .method("supports", dtl_supports, 1)
        .method("toggle", dtl_toggle, 1)
        .method("toString", dtl_get_value, 0)
        .indexed_property_handler(indexed_cfg)
        .finish();
}
