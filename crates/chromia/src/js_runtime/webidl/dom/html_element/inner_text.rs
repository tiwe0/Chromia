//! Native WHATWG `HTMLElement.prototype.innerText` and `outerText`. The text
//! itself comes from [`crate::view`].

use super::require_html_id;
use crate::dom::node::QualName;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{to_rust_string, v8_str};
use crate::js_runtime::webidl::dom::arena_ops::{with_dom, with_dom_mut};
use crate::js_runtime::webidl::dom::node_mutations::{Place, fill, replace};
use crate::js_runtime::webidl::dom::placement::Call;
use crate::js_runtime::webidl::dom::text_runs::merge_ends;
use deno_core::v8;

fn build_text_and_br_nodes(dom: &mut Dom, text: &str) -> Vec<u32> {
    if text.is_empty() {
        return Vec::new();
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let parts: Vec<&str> = normalized.split('\n').collect();
    let mut out = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        if !part.is_empty() {
            out.push(dom.create_text((*part).to_string()).to_raw());
        }
        if i + 1 < parts.len() {
            out.push(dom.create_element(QualName::new("br"), Vec::new()).to_raw());
        }
    }
    out
}

pub(super) fn html_get_inner_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let text = crate::view::inner_text(scope, id);
    if let Some(s) = v8_str(scope, &text) {
        rv.set(s.into());
    }
}

pub(super) fn html_set_inner_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let val = args.get(0);
    let text = if val.is_null() {
        String::new()
    } else {
        let Some(s) = to_rust_string(scope, val) else {
            return;
        };
        s
    };
    let new = with_dom_mut(scope, |dom| build_text_and_br_nodes(dom, &text));
    fill(scope, id, &new.unwrap_or_default());
}

pub(super) fn html_set_outer_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let val = args.get(0);
    let text = if val.is_null() {
        String::new()
    } else {
        let Some(s) = to_rust_string(scope, val) else {
            return;
        };
        s
    };
    let call = Call::setter("HTMLElement", "outerText");
    let Some(place) = with_dom(scope, |dom| Place::of(dom, id)).flatten() else {
        let reason = "The element has no parent.";
        call.throw(scope, "NoModificationAllowedError", reason);
        return;
    };
    let new = with_dom_mut(scope, |dom| {
        if !text.contains(['\n', '\r']) {
            return dom.create_text(text).to_raw();
        }
        let fragment = dom.create_document_fragment();
        for node in build_text_and_br_nodes(dom, &text) {
            dom.append_child(fragment, NodeId::from_raw(node));
        }
        fragment.to_raw()
    });
    if let Some(new) = new
        && replace(scope, place.parent, id, new, call)
    {
        merge_ends(scope, place.previous, place.next);
    }
}
