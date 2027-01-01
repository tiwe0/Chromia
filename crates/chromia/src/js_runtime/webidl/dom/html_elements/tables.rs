//! Native V8 WHATWG HTML §4.9 Table element interfaces (`HTMLTableElement`,
//! `HTMLTableCaptionElement`, `HTMLTableColElement`) and shared table DOM
//! helpers used by `table_rows.rs`.

use crate::dom::node::QualName;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, ReflectAttr, throw_dom_exception, throw_type_error,
};
use crate::js_runtime::webidl::collections::new_html_collection;
use crate::js_runtime::webidl::dom::arena_ops::{
    HTML_NS, child_element_ids, mark_children_and_maybe_style_dirty, mark_move_children_dirty,
    with_dom, with_dom_mut,
};
use crate::js_runtime::webidl::dom::wrapper::{cache_wrapper, get_cached_wrapper};
use crate::js_runtime::webidl::dom::{DomNodeState, try_node_id, wrap_node};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

pub(super) fn tag_of(dom: &Dom, id: u32) -> Option<String> {
    dom.get(NodeId::from_raw(id))
        .and_then(|n| n.as_element())
        .map(|el| el.name.local.to_ascii_lowercase())
}

pub(super) fn direct_children_with_tags(dom: &Dom, parent_id: u32, tags: &[&str]) -> Vec<u32> {
    child_element_ids(dom, parent_id)
        .into_iter()
        .filter(|&cid| {
            tag_of(dom, cid)
                .as_deref()
                .is_some_and(|t| tags.contains(&t))
        })
        .collect()
}

/// WHATWG HTML §4.9.1 table `rows` order:
/// 1. `<tr>` children of direct `<thead>` sections
/// 2. Direct `<tr>` children and `<tr>` children of direct `<tbody>` sections in tree order
/// 3. `<tr>` children of direct `<tfoot>` sections
pub(super) fn collect_table_rows(dom: &Dom, table_id: u32) -> Vec<u32> {
    let kids = child_element_ids(dom, table_id);
    let mut head_rows = Vec::new();
    let mut body_rows = Vec::new();
    let mut foot_rows = Vec::new();
    for cid in kids {
        match tag_of(dom, cid).as_deref() {
            Some("thead") => head_rows.extend(direct_children_with_tags(dom, cid, &["tr"])),
            Some("tbody") => body_rows.extend(direct_children_with_tags(dom, cid, &["tr"])),
            Some("tr") => body_rows.push(cid),
            Some("tfoot") => foot_rows.extend(direct_children_with_tags(dom, cid, &["tr"])),
            _ => {}
        }
    }
    head_rows.extend(body_rows);
    head_rows.extend(foot_rows);
    head_rows
}

pub(super) fn wrap_table_el<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: u32,
    iface: InterfaceId,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_cached_wrapper(scope, id) {
        return Some(existing);
    }
    if let Some(obj) = WebIdlStore::new_instance(scope, iface, DomNodeState { node_id: id }) {
        cache_wrapper(scope, id, obj);
        return Some(obj);
    }
    wrap_node(scope, id)
}

pub(super) fn wrap_collection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ids: Vec<u32>,
) -> Option<v8::Local<'s, v8::Object>> {
    let items: Vec<v8::Local<v8::Value>> = ids
        .into_iter()
        .filter_map(|nid| wrap_node(scope, nid).map(Into::into))
        .collect();
    new_html_collection(scope, &items)
}

pub(super) fn parse_optional_index(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
) -> Option<i32> {
    if args.length() < 1 || args.get(0).is_undefined() {
        Some(-1)
    } else {
        args.get(0).int32_value(scope)
    }
}

fn replace_single_section(
    scope: &mut v8::PinScope,
    table_id: u32,
    tag: &str,
    expected_iface: InterfaceId,
    val: v8::Local<v8::Value>,
    prop: &str,
) {
    if val.is_null_or_undefined() {
        let removed = with_dom_mut(scope, |dom| {
            let old = direct_children_with_tags(dom, table_id, &[tag])
                .first()
                .copied();
            if let Some(old_id) = old {
                dom.detach(NodeId::from_raw(old_id));
            }
            old
        })
        .flatten();
        if let Some(old_id) = removed {
            mark_children_and_maybe_style_dirty(scope, &[table_id], &[old_id], &[]);
        }
        return;
    }
    if !WebIdlStore::is_instance(scope, val, expected_iface) {
        throw_type_error(
            scope,
            &format!(
                "Failed to set the '{prop}' property on 'HTMLTableElement': value is not a valid element."
            ),
        );
        return;
    }
    let Some(new_id) = try_node_id(scope, val) else {
        return;
    };
    let is_correct_tag =
        with_dom(scope, |dom| tag_of(dom, new_id).as_deref() == Some(tag)).unwrap_or(false);
    if !is_correct_tag {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to set the '{prop}' property on 'HTMLTableElement': wrong element tag."
            ),
            "HierarchyRequestError",
        );
        return;
    }
    let creates_cycle = with_dom(scope, |dom| {
        dom.encloses(NodeId::from_raw(new_id), NodeId::from_raw(table_id))
    })
    .unwrap_or(false);
    if creates_cycle {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to set the '{prop}' property on 'HTMLTableElement': The new child element contains the parent."
            ),
            "HierarchyRequestError",
        );
        return;
    }
    let moved = with_dom_mut(scope, |dom| {
        let old = direct_children_with_tags(dom, table_id, &[tag])
            .first()
            .copied()
            .filter(|&o| o != new_id);
        let new_old_parent = dom
            .get(NodeId::from_raw(new_id))
            .and_then(|n| n.parent)
            .map(NodeId::to_raw);
        if let Some(old_id) = old {
            dom.detach(NodeId::from_raw(old_id));
        }
        dom.detach(NodeId::from_raw(new_id));
        let tbl = NodeId::from_raw(table_id);
        let new_nid = NodeId::from_raw(new_id);
        if tag == "caption" {
            if let Some(first) = dom.get(tbl).and_then(|n| n.first_child) {
                dom.insert_before(tbl, new_nid, first);
            } else {
                dom.append_child(tbl, new_nid);
            }
        } else {
            dom.append_child(tbl, new_nid);
        }
        (old, new_old_parent)
    });
    if let Some((old, new_old_parent)) = moved {
        match old {
            Some(old_id) => {
                mark_move_children_dirty(scope, new_old_parent, table_id, &[old_id], &[new_id]);
            }
            None => {
                mark_move_children_dirty(scope, new_old_parent, table_id, &[], &[new_id]);
            }
        }
    }
}

fn table_get_section<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    tag: &str,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let found = with_dom(scope, |dom| {
        direct_children_with_tags(dom, id, &[tag])
            .into_iter()
            .next()
    })
    .flatten();
    match found.and_then(|fid| wrap_node(scope, fid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn table_create_section<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    tag: &str,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let created = with_dom_mut(scope, |dom| {
        if let Some(&existing) = direct_children_with_tags(dom, id, &[tag]).first() {
            return (existing, false);
        }
        let nid = dom.create_element(QualName::with_ns(HTML_NS, tag), Vec::new());
        let tbl = NodeId::from_raw(id);
        if tag == "caption" {
            if let Some(first) = dom.get(tbl).and_then(|n| n.first_child) {
                dom.insert_before(tbl, nid, first);
            } else {
                dom.append_child(tbl, nid);
            }
        } else {
            dom.append_child(tbl, nid);
        }
        (nid.to_raw(), true)
    });
    if let Some((sid, inserted)) = created {
        if inserted {
            mark_children_and_maybe_style_dirty(scope, &[id], &[], &[sid]);
        }
        let iface = if tag == "caption" {
            InterfaceId::HtmlTableCaptionElement
        } else {
            InterfaceId::HtmlTableSectionElement
        };
        if let Some(obj) = wrap_table_el(scope, sid, iface) {
            rv.set(obj.into());
        }
    }
}

fn table_delete_section(scope: &mut v8::PinScope, args: &v8::FunctionCallbackArguments, tag: &str) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let removed = with_dom_mut(scope, |dom| {
        let existing = direct_children_with_tags(dom, id, &[tag]).first().copied();
        if let Some(eid) = existing {
            dom.detach(NodeId::from_raw(eid));
        }
        existing
    })
    .flatten();
    if let Some(eid) = removed {
        mark_children_and_maybe_style_dirty(scope, &[id], &[eid], &[]);
    }
}

fn tbl_get_caption<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    table_get_section(s, a, rv, "caption");
}
fn tbl_set_caption<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    replace_single_section(
        s,
        id,
        "caption",
        InterfaceId::HtmlTableCaptionElement,
        a.get(0),
        "caption",
    );
}
fn tbl_create_caption<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    table_create_section(s, a, rv, "caption");
}
fn tbl_delete_caption<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    table_delete_section(s, &a, "caption");
}

fn tbl_get_thead<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    table_get_section(s, a, rv, "thead");
}
fn tbl_set_thead<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    replace_single_section(
        s,
        id,
        "thead",
        InterfaceId::HtmlTableSectionElement,
        a.get(0),
        "tHead",
    );
}
fn tbl_create_thead<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    table_create_section(s, a, rv, "thead");
}
fn tbl_delete_thead<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    table_delete_section(s, &a, "thead");
}

fn tbl_get_tfoot<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    table_get_section(s, a, rv, "tfoot");
}
fn tbl_set_tfoot<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    replace_single_section(
        s,
        id,
        "tfoot",
        InterfaceId::HtmlTableSectionElement,
        a.get(0),
        "tFoot",
    );
}
fn tbl_create_tfoot<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    table_create_section(s, a, rv, "tfoot");
}
fn tbl_delete_tfoot<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    table_delete_section(s, &a, "tfoot");
}

fn tbl_get_tbodies<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let ids =
        with_dom(scope, |dom| direct_children_with_tags(dom, id, &["tbody"])).unwrap_or_default();
    if let Some(coll) = wrap_collection(scope, ids) {
        rv.set(coll.into());
    }
}

fn tbl_create_tbody<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let new_id = with_dom_mut(scope, |dom| {
        let tb = dom.create_element(QualName::with_ns(HTML_NS, "tbody"), Vec::new());
        dom.append_child(NodeId::from_raw(id), tb);
        tb.to_raw()
    });
    if let Some(nid) = new_id {
        mark_children_and_maybe_style_dirty(scope, &[id], &[], &[nid]);
        if let Some(obj) = wrap_table_el(scope, nid, InterfaceId::HtmlTableSectionElement) {
            rv.set(obj.into());
        }
    }
}

fn tbl_get_rows<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let ids = with_dom(scope, |dom| collect_table_rows(dom, id)).unwrap_or_default();
    if let Some(coll) = wrap_collection(scope, ids) {
        rv.set(coll.into());
    }
}

fn tbl_insert_row<'s>(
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
    let res = with_dom_mut(scope, |dom| -> Result<(u32, u32), String> {
        let rows = collect_table_rows(dom, id);
        let len = rows.len() as i32;
        if index < -1 || index > len {
            return Err(format!(
                "Failed to execute 'insertRow' on 'HTMLTableElement': The index provided ({index}) is greater than the number of rows in the table ({len})."
            ));
        }
        let tr = dom.create_element(QualName::with_ns(HTML_NS, "tr"), Vec::new());
        let dirty_parent = if rows.is_empty() {
            let tbodies = direct_children_with_tags(dom, id, &["tbody"]);
            let (parent, dirty) = if let Some(&tb) = tbodies.last() {
                (NodeId::from_raw(tb), tb)
            } else {
                let tb = dom.create_element(QualName::with_ns(HTML_NS, "tbody"), Vec::new());
                dom.append_child(NodeId::from_raw(id), tb);
                (tb, id)
            };
            dom.append_child(parent, tr);
            dirty
        } else if index == -1 || index == len {
            let last_row = NodeId::from_raw(*rows.last().unwrap_or(&id));
            let parent = dom
                .get(last_row)
                .and_then(|n| n.parent)
                .unwrap_or(NodeId::from_raw(id));
            dom.append_child(parent, tr);
            parent.to_raw()
        } else {
            let ref_row = NodeId::from_raw(rows[index as usize]);
            let parent = dom
                .get(ref_row)
                .and_then(|n| n.parent)
                .unwrap_or(NodeId::from_raw(id));
            dom.insert_before(parent, tr, ref_row);
            parent.to_raw()
        };
        Ok((tr.to_raw(), dirty_parent))
    });
    match res {
        Some(Ok((tr_id, dirty_parent))) => {
            mark_children_and_maybe_style_dirty(scope, &[dirty_parent], &[], &[tr_id]);
            if let Some(obj) = wrap_table_el(scope, tr_id, InterfaceId::HtmlTableRowElement) {
                rv.set(obj.into());
            }
        }
        Some(Err(msg)) => throw_dom_exception(scope, &msg, "IndexSizeError"),
        None => {}
    }
}

fn tbl_delete_row<'s>(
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
            "Failed to execute 'deleteRow' on 'HTMLTableElement': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(index) = args.get(0).int32_value(scope) else {
        return;
    };
    let res = with_dom_mut(scope, |dom| -> Result<(u32, u32), String> {
        let rows = collect_table_rows(dom, id);
        let len = rows.len() as i32;
        if index < -1 || index >= len || (index == -1 && rows.is_empty()) {
            return Err(format!(
                "Failed to execute 'deleteRow' on 'HTMLTableElement': The index provided ({index}) is greater than the number of rows in the table ({len})."
            ));
        }
        let target = if index == -1 {
            rows[rows.len() - 1]
        } else {
            rows[index as usize]
        };
        let parent_id = dom
            .get(NodeId::from_raw(target))
            .and_then(|n| n.parent)
            .map_or(id, NodeId::to_raw);
        dom.detach(NodeId::from_raw(target));
        Ok((parent_id, target))
    });
    match res {
        Some(Ok((parent_id, target))) => {
            mark_children_and_maybe_style_dirty(scope, &[parent_id], &[target], &[]);
        }
        Some(Err(msg)) => throw_dom_exception(scope, &msg, "IndexSizeError"),
        None => {}
    }
}

/// Register native `HTMLTableElement`, `HTMLTableCaptionElement`, and
/// `HTMLTableColElement`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlTableElement)
        .inherit(InterfaceId::HtmlElement)
        .getter_setter("caption", tbl_get_caption, tbl_set_caption)
        .method("createCaption", tbl_create_caption, 0)
        .method("deleteCaption", tbl_delete_caption, 0)
        .getter_setter("tHead", tbl_get_thead, tbl_set_thead)
        .method("createTHead", tbl_create_thead, 0)
        .method("deleteTHead", tbl_delete_thead, 0)
        .getter_setter("tFoot", tbl_get_tfoot, tbl_set_tfoot)
        .method("createTFoot", tbl_create_tfoot, 0)
        .method("deleteTFoot", tbl_delete_tfoot, 0)
        .getter("tBodies", tbl_get_tbodies)
        .method("createTBody", tbl_create_tbody, 0)
        .getter("rows", tbl_get_rows)
        .method("insertRow", tbl_insert_row, 0)
        .method("deleteRow", tbl_delete_row, 1)
        .reflect_attrs(&[
            ReflectAttr::str("align"),
            ReflectAttr::str("border"),
            ReflectAttr::str("frame"),
            ReflectAttr::str("rules"),
            ReflectAttr::str("summary"),
            ReflectAttr::str("width"),
            ReflectAttr::str_attr("bgColor", "bgcolor"),
            ReflectAttr::str_attr("cellPadding", "cellpadding"),
            ReflectAttr::str_attr("cellSpacing", "cellspacing"),
        ])
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlTableCaptionElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[ReflectAttr::str("align")])
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlTableColElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::pos_ulong("span", "span", 1),
            ReflectAttr::str("align"),
            ReflectAttr::str_attr("ch", "char"),
            ReflectAttr::str_attr("chOff", "charoff"),
            ReflectAttr::str_attr("vAlign", "valign"),
            ReflectAttr::str("width"),
        ])
        .finish();
}
