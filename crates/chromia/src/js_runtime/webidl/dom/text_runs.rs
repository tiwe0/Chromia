//! Neighbouring texts that become one: `normalize()`, and what `outerHTML` and
//! `outerText` do at both ends of the new nodes.

use deno_core::v8;

use super::arena_ops::with_dom;
use super::node::set_char_data_in_place;
use super::node_mutations::{next_of, parent_of, previous_of, remove};
use super::wrapper::try_node_id;
use crate::dom::NodeId;
use crate::dom::node::Node;

/// What the text `id` says. `None` if it is no text.
fn text_of(scope: &v8::PinScope, id: u32) -> Option<String> {
    with_dom(scope, |dom| {
        let text = dom.get(NodeId::from_raw(id))?.as_text()?;
        Some(text.to_string())
    })?
}

/// Take the text after the text `id` into it. Returns whether there was one.
fn merge_next(scope: &mut v8::PinScope, id: u32) -> bool {
    let Some(next) = next_of(scope, id) else {
        return false;
    };
    let (Some(text), Some(more)) = (text_of(scope, id), text_of(scope, next)) else {
        return false;
    };
    set_char_data_in_place(scope, id, text + &more);
    remove(scope, next);
    true
}

/// Merge the texts at both ends of the nodes between `previous` and `next`.
pub(super) fn merge_ends(scope: &mut v8::PinScope, previous: Option<u32>, next: Option<u32>) {
    if let Some(last) = next.and_then(|next| previous_of(scope, next)) {
        merge_next(scope, last);
    }
    if let Some(previous) = previous {
        merge_next(scope, previous);
    }
}

pub(super) fn normalize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(root) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let texts: Vec<u32> = with_dom(scope, |dom| {
        let below = dom.preorder(NodeId::from_raw(root)).skip(1);
        let texts = below.filter(|node: &&Node| node.as_text().is_some());
        texts.map(|node| node.id.to_raw()).collect()
    })
    .unwrap_or_default();
    for text in texts {
        // The one before may have taken it in.
        if parent_of(scope, text).is_none() {
            continue;
        }
        if text_of(scope, text).is_none_or(|text| text.is_empty()) {
            remove(scope, text);
            continue;
        }
        while let Some(next) = next_of(scope, text) {
            if text_of(scope, next).is_some_and(|next| next.is_empty()) {
                remove(scope, next);
            } else if !merge_next(scope, text) {
                break;
            }
        }
    }
}
