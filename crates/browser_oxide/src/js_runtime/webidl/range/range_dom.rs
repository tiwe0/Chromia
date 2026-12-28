//! DOM-mutating and tree-walking methods for `Range`:
//! `cloneContents`, `deleteContents`, `extractContents`, `insertNode`,
//! `surroundContents`, `createContextualFragment`, and `toString`.
//!
//! Zero `RefCell` borrows are held across any DOM/JS call.

use deno_core::v8;

use super::abstract_range::{read_endpoints, set_endpoints, RangeEndpoints, PRIV_RANGE_SELECTED};
use super::dom_helpers::{
    call_method, common_ancestor, compare_boundary, delete_character_data, get_document,
    node_ancestors, node_children, node_index, node_length, node_parent, read_node_type,
    require_node, slice_character_data, try_get_prop,
};
use crate::js_runtime::webidl::builder::{
    get_private, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
};

fn create_fragment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Result<Option<v8::Local<'s, v8::Object>>, ()> {
    let Some(doc) = get_document(scope) else {
        return Ok(None);
    };
    let Some(val) = call_method(scope, doc, "createDocumentFragment", &[])? else {
        return Ok(None);
    };
    Ok(v8::Local::<v8::Object>::try_from(val).ok())
}

fn create_text_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    text: &str,
) -> Result<Option<v8::Local<'s, v8::Object>>, ()> {
    let Some(doc) = get_document(scope) else {
        return Ok(None);
    };
    let Some(s) = v8_str(scope, text) else {
        return Ok(None);
    };
    let Some(val) = call_method(scope, doc, "createTextNode", &[s.into()])? else {
        return Ok(None);
    };
    Ok(v8::Local::<v8::Object>::try_from(val).ok())
}

fn clone_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<v8::Object>,
    deep: bool,
) -> Result<Option<v8::Local<'s, v8::Object>>, ()> {
    let b = v8::Boolean::new(scope, deep);
    let Some(val) = call_method(scope, node, "cloneNode", &[b.into()])? else {
        return Ok(None);
    };
    Ok(v8::Local::<v8::Object>::try_from(val).ok())
}

fn is_char_data(nt: u32) -> bool {
    matches!(nt, 3 | 4 | 7 | 8)
}

/// Collect text across a subtree between `(start_node, start_offset)` and
/// `(end_node, end_offset)` in document order.
fn collect_range_text_in_tree<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    cur: v8::Local<'s, v8::Object>,
    ep: &RangeEndpoints<'s>,
    out: &mut String,
) -> Result<(), ()> {
    let nt = read_node_type(scope, cur)?;
    if nt == 3 {
        let len = node_length(scope, cur)?;
        let cmp_end_of_node = compare_boundary(scope, cur, len, ep.start_node, ep.start_offset)?;
        if cmp_end_of_node.unwrap_or(-1) <= 0 {
            return Ok(());
        }
        let cmp_before_end = compare_boundary(scope, cur, 0, ep.end_node, ep.end_offset)?;
        if cmp_before_end.unwrap_or(1) >= 0 {
            return Ok(());
        }
        let s = if cur == ep.start_node {
            ep.start_offset
        } else {
            0
        };
        let e = if cur == ep.end_node {
            ep.end_offset
        } else {
            len
        };
        out.push_str(&slice_character_data(scope, cur, s, e)?);
        return Ok(());
    }
    let kids = node_children(scope, cur)?;
    for k in kids {
        collect_range_text_in_tree(scope, k, ep, out)?;
    }
    Ok(())
}

/// Compute `Range.prototype.toString()` cleanly for both Rust and `Selection`.
pub(super) fn range_to_string_rust(
    scope: &mut v8::PinScope,
    range: v8::Local<v8::Object>,
) -> Result<String, ()> {
    let Some(ep) = read_endpoints(scope, range) else {
        return Ok(String::new());
    };
    if ep.start_node == ep.end_node && ep.start_offset == ep.end_offset {
        return Ok(String::new());
    }
    let start_nt = read_node_type(scope, ep.start_node)?;
    if ep.start_node == ep.end_node && start_nt == 3 {
        return slice_character_data(scope, ep.start_node, ep.start_offset, ep.end_offset);
    }
    let Some(cac) = common_ancestor(scope, ep.start_node, ep.end_node)? else {
        return Ok(String::new());
    };
    let mut out = String::new();
    collect_range_text_in_tree(scope, cac, &ep, &mut out)?;
    Ok(out)
}

/// Clone contents of `range` into a `DocumentFragment`.
pub(super) fn range_clone_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Ok(Some(frag)) = create_fragment(scope) else {
        return;
    };
    let Some(ep) = read_endpoints(scope, this) else {
        rv.set(frag.into());
        return;
    };
    if ep.start_node == ep.end_node && ep.start_offset == ep.end_offset {
        rv.set(frag.into());
        return;
    }

    if let Some(sel_val) = get_private(scope, this, PRIV_RANGE_SELECTED) {
        if let Ok(sel) = v8::Local::<v8::Object>::try_from(sel_val) {
            let Ok(sel_nt) = read_node_type(scope, sel) else {
                return;
            };
            // Only use the child-loop fast path for non-CharacterData nodes;
            // Text/Comment selected via selectNodeContents fall through below.
            if ep.start_node != sel {
                let Ok(cloned) = clone_node(scope, sel, true) else {
                    return;
                };
                if let Some(c) = cloned {
                    if call_method(scope, frag, "appendChild", &[c.into()]).is_err() {
                        return;
                    }
                }
                rv.set(frag.into());
                return;
            } else if !is_char_data(sel_nt) {
                let Ok(kids) = node_children(scope, sel) else {
                    return;
                };
                for k in kids {
                    let Ok(cloned) = clone_node(scope, k, true) else {
                        return;
                    };
                    if let Some(c) = cloned {
                        if call_method(scope, frag, "appendChild", &[c.into()]).is_err() {
                            return;
                        }
                    }
                }
                rv.set(frag.into());
                return;
            }
        }
    }

    let Ok(start_nt) = read_node_type(scope, ep.start_node) else {
        return;
    };
    if ep.start_node == ep.end_node {
        if is_char_data(start_nt) {
            let Ok(slice) =
                slice_character_data(scope, ep.start_node, ep.start_offset, ep.end_offset)
            else {
                return;
            };
            if !slice.is_empty() {
                if let Ok(Some(tn)) = create_text_node(scope, &slice) {
                    let _ = call_method(scope, frag, "appendChild", &[tn.into()]);
                }
            }
        } else if let Ok(kids) = node_children(scope, ep.start_node) {
            let s = (ep.start_offset as usize).min(kids.len());
            let e = (ep.end_offset as usize).min(kids.len());
            for &child in &kids[s..e] {
                if let Ok(Some(c)) = clone_node(scope, child, true) {
                    let _ = call_method(scope, frag, "appendChild", &[c.into()]);
                }
            }
        }
        rv.set(frag.into());
        return;
    }

    // Cross-container clone: find common ancestor and clone contained / partial children.
    let Ok(Some(cac)) = common_ancestor(scope, ep.start_node, ep.end_node) else {
        rv.set(frag.into());
        return;
    };
    let Ok(kids) = node_children(scope, cac) else {
        return;
    };
    for &child in &kids {
        let Ok(c_len) = node_length(scope, child) else {
            return;
        };
        let Ok(before_start) =
            compare_boundary(scope, child, c_len, ep.start_node, ep.start_offset)
        else {
            return;
        };
        let Ok(after_end) = compare_boundary(scope, child, 0, ep.end_node, ep.end_offset) else {
            return;
        };
        if before_start.unwrap_or(-1) <= 0 || after_end.unwrap_or(1) >= 0 {
            continue;
        }
        let Ok(child_idx) = node_index(scope, child) else {
            return;
        };
        let Ok(start_le) = compare_boundary(scope, ep.start_node, ep.start_offset, cac, child_idx)
        else {
            return;
        };
        let Ok(end_ge) = compare_boundary(scope, ep.end_node, ep.end_offset, cac, child_idx + 1)
        else {
            return;
        };
        if start_le.unwrap_or(1) <= 0 && end_ge.unwrap_or(-1) >= 0 {
            if let Ok(Some(cloned)) = clone_node(scope, child, true) {
                let _ = call_method(scope, frag, "appendChild", &[cloned.into()]);
            }
        } else {
            let Ok(child_nt) = read_node_type(scope, child) else {
                return;
            };
            if is_char_data(child_nt) {
                let s = if child == ep.start_node {
                    ep.start_offset
                } else {
                    0
                };
                let e = if child == ep.end_node {
                    ep.end_offset
                } else {
                    c_len
                };
                if let Ok(slice) = slice_character_data(scope, child, s, e) {
                    if let Ok(Some(tn)) = create_text_node(scope, &slice) {
                        let _ = call_method(scope, frag, "appendChild", &[tn.into()]);
                    }
                }
            } else if let Ok(Some(partial)) = clone_node(scope, child, false) {
                let mut text = String::new();
                let _ = collect_range_text_in_tree(scope, child, &ep, &mut text);
                if !text.is_empty() {
                    if let Ok(Some(tn)) = create_text_node(scope, &text) {
                        let _ = call_method(scope, partial, "appendChild", &[tn.into()]);
                    }
                }
                let _ = call_method(scope, frag, "appendChild", &[partial.into()]);
            }
        }
    }
    rv.set(frag.into());
}

/// Delete contents of `range` in-place and collapse it cleanly.
pub(super) fn delete_range_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    range: v8::Local<'s, v8::Object>,
) -> Result<(), ()> {
    let Some(ep) = read_endpoints(scope, range) else {
        return Ok(());
    };
    if ep.start_node == ep.end_node && ep.start_offset == ep.end_offset {
        return Ok(());
    }

    if let Some(sel_val) = get_private(scope, range, PRIV_RANGE_SELECTED) {
        if let Ok(sel) = v8::Local::<v8::Object>::try_from(sel_val) {
            let sel_nt = read_node_type(scope, sel)?;
            if ep.start_node != sel {
                if let Some(parent) = node_parent(scope, sel)? {
                    let idx = node_index(scope, sel)?;
                    let _ = call_method(scope, parent, "removeChild", &[sel.into()])?;
                    set_endpoints(scope, range, parent, idx, parent, idx, None);
                    return Ok(());
                }
            } else if !is_char_data(sel_nt) {
                let kids = node_children(scope, sel)?;
                for k in kids {
                    let _ = call_method(scope, sel, "removeChild", &[k.into()])?;
                }
                set_endpoints(scope, range, sel, 0, sel, 0, None);
                return Ok(());
            }
        }
    }

    let start_nt = read_node_type(scope, ep.start_node)?;
    if ep.start_node == ep.end_node {
        if is_char_data(start_nt) {
            let count = ep.end_offset.saturating_sub(ep.start_offset);
            delete_character_data(scope, ep.start_node, ep.start_offset, count)?;
        } else {
            let kids = node_children(scope, ep.start_node)?;
            let s = (ep.start_offset as usize).min(kids.len());
            let e = (ep.end_offset as usize).min(kids.len());
            for &child in &kids[s..e] {
                let _ = call_method(scope, ep.start_node, "removeChild", &[child.into()])?;
            }
        }
        set_endpoints(
            scope,
            range,
            ep.start_node,
            ep.start_offset,
            ep.start_node,
            ep.start_offset,
            None,
        );
        return Ok(());
    }

    // Cross-container deletion: trim start/end character data, remove fully contained nodes.
    let Some(cac) = common_ancestor(scope, ep.start_node, ep.end_node)? else {
        set_endpoints(
            scope,
            range,
            ep.start_node,
            ep.start_offset,
            ep.start_node,
            ep.start_offset,
            None,
        );
        return Ok(());
    };
    let end_nt = read_node_type(scope, ep.end_node)?;
    if is_char_data(start_nt) {
        let len = node_length(scope, ep.start_node)?;
        delete_character_data(
            scope,
            ep.start_node,
            ep.start_offset,
            len.saturating_sub(ep.start_offset),
        )?;
    }
    if is_char_data(end_nt) {
        delete_character_data(scope, ep.end_node, 0, ep.end_offset)?;
    }
    let kids = node_children(scope, cac)?;
    let mut to_remove = Vec::new();
    for (idx, &child) in kids.iter().enumerate() {
        let idx_u = idx as u32;
        let s_le = compare_boundary(scope, ep.start_node, ep.start_offset, cac, idx_u)?;
        let e_ge = compare_boundary(scope, ep.end_node, ep.end_offset, cac, idx_u + 1)?;
        if s_le.unwrap_or(1) <= 0 && e_ge.unwrap_or(-1) >= 0 {
            to_remove.push(child);
        }
    }
    for child in to_remove {
        let _ = call_method(scope, cac, "removeChild", &[child.into()])?;
    }
    // Collapse to new start boundary (at LCA after start branch if start was detached).
    let start_chain = node_ancestors(scope, ep.start_node)?;
    let (new_node, new_off) = if start_chain.contains(&cac) {
        (ep.start_node, ep.start_offset)
    } else {
        (cac, 0)
    };
    set_endpoints(scope, range, new_node, new_off, new_node, new_off, None);
    Ok(())
}

pub(super) fn range_delete_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let _ = delete_range_contents(scope, args.this());
}

pub(super) fn range_extract_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Ok(Some(frag_val)) = call_method(scope, this, "cloneContents", &[]) else {
        return;
    };
    if delete_range_contents(scope, this).is_err() {
        return;
    }
    rv.set(frag_val);
}

pub(super) fn range_insert_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'insertNode' on 'Range'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Ok((node, _)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    let this = args.this();
    let Some(ep) = read_endpoints(scope, this) else {
        return;
    };
    let Ok(sc_nt) = read_node_type(scope, ep.start_node) else {
        return;
    };
    if sc_nt == 3 {
        let Ok(Some(parent)) = node_parent(scope, ep.start_node) else {
            throw_dom_exception(
                scope,
                &format!("{caller}: The startContainer Text node has no parent."),
                "HierarchyRequestError",
            );
            return;
        };
        let Ok(len) = node_length(scope, ep.start_node) else {
            return;
        };
        if ep.start_offset == 0 {
            let _ = call_method(
                scope,
                parent,
                "insertBefore",
                &[node.into(), ep.start_node.into()],
            );
        } else if ep.start_offset >= len {
            let next_sib = try_get_prop(scope, ep.start_node, "nextSibling")
                .unwrap_or_else(|_| v8::null(scope).into());
            let _ = call_method(scope, parent, "insertBefore", &[node.into(), next_sib]);
        } else {
            // Split Text node into [0..offset] and [offset..len], inserting `node` between.
            let Ok(tail) = slice_character_data(scope, ep.start_node, ep.start_offset, len) else {
                return;
            };
            if delete_character_data(
                scope,
                ep.start_node,
                ep.start_offset,
                len.saturating_sub(ep.start_offset),
            )
            .is_err()
            {
                return;
            }
            let Ok(next_sib) = try_get_prop(scope, ep.start_node, "nextSibling") else {
                return;
            };
            let Ok(tail_opt) = create_text_node(scope, &tail) else {
                return;
            };
            if let Some(tail_node) = tail_opt {
                if call_method(scope, parent, "insertBefore", &[tail_node.into(), next_sib])
                    .is_err()
                {
                    return;
                }
                let _ = call_method(
                    scope,
                    parent,
                    "insertBefore",
                    &[node.into(), tail_node.into()],
                );
            } else {
                let _ = call_method(scope, parent, "insertBefore", &[node.into(), next_sib]);
            }
        }
        return;
    }

    if let Ok(kids) = node_children(scope, ep.start_node) {
        let ref_val: v8::Local<v8::Value> = kids
            .get(ep.start_offset as usize)
            .map(|&k| k.into())
            .unwrap_or_else(|| v8::null(scope).into());
        let _ = call_method(
            scope,
            ep.start_node,
            "insertBefore",
            &[node.into(), ref_val],
        );
    }
}

pub(super) fn range_surround_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'surroundContents' on 'Range'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Ok((new_parent, np_nt)) = require_node(scope, args.get(0), caller, "parameter 1") else {
        return;
    };
    if matches!(np_nt, 9..=11) {
        throw_dom_exception(
            scope,
            &format!(
                "{caller}: The newParent may not be a Document, DocumentType, or DocumentFragment."
            ),
            "InvalidNodeTypeError",
        );
        return;
    }
    let this = args.this();
    let Some(ep) = read_endpoints(scope, this) else {
        return;
    };
    // Per DOM §5.5: if a non-Text node is partially selected, throw InvalidStateError.
    let Ok(sc_nt) = read_node_type(scope, ep.start_node) else {
        return;
    };
    let Ok(ec_nt) = read_node_type(scope, ep.end_node) else {
        return;
    };
    let s_anchor = if sc_nt == 3 {
        let Ok(p) = node_parent(scope, ep.start_node) else {
            return;
        };
        p
    } else {
        Some(ep.start_node)
    };
    let e_anchor = if ec_nt == 3 {
        let Ok(p) = node_parent(scope, ep.end_node) else {
            return;
        };
        p
    } else {
        Some(ep.end_node)
    };
    if s_anchor != e_anchor {
        throw_dom_exception(
            scope,
            &format!("{caller}: The Range has partially selected a non-Text node."),
            "InvalidStateError",
        );
        return;
    }

    let Ok(Some(frag_val)) = call_method(scope, this, "extractContents", &[]) else {
        return;
    };
    let Ok(existing_kids) = node_children(scope, new_parent) else {
        return;
    };
    for k in existing_kids {
        if call_method(scope, new_parent, "removeChild", &[k.into()]).is_err() {
            return;
        }
    }
    if call_method(scope, this, "insertNode", &[new_parent.into()]).is_err() {
        return;
    }
    if call_method(scope, new_parent, "appendChild", &[frag_val]).is_err() {
        return;
    }
    let _ = call_method(scope, this, "selectNode", &[new_parent.into()]);
}

pub(super) fn range_create_contextual_fragment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'createContextualFragment' on 'Range': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(html) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(doc) = get_document(scope) else {
        return;
    };
    let Some(div_tag) = v8_str(scope, "div") else {
        return;
    };
    let Ok(Some(div_val)) = call_method(scope, doc, "createElement", &[div_tag.into()]) else {
        return;
    };
    let Ok(div) = v8::Local::<v8::Object>::try_from(div_val) else {
        return;
    };
    if let (Some(k), Some(v)) = (v8_str(scope, "innerHTML"), v8_str(scope, &html)) {
        let _ = div.set(scope, k.into(), v.into());
    }
    let Ok(Some(frag)) = create_fragment(scope) else {
        return;
    };
    if let Ok(kids) = node_children(scope, div) {
        for k in kids {
            let _ = call_method(scope, frag, "appendChild", &[k.into()]);
        }
    }
    rv.set(frag.into());
}

pub(super) fn range_to_string<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(text) = range_to_string_rust(scope, args.this()) else {
        return;
    };
    if let Some(s) = v8_str(scope, &text) {
        rv.set(s.into());
    }
}
