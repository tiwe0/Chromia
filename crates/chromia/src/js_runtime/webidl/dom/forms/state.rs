//! Per-isolate transient form control state (`FormControlStore`), DOM tree
//! queries for form ownership / listed controls / options / labels, and live
//! input/option/textarea value & checkedness helpers.
//!
//! **GC Safety Invariant**: `FormControlStore` holds ONLY pure-POD Rust data
//! (`HashMap<u32, ...>`). Zero `v8::Global` handles anywhere.

use crate::dom::walk::Edge;
use crate::dom::{Dom, ElementData, NodeId};
use crate::js_runtime::webidl::collections::new_node_list;
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, has_attr, with_dom};
use crate::js_runtime::webidl::dom::wrapper::wrap_node;
use deno_core::v8;
use std::collections::HashMap;

/// Per-isolate transient form control values, checkedness, selection ranges,
/// option selectedness, and custom validity messages (cleared on warm reuse).
#[derive(Default)]
pub(crate) struct FormControlStore {
    pub dirty_values: HashMap<u32, String>,
    pub dirty_checked: HashMap<u32, bool>,
    pub indeterminate: HashMap<u32, bool>,
    pub selection: HashMap<u32, (u32, u32, &'static str)>,
    pub option_selected: HashMap<u32, bool>,
    pub custom_validity: HashMap<u32, String>,
}

impl FormControlStore {
    pub fn ensure(scope: &mut v8::PinScope) {
        if scope.get_slot::<Self>().is_none() {
            scope.set_slot(Self::default());
        }
    }

    pub fn clear(scope: &mut v8::PinScope) {
        if let Some(s) = scope.get_slot_mut::<Self>() {
            s.dirty_values.clear();
            s.dirty_checked.clear();
            s.indeterminate.clear();
            s.selection.clear();
            s.option_selected.clear();
            s.custom_validity.clear();
        }
    }
}

/// Give copies of form fields the text and the check marks that the user or a
/// script gave the originals. `fields` holds each one with its copy.
pub(crate) fn copy_what_was_typed(scope: &mut v8::PinScope, fields: &[(u32, u32)]) {
    let Some(store) = scope.get_slot_mut::<FormControlStore>() else {
        return;
    };
    for &(field, copy) in fields {
        if let Some(value) = store.dirty_values.get(&field).cloned() {
            store.dirty_values.insert(copy, value);
        }
        for marks in [&mut store.dirty_checked, &mut store.indeterminate] {
            if let Some(mark) = marks.get(&field).copied() {
                marks.insert(copy, mark);
            }
        }
    }
}

pub(crate) fn tag_lower_of(dom: &Dom, id: u32) -> Option<String> {
    dom.get(NodeId::from_raw(id))?
        .as_element()
        .map(|e| e.name.local.to_ascii_lowercase())
}

pub(crate) fn is_listed_form_tag(tag: &str) -> bool {
    matches!(
        tag,
        "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea"
    )
}

pub(crate) fn is_labelable_tag(dom: &Dom, id: u32) -> bool {
    let Some(tag) = tag_lower_of(dom, id) else {
        return false;
    };
    match tag.as_str() {
        "button" | "meter" | "output" | "progress" | "select" | "textarea" => true,
        "input" => !get_attr(dom, id, "type").is_some_and(|t| t.eq_ignore_ascii_case("hidden")),
        _ => false,
    }
}

/// Find the root of `id`'s tree (Document, ShadowRoot, or highest ancestor).
pub(crate) fn tree_root_of(dom: &Dom, id: u32) -> NodeId {
    let mut cur = NodeId::from_raw(id);
    for _ in 0..512 {
        match dom.get(cur).and_then(|n| n.parent) {
            Some(p) => cur = p,
            None => break,
        }
    }
    cur
}

pub(crate) fn find_first_element_by_id(dom: &Dom, root: NodeId, target_id: &str) -> Option<u32> {
    if target_id.is_empty() {
        return None;
    }
    let mut stack = vec![root];
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > 100_000 {
            break;
        }
        if let Some(el) = dom.get(nid).and_then(|n| n.as_element())
            && el.attribute("id") == Some(target_id)
        {
            return Some(nid.to_raw());
        }
        for kid in dom.children(nid).into_iter().rev() {
            stack.push(kid);
        }
    }
    None
}

/// Resolve the form owner of a form-associated element (`form="id"` attribute
/// first, falling back to nearest ancestor `<form>`).
pub(crate) fn find_form_owner_in_dom(dom: &Dom, id: u32) -> Option<u32> {
    if let Some(form_attr) = get_attr(dom, id, "form")
        && !form_attr.is_empty()
    {
        let root = tree_root_of(dom, id);
        if let Some(target) = find_first_element_by_id(dom, root, &form_attr)
            && tag_lower_of(dom, target).as_deref() == Some("form")
        {
            return Some(target);
        }
        return None;
    }
    let mut cur = dom.get(NodeId::from_raw(id)).and_then(|n| n.parent);
    for _ in 0..256 {
        let Some(nid) = cur else { break };
        if tag_lower_of(dom, nid.to_raw()).as_deref() == Some("form") {
            return Some(nid.to_raw());
        }
        cur = dom.get(nid).and_then(|n| n.parent);
    }
    None
}

/// Collect all listed form elements owned by `form_id` in tree order.
pub(crate) fn collect_form_listed_ids_in_dom(dom: &Dom, form_id: u32) -> Vec<u32> {
    let form_html_id = get_attr(dom, form_id, "id").filter(|s| !s.is_empty());
    let root = if form_html_id.is_some() {
        tree_root_of(dom, form_id)
    } else {
        NodeId::from_raw(form_id)
    };
    let mut out = Vec::new();
    let mut stack = vec![root];
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > 100_000 {
            break;
        }
        let raw = nid.to_raw();
        if raw != form_id
            && let Some(tag) = tag_lower_of(dom, raw)
            && is_listed_form_tag(&tag)
            && !(tag == "input"
                && get_attr(dom, raw, "type").is_some_and(|t| t.eq_ignore_ascii_case("image")))
            && find_form_owner_in_dom(dom, raw) == Some(form_id)
        {
            out.push(raw);
        }
        for kid in dom.children(nid).into_iter().rev() {
            stack.push(kid);
        }
    }
    out
}

pub(crate) fn collect_form_listed_ids(scope: &v8::PinScope, form_id: u32) -> Vec<u32> {
    with_dom(scope, |dom| collect_form_listed_ids_in_dom(dom, form_id)).unwrap_or_default()
}

pub(crate) fn collect_select_option_ids_in_dom(dom: &Dom, select_id: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for kid in dom.children(NodeId::from_raw(select_id)) {
        match tag_lower_of(dom, kid.to_raw()).as_deref() {
            Some("option") => out.push(kid.to_raw()),
            Some("optgroup") => {
                for gkid in dom.children(kid) {
                    if tag_lower_of(dom, gkid.to_raw()).as_deref() == Some("option") {
                        out.push(gkid.to_raw());
                    }
                }
            }
            _ => {}
        }
    }
    out
}

pub(crate) fn collect_select_option_ids(scope: &v8::PinScope, select_id: u32) -> Vec<u32> {
    with_dom(scope, |dom| {
        collect_select_option_ids_in_dom(dom, select_id)
    })
    .unwrap_or_default()
}

pub(crate) fn first_labelable_descendant(dom: &Dom, label_id: NodeId) -> Option<u32> {
    let mut stack: Vec<NodeId> = dom.children(label_id).into_iter().rev().collect();
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > 20_000 {
            break;
        }
        if is_labelable_tag(dom, nid.to_raw()) {
            return Some(nid.to_raw());
        }
        for kid in dom.children(nid).into_iter().rev() {
            stack.push(kid);
        }
    }
    None
}

pub(crate) fn labels_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctrl_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let ids = with_dom(scope, |dom| {
        if !is_labelable_tag(dom, ctrl_id) {
            return Vec::new();
        }
        let ctrl_html_id = get_attr(dom, ctrl_id, "id").filter(|s| !s.is_empty());
        let root = tree_root_of(dom, ctrl_id);
        let mut out = Vec::new();
        let mut stack = vec![root];
        let mut visited = 0usize;
        while let Some(nid) = stack.pop() {
            visited += 1;
            if visited > 100_000 {
                break;
            }
            let raw = nid.to_raw();
            if tag_lower_of(dom, raw).as_deref() == Some("label") {
                if let Some(for_attr) = get_attr(dom, raw, "for") {
                    if ctrl_html_id.as_deref() == Some(for_attr.as_str()) {
                        out.push(raw);
                    }
                } else if first_labelable_descendant(dom, nid) == Some(ctrl_id) {
                    out.push(raw);
                }
            }
            for kid in dom.children(nid).into_iter().rev() {
                stack.push(kid);
            }
        }
        out
    })
    .unwrap_or_default();
    let wrapped: Vec<v8::Local<v8::Value>> = ids
        .into_iter()
        .filter_map(|id| wrap_node(scope, id).map(Into::into))
        .collect();
    new_node_list(scope, &wrapped)
}

pub(crate) fn normalize_input_type(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "hidden" => "hidden",
        "search" => "search",
        "tel" => "tel",
        "url" => "url",
        "email" => "email",
        "password" => "password",
        "date" => "date",
        "month" => "month",
        "week" => "week",
        "time" => "time",
        "datetime-local" => "datetime-local",
        "number" => "number",
        "range" => "range",
        "color" => "color",
        "checkbox" => "checkbox",
        "radio" => "radio",
        "file" => "file",
        "submit" => "submit",
        "image" => "image",
        "reset" => "reset",
        "button" => "button",
        _ => "text",
    }
}

pub(crate) fn input_type_of(scope: &v8::PinScope, id: u32) -> &'static str {
    with_dom(scope, |dom| {
        get_attr(dom, id, "type")
            .as_deref()
            .map(normalize_input_type)
            .unwrap_or("text")
    })
    .unwrap_or("text")
}

pub(crate) fn get_input_value(scope: &v8::PinScope, id: u32) -> String {
    if let Some(dirty) = scope
        .get_slot::<FormControlStore>()
        .and_then(|s| s.dirty_values.get(&id).cloned())
    {
        return dirty;
    }
    let ty = input_type_of(scope, id);
    if ty == "file" {
        return String::new();
    }
    if let Some(attr) = with_dom(scope, |dom| get_attr(dom, id, "value")).flatten() {
        return attr;
    }
    if ty == "checkbox" || ty == "radio" {
        "on".to_string()
    } else {
        String::new()
    }
}

pub(crate) fn is_input_checked(scope: &v8::PinScope, id: u32) -> bool {
    if let Some(&b) = scope
        .get_slot::<FormControlStore>()
        .and_then(|s| s.dirty_checked.get(&id))
    {
        return b;
    }
    with_dom(scope, |dom| has_attr(dom, id, "checked")).unwrap_or(false)
}

pub(crate) fn set_input_checked(scope: &mut v8::PinScope, id: u32, checked: bool) {
    FormControlStore::ensure(scope);
    if checked && input_type_of(scope, id) == "radio" {
        let siblings = with_dom(scope, |dom| {
            let name = get_attr(dom, id, "name").filter(|s| !s.is_empty())?;
            let owner = find_form_owner_in_dom(dom, id);
            let root = owner
                .map(NodeId::from_raw)
                .unwrap_or_else(|| tree_root_of(dom, id));
            let mut out = Vec::new();
            let mut stack = vec![root];
            let mut visited = 0usize;
            while let Some(nid) = stack.pop() {
                visited += 1;
                if visited > 100_000 {
                    break;
                }
                let raw = nid.to_raw();
                if raw != id
                    && tag_lower_of(dom, raw).as_deref() == Some("input")
                    && get_attr(dom, raw, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio"))
                    && get_attr(dom, raw, "name").as_deref() == Some(name.as_str())
                    && find_form_owner_in_dom(dom, raw) == owner
                {
                    out.push(raw);
                }
                for kid in dom.children(nid).into_iter().rev() {
                    stack.push(kid);
                }
            }
            Some(out)
        })
        .flatten()
        .unwrap_or_default();
        if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
            for sib in siblings {
                s.dirty_checked.insert(sib, false);
            }
        }
    }
    if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
        s.dirty_checked.insert(id, checked);
    }
}

/// The text of an option, without the code of scripts in it.
pub(crate) fn option_text_in_dom(dom: &Dom, id: u32) -> String {
    let mut text = String::new();
    let mut edges = dom.edges(NodeId::from_raw(id));
    while let Some(edge) = edges.next() {
        let Edge::Open(node) = edge else {
            continue;
        };
        if node.as_element().is_some_and(ElementData::is_script) {
            edges.skip_children();
        }
        text += node.as_text().unwrap_or_default();
    }
    collapse_spaces(&text)
}

/// `text` without white space at its ends, and with one space for each other.
pub(crate) fn collapse_spaces(text: &str) -> String {
    text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn option_value_in_dom(dom: &Dom, id: u32) -> String {
    get_attr(dom, id, "value").unwrap_or_else(|| option_text_in_dom(dom, id))
}

pub(crate) fn is_option_selected(scope: &v8::PinScope, id: u32) -> bool {
    if let Some(&b) = scope
        .get_slot::<FormControlStore>()
        .and_then(|s| s.option_selected.get(&id))
    {
        return b;
    }
    with_dom(scope, |dom| has_attr(dom, id, "selected")).unwrap_or(false)
}

pub(crate) fn owning_select_of(dom: &Dom, opt_id: u32) -> Option<u32> {
    let parent = dom.get(NodeId::from_raw(opt_id))?.parent?;
    match tag_lower_of(dom, parent.to_raw()).as_deref() {
        Some("select") => Some(parent.to_raw()),
        Some("optgroup") => {
            let gp = dom.get(parent)?.parent?;
            (tag_lower_of(dom, gp.to_raw()).as_deref() == Some("select")).then(|| gp.to_raw())
        }
        _ => None,
    }
}

pub(crate) fn set_option_selected(scope: &mut v8::PinScope, opt_id: u32, selected: bool) {
    FormControlStore::ensure(scope);
    if selected {
        let single_select_siblings = with_dom(scope, |dom| {
            let sel_id = owning_select_of(dom, opt_id)?;
            if has_attr(dom, sel_id, "multiple") {
                return None;
            }
            Some(collect_select_option_ids_in_dom(dom, sel_id))
        })
        .flatten();
        if let Some(sibs) = single_select_siblings
            && let Some(s) = scope.get_slot_mut::<FormControlStore>()
        {
            for sid in sibs {
                if sid != opt_id {
                    s.option_selected.insert(sid, false);
                }
            }
        }
    }
    if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
        s.option_selected.insert(opt_id, selected);
    }
}

pub(crate) fn get_textarea_value(scope: &v8::PinScope, id: u32) -> String {
    if let Some(dirty) = scope
        .get_slot::<FormControlStore>()
        .and_then(|s| s.dirty_values.get(&id).cloned())
    {
        return dirty;
    }
    with_dom(scope, |dom| dom.child_text(NodeId::from_raw(id))).unwrap_or_default()
}

pub(crate) fn select_selected_index(scope: &v8::PinScope, select_id: u32) -> i32 {
    let opts = collect_select_option_ids(scope, select_id);
    if opts.is_empty() {
        return -1;
    }
    let is_multiple = with_dom(scope, |dom| has_attr(dom, select_id, "multiple")).unwrap_or(false);
    if is_multiple {
        for (i, &oid) in opts.iter().enumerate() {
            if is_option_selected(scope, oid) {
                return i as i32;
            }
        }
        return -1;
    }
    // WHATWG HTML §4.10.7: in a non-multiple <select>, if multiple <option>s
    // have selectedness = true, the LAST one wins.
    for (i, &oid) in opts.iter().enumerate().rev() {
        if is_option_selected(scope, oid) {
            return i as i32;
        }
    }
    let any_explicitly_cleared = scope
        .get_slot::<FormControlStore>()
        .is_some_and(|s| opts.iter().any(|id| s.option_selected.contains_key(id)));
    if !any_explicitly_cleared { 0 } else { -1 }
}
