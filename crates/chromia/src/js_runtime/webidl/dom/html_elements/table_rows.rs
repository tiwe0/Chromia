//! Native V8 WHATWG HTML §4.9 `HTMLTableSectionElement` (`340`),
//! `HTMLTableRowElement` (`341`), and `HTMLTableCellElement` (`342`).

use super::tables::{
    collect_table_rows, direct_children_with_tags, parse_optional_index, tag_of, wrap_collection,
    wrap_table_el,
};
use crate::dom::NodeId;
use crate::dom::node::QualName;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, ReflectAttr, throw_dom_exception, throw_type_error,
};
use crate::js_runtime::webidl::dom::arena_ops::{
    HTML_NS, mark_children_and_maybe_style_dirty, with_dom, with_dom_mut,
};
use crate::js_runtime::webidl::dom::try_node_id;
use crate::js_runtime::webidl::store::InterfaceId;
use deno_core::v8;

// ---------------------------------------------------------------------------
// HTMLTableSectionElement callbacks
// ---------------------------------------------------------------------------

fn sec_get_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let ids =
        with_dom(scope, |dom| direct_children_with_tags(dom, id, &["tr"])).unwrap_or_default();
    if let Some(coll) = wrap_collection(scope, ids) {
        rv.set(coll.into());
    }
}

fn sec_insert_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(index) = parse_optional_index(scope, &args) else {
        return;
    };
    let res = with_dom_mut(scope, |dom| -> Result<u32, String> {
        let rows = direct_children_with_tags(dom, id, &["tr"]);
        let len = rows.len() as i32;
        if index < -1 || index > len {
            return Err(format!(
                "Failed to execute 'insertRow' on 'HTMLTableSectionElement': The index provided ({index}) is greater than the number of rows ({len})."
            ));
        }
        let tr = dom.create_element(QualName::with_ns(HTML_NS, "tr"), Vec::new());
        let parent = NodeId::from_raw(id);
        if index == -1 || index == len {
            dom.append_child(parent, tr);
        } else {
            dom.insert_before(parent, tr, NodeId::from_raw(rows[index as usize]));
        }
        Ok(tr.to_raw())
    });
    match res {
        Some(Ok(tr_id)) => {
            mark_children_and_maybe_style_dirty(scope, &[id], &[], &[tr_id]);
            if let Some(obj) = wrap_table_el(scope, tr_id, InterfaceId::HtmlTableRowElement) {
                rv.set(obj.into());
            }
        }
        Some(Err(msg)) => throw_dom_exception(scope, &msg, "IndexSizeError"),
        None => {}
    }
}

fn sec_delete_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'deleteRow' on 'HTMLTableSectionElement': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(index) = args.get(0).int32_value(scope) else {
        return;
    };
    let res = with_dom_mut(scope, |dom| -> Result<u32, String> {
        let rows = direct_children_with_tags(dom, id, &["tr"]);
        let len = rows.len() as i32;
        if index < -1 || index >= len || (index == -1 && rows.is_empty()) {
            return Err(format!(
                "Failed to execute 'deleteRow' on 'HTMLTableSectionElement': The index provided ({index}) is out of range."
            ));
        }
        let target = if index == -1 {
            rows[rows.len() - 1]
        } else {
            rows[index as usize]
        };
        dom.detach(NodeId::from_raw(target));
        Ok(target)
    });
    match res {
        Some(Ok(target)) => mark_children_and_maybe_style_dirty(scope, &[id], &[target], &[]),
        Some(Err(msg)) => throw_dom_exception(scope, &msg, "IndexSizeError"),
        None => {}
    }
}

// ---------------------------------------------------------------------------
// HTMLTableRowElement & HTMLTableCellElement callbacks
// ---------------------------------------------------------------------------

fn row_get_row_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let idx = with_dom(scope, |dom| {
        let parent = dom.get(NodeId::from_raw(id))?.parent?;
        let ptag = tag_of(dom, parent.to_raw())?;
        let table_id = if ptag == "table" {
            parent.to_raw()
        } else if matches!(ptag.as_str(), "thead" | "tbody" | "tfoot") {
            let gp = dom.get(parent)?.parent?;
            if tag_of(dom, gp.to_raw()).as_deref() == Some("table") {
                gp.to_raw()
            } else {
                return None;
            }
        } else {
            return None;
        };
        collect_table_rows(dom, table_id)
            .iter()
            .position(|&r| r == id)
            .map(|i| i as i32)
    })
    .flatten()
    .unwrap_or(-1);
    rv.set_int32(idx);
}

fn row_get_section_row_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let idx = with_dom(scope, |dom| {
        let parent = dom.get(NodeId::from_raw(id))?.parent?;
        let ptag = tag_of(dom, parent.to_raw())?;
        if !matches!(ptag.as_str(), "table" | "thead" | "tbody" | "tfoot") {
            return None;
        }
        direct_children_with_tags(dom, parent.to_raw(), &["tr"])
            .iter()
            .position(|&r| r == id)
            .map(|i| i as i32)
    })
    .flatten()
    .unwrap_or(-1);
    rv.set_int32(idx);
}

fn row_get_cells<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let ids = with_dom(scope, |dom| {
        direct_children_with_tags(dom, id, &["td", "th"])
    })
    .unwrap_or_default();
    if let Some(coll) = wrap_collection(scope, ids) {
        rv.set(coll.into());
    }
}

fn row_insert_cell<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(index) = parse_optional_index(scope, &args) else {
        return;
    };
    let res = with_dom_mut(scope, |dom| -> Result<u32, String> {
        let cells = direct_children_with_tags(dom, id, &["td", "th"]);
        let len = cells.len() as i32;
        if index < -1 || index > len {
            return Err(format!(
                "Failed to execute 'insertCell' on 'HTMLTableRowElement': The value provided ({index}) is outside the range [-1, {len}]."
            ));
        }
        let td = dom.create_element(QualName::with_ns(HTML_NS, "td"), Vec::new());
        let parent = NodeId::from_raw(id);
        if index == -1 || index == len {
            dom.append_child(parent, td);
        } else {
            dom.insert_before(parent, td, NodeId::from_raw(cells[index as usize]));
        }
        Ok(td.to_raw())
    });
    match res {
        Some(Ok(td_id)) => {
            mark_children_and_maybe_style_dirty(scope, &[id], &[], &[td_id]);
            if let Some(obj) = wrap_table_el(scope, td_id, InterfaceId::HtmlTableCellElement) {
                rv.set(obj.into());
            }
        }
        Some(Err(msg)) => throw_dom_exception(scope, &msg, "IndexSizeError"),
        None => {}
    }
}

fn row_delete_cell<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'deleteCell' on 'HTMLTableRowElement': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(index) = args.get(0).int32_value(scope) else {
        return;
    };
    let res = with_dom_mut(scope, |dom| -> Result<u32, String> {
        let cells = direct_children_with_tags(dom, id, &["td", "th"]);
        let len = cells.len() as i32;
        if index < -1 || index >= len || (index == -1 && cells.is_empty()) {
            return Err(format!(
                "Failed to execute 'deleteCell' on 'HTMLTableRowElement': The value provided ({index}) is outside the range."
            ));
        }
        let target = if index == -1 {
            cells[cells.len() - 1]
        } else {
            cells[index as usize]
        };
        dom.detach(NodeId::from_raw(target));
        Ok(target)
    });
    match res {
        Some(Ok(target)) => mark_children_and_maybe_style_dirty(scope, &[id], &[target], &[]),
        Some(Err(msg)) => throw_dom_exception(scope, &msg, "IndexSizeError"),
        None => {}
    }
}

fn cell_get_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let idx = with_dom(scope, |dom| {
        let parent = dom.get(NodeId::from_raw(id))?.parent?;
        if tag_of(dom, parent.to_raw()).as_deref() != Some("tr") {
            return None;
        }
        direct_children_with_tags(dom, parent.to_raw(), &["td", "th"])
            .iter()
            .position(|&c| c == id)
            .map(|i| i as i32)
    })
    .flatten()
    .unwrap_or(-1);
    rv.set_int32(idx);
}

/// Register native `HTMLTableSectionElement`, `HTMLTableRowElement`, and
/// `HTMLTableCellElement`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlTableSectionElement)
        .inherit(InterfaceId::HtmlElement)
        .getter("rows", sec_get_rows)
        .method("insertRow", sec_insert_row, 0)
        .method("deleteRow", sec_delete_row, 1)
        .reflect_attrs(&[
            ReflectAttr::str("align"),
            ReflectAttr::str_attr("ch", "char"),
            ReflectAttr::str_attr("chOff", "charoff"),
            ReflectAttr::str_attr("vAlign", "valign"),
        ])
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlTableRowElement)
        .inherit(InterfaceId::HtmlElement)
        .getter("rowIndex", row_get_row_index)
        .getter("sectionRowIndex", row_get_section_row_index)
        .getter("cells", row_get_cells)
        .method("insertCell", row_insert_cell, 0)
        .method("deleteCell", row_delete_cell, 1)
        .reflect_attrs(&[
            ReflectAttr::str("align"),
            ReflectAttr::str_attr("ch", "char"),
            ReflectAttr::str_attr("chOff", "charoff"),
            ReflectAttr::str_attr("vAlign", "valign"),
            ReflectAttr::str_attr("bgColor", "bgcolor"),
        ])
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlTableCellElement)
        .inherit(InterfaceId::HtmlElement)
        .getter("cellIndex", cell_get_index)
        .reflect_attrs(&[
            ReflectAttr::pos_ulong("colSpan", "colspan", 1),
            ReflectAttr::ulong("rowSpan", "rowspan", 1),
            ReflectAttr::str("headers"),
            ReflectAttr::str("scope"),
            ReflectAttr::str("abbr"),
            ReflectAttr::str("align"),
            ReflectAttr::str("axis"),
            ReflectAttr::str("height"),
            ReflectAttr::str("width"),
            ReflectAttr::str_attr("ch", "char"),
            ReflectAttr::str_attr("chOff", "charoff"),
            ReflectAttr::bool_attr("noWrap", "nowrap"),
            ReflectAttr::str_attr("vAlign", "valign"),
            ReflectAttr::str_attr("bgColor", "bgcolor"),
        ])
        .finish();
}
