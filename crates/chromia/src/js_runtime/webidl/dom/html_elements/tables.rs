//! Native V8 WHATWG HTML §4.9 Table element interfaces (`HTMLTableElement`,
//! `HTMLTableCaptionElement`, `HTMLTableColElement`) and shared table DOM
//! helpers used by `table_rows.rs`.

use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{InterfaceBuilder, ReflectAttr};
use crate::js_runtime::webidl::collections::new_html_collection;
use crate::js_runtime::webidl::dom::arena_ops::{child_element_ids, with_dom};
use crate::js_runtime::webidl::dom::node_mutations::{
    insert, insert_new, new_element, next_of, parent_of, remove,
};
use crate::js_runtime::webidl::dom::placement::Call;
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

/// The first `<caption>`, `<thead>` or `<tfoot>` of a table.
fn first_child_with_tag(scope: &v8::PinScope, table: u32, tag: &str) -> Option<u32> {
    with_dom(scope, |dom| {
        let children = direct_children_with_tags(dom, table, &[tag]);
        children.first().copied()
    })?
}

/// The child of a table that comes after its `<caption>`, `<thead>` or
/// `<tfoot>`, which is not there yet.
fn child_after(scope: &v8::PinScope, table: u32, tag: &str) -> Option<u32> {
    with_dom(scope, |dom| {
        let is_before = |child: &NodeId| {
            let tag = tag_of(dom, child.to_raw());
            matches!(tag.as_deref(), Some("caption" | "colgroup"))
        };
        let children = dom.children(NodeId::from_raw(table));
        let next = match tag {
            "caption" => children.first(),
            "thead" => {
                let is_element =
                    |child: &&NodeId| dom.get(**child).is_some_and(|node| node.is_element());
                let mut elements = children.iter().filter(is_element);
                elements.find(|child| !is_before(child))
            }
            _ => None,
        };
        next.map(|child| child.to_raw())
    })?
}

/// `table.caption = …`, `table.tHead = …`, `table.tFoot = …`
fn table_set_section(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    property: &'static str,
    interface: InterfaceId,
) {
    let Some(table) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let call = Call::setter("HTMLTableElement", property);
    let tag = property.to_ascii_lowercase();
    let value = args.get(0);
    let new = if value.is_null_or_undefined() {
        None
    } else if WebIdlStore::is_instance(scope, value, interface) {
        try_node_id(scope, value)
    } else {
        let name = match interface {
            InterfaceId::HtmlTableCaptionElement => "HTMLTableCaptionElement",
            _ => "HTMLTableSectionElement",
        };
        call.throw_type_error(scope, &format!("Failed to convert value to '{name}'."));
        return;
    };
    let new_tag = new.and_then(|new| with_dom(scope, |dom| tag_of(dom, new))?);
    if new.is_some() && new_tag.as_deref() != Some(tag.as_str()) {
        let reason = format!("Not a {tag} element.");
        call.throw(scope, "HierarchyRequestError", &reason);
        return;
    }
    if let Some(old) = first_child_with_tag(scope, table, &tag) {
        remove(scope, old);
    }
    if let Some(new) = new {
        let next = child_after(scope, table, &tag);
        insert(scope, table, new, next, call);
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
    let found = first_child_with_tag(scope, id, tag);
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
    let section = first_child_with_tag(scope, id, tag).or_else(|| {
        let next = child_after(scope, id, tag);
        insert_new(scope, id, tag, next)
    });
    let iface = if tag == "caption" {
        InterfaceId::HtmlTableCaptionElement
    } else {
        InterfaceId::HtmlTableSectionElement
    };
    if let Some(section) = section.and_then(|section| wrap_table_el(scope, section, iface)) {
        rv.set(section.into());
    }
}

fn table_delete_section(scope: &mut v8::PinScope, args: &v8::FunctionCallbackArguments, tag: &str) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if let Some(section) = first_child_with_tag(scope, id, tag) {
        remove(scope, section);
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
    table_set_section(s, &a, "caption", InterfaceId::HtmlTableCaptionElement);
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
    table_set_section(s, &a, "tHead", InterfaceId::HtmlTableSectionElement);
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
    table_set_section(s, &a, "tFoot", InterfaceId::HtmlTableSectionElement);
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
    let bodies =
        with_dom(scope, |dom| direct_children_with_tags(dom, id, &["tbody"])).unwrap_or_default();
    let next = bodies.last().and_then(|&body| next_of(scope, body));
    if let Some(body) = insert_new(scope, id, "tbody", next)
        && let Some(obj) = wrap_table_el(scope, body, InterfaceId::HtmlTableSectionElement)
    {
        rv.set(obj.into());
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
    let call = Call::method("HTMLTableElement", "insertRow");
    let rows = with_dom(scope, |dom| collect_table_rows(dom, id)).unwrap_or_default();
    if !table_has_row(scope, index, rows.len() + 1, rows.len(), call) {
        return;
    }
    let next = usize::try_from(index)
        .ok()
        .and_then(|index| rows.get(index));
    let parent = next
        .or(rows.last())
        .and_then(|&row| parent_of(scope, row))
        .or_else(|| {
            let bodies = with_dom(scope, |dom| direct_children_with_tags(dom, id, &["tbody"]));
            bodies?.last().copied()
        });
    let row = match parent {
        Some(parent) => insert_new(scope, parent, "tr", next.copied()),
        None => insert_body_with_row(scope, id),
    };
    if let Some(row) =
        row.and_then(|row| wrap_table_el(scope, row, InterfaceId::HtmlTableRowElement))
    {
        rv.set(row.into());
    }
}

/// Put a `<tbody>` with a row into a table without rows. Returns the row.
fn insert_body_with_row(scope: &mut v8::PinScope, table: u32) -> Option<u32> {
    let call = Call::method("HTMLTableElement", "insertRow");
    let body = new_element(scope, "tbody")?;
    let row = new_element(scope, "tr")?;
    insert(scope, body, row, None, call);
    insert(scope, table, body, None, call);
    Some(row)
}

/// Whether a table has a place for `index`, one of `count`, or -1 for the last
/// one. Throws if not.
fn table_has_row(
    scope: &mut v8::PinScope,
    index: i32,
    count: usize,
    rows: usize,
    call: Call,
) -> bool {
    let reason = if index < -1 {
        format!("The index provided ({index}) is less than the minimum bound (-1).")
    } else if usize::try_from(index).is_ok_and(|index| index >= count) {
        format!(
            "The index provided ({index}) is greater than the number of rows in the table ({rows})."
        )
    } else {
        return true;
    };
    call.throw(scope, "IndexSizeError", &reason);
    false
}

fn tbl_delete_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let call = Call::method("HTMLTableElement", "deleteRow");
    if !call.has_args(scope, &args, 1) {
        return;
    }
    let Some(index) = args.get(0).int32_value(scope) else {
        return;
    };
    let rows = with_dom(scope, |dom| collect_table_rows(dom, id)).unwrap_or_default();
    if table_has_row(scope, index, rows.len(), rows.len(), call)
        && let Some(row) = item_at(&rows, index)
    {
        remove(scope, row);
    }
}

/// The item `index`, or the last one for -1.
pub(super) fn item_at(items: &[u32], index: i32) -> Option<u32> {
    match usize::try_from(index) {
        Ok(index) => items.get(index).copied(),
        Err(_) => items.last().copied(),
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
