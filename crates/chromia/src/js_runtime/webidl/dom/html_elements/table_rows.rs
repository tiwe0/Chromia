//! Native V8 WHATWG HTML §4.9 `HTMLTableSectionElement` (`340`),
//! `HTMLTableRowElement` (`341`), and `HTMLTableCellElement` (`342`).

use super::tables::{
    collect_table_rows, direct_children_with_tags, item_at, parse_optional_index, tag_of,
    wrap_collection, wrap_table_el,
};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{InterfaceBuilder, ReflectAttr};
use crate::js_runtime::webidl::dom::arena_ops::with_dom;
use crate::js_runtime::webidl::dom::node_mutations::{insert_new, remove};
use crate::js_runtime::webidl::dom::placement::Call;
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
    let rows =
        with_dom(scope, |dom| direct_children_with_tags(dom, id, &["tr"])).unwrap_or_default();
    let last = rows.len() as i32;
    if !(-1..=last).contains(&index) {
        let call = Call::method("HTMLTableSectionElement", "insertRow");
        throw_no_row(scope, call, index, last);
        return;
    }
    let next = usize::try_from(index)
        .ok()
        .and_then(|index| rows.get(index));
    if let Some(row) = insert_new(scope, id, "tr", next.copied())
        && let Some(row) = wrap_table_el(scope, row, InterfaceId::HtmlTableRowElement)
    {
        rv.set(row.into());
    }
}

fn throw_no_row(scope: &mut v8::PinScope, call: Call, index: i32, rows: i32) {
    let reason = format!("The index provided ({index}) is outside the range [-1, {rows}].");
    call.throw(scope, "IndexSizeError", &reason);
}

fn sec_delete_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let call = Call::method("HTMLTableSectionElement", "deleteRow");
    if !call.has_args(scope, &args, 1) {
        return;
    }
    let Some(index) = args.get(0).int32_value(scope) else {
        return;
    };
    let rows =
        with_dom(scope, |dom| direct_children_with_tags(dom, id, &["tr"])).unwrap_or_default();
    let count = rows.len() as i32;
    if !(-1..count).contains(&index) {
        throw_no_row(scope, call, index, count);
    } else if let Some(row) = item_at(&rows, index) {
        remove(scope, row);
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
    let cells = with_dom(scope, |dom| {
        direct_children_with_tags(dom, id, &["td", "th"])
    })
    .unwrap_or_default();
    let last = cells.len() as i32;
    if !(-1..=last).contains(&index) {
        let call = Call::method("HTMLTableRowElement", "insertCell");
        let reason = format!("The value provided ({index}) is outside the range [-1, {last}].");
        call.throw(scope, "IndexSizeError", &reason);
        return;
    }
    let next = usize::try_from(index)
        .ok()
        .and_then(|index| cells.get(index));
    if let Some(cell) = insert_new(scope, id, "td", next.copied())
        && let Some(cell) = wrap_table_el(scope, cell, InterfaceId::HtmlTableCellElement)
    {
        rv.set(cell.into());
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
    let call = Call::method("HTMLTableRowElement", "deleteCell");
    if !call.has_args(scope, &args, 1) {
        return;
    }
    let Some(index) = args.get(0).int32_value(scope) else {
        return;
    };
    let cells = with_dom(scope, |dom| {
        direct_children_with_tags(dom, id, &["td", "th"])
    })
    .unwrap_or_default();
    let count = cells.len() as i32;
    if !(-1..count).contains(&index) {
        let reason = format!("The value provided ({index}) is outside the range [0, {count}).");
        call.throw(scope, "IndexSizeError", &reason);
    } else if let Some(cell) = item_at(&cells, index) {
        remove(scope, cell);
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
