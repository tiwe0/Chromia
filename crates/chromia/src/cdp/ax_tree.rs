//! Native Accessibility Tree builder (`Accessibility.getFullAXTree` and
//! `Accessibility.queryAXTree`) backed directly by Chromia's DOM arena.
//!
//! Produces clean semantic WAI-ARIA role/name/value/properties trees for
//! Playwright ARIA snapshots and AI browser agents (e.g. Stagehand).

use std::collections::HashMap;

use deno_core::v8;
use serde_json::Value;

use crate::cdp::dom_geom::resolve_raw_node_id;
use crate::cdp::types::{AXNode, AXProperty, AXValue};
use crate::dom::Dom;
use crate::dom::node::{ElementData, NodeData, NodeId};
use crate::dom_text::{has_hidden_or_display_none, is_skipped_tag};
use crate::host::HostError;
use crate::js_runtime::webidl::builder::{get_prop, to_rust_string};
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, with_dom};
use crate::js_runtime::webidl::dom::wrapper::{DomWrapperCache, wrap_node};
use crate::page::Page;

const MAX_AX_NODES: usize = 8_192;

fn ax_str(ty: &str, val: impl Into<String>) -> AXValue {
    AXValue {
        r#type: ty.to_string(),
        value: Some(Value::String(val.into())),
    }
}

fn ax_bool(val: bool) -> AXValue {
    AXValue {
        r#type: "boolean".to_string(),
        value: Some(Value::Bool(val)),
    }
}

fn ax_int(val: i64) -> AXValue {
    AXValue {
        r#type: "integer".to_string(),
        value: Some(Value::Number(val.into())),
    }
}

/// Compute implicit WAI-ARIA role and optional heading level from an element.
fn compute_role(el: &ElementData) -> (&'static str, Option<i64>) {
    if let Some(explicit) = el
        .attrs
        .iter()
        .find(|a| a.name.local.eq_ignore_ascii_case("role"))
        .map(|a| a.value.trim())
        .filter(|s| !s.is_empty())
    {
        let first = explicit.split_whitespace().next().unwrap_or("");
        return (leak_or_map_role(first), None);
    }

    let tag = el.name.local.to_ascii_lowercase();
    match tag.as_str() {
        "h1" => ("heading", Some(1)),
        "h2" => ("heading", Some(2)),
        "h3" => ("heading", Some(3)),
        "h4" => ("heading", Some(4)),
        "h5" => ("heading", Some(5)),
        "h6" => ("heading", Some(6)),
        "a" => {
            if el
                .attrs
                .iter()
                .any(|a| a.name.local.eq_ignore_ascii_case("href"))
            {
                ("link", None)
            } else {
                ("generic", None)
            }
        }
        "button" | "summary" => ("button", None),
        "input" => {
            let ty = el
                .attrs
                .iter()
                .find(|a| a.name.local.eq_ignore_ascii_case("type"))
                .map(|a| a.value.trim().to_ascii_lowercase())
                .unwrap_or_else(|| "text".to_string());
            match ty.as_str() {
                "button" | "submit" | "reset" | "image" => ("button", None),
                "checkbox" => ("checkbox", None),
                "radio" => ("radio", None),
                "search" => ("searchbox", None),
                "number" => ("spinbutton", None),
                "range" => ("slider", None),
                "hidden" => ("none", None),
                _ => ("textbox", None),
            }
        }
        "textarea" => ("textbox", None),
        "select" => {
            let mult = el
                .attrs
                .iter()
                .any(|a| a.name.local.eq_ignore_ascii_case("multiple"));
            if mult {
                ("listbox", None)
            } else {
                ("combobox", None)
            }
        }
        "option" => ("option", None),
        "nav" => ("navigation", None),
        "main" => ("main", None),
        "header" => ("banner", None),
        "footer" => ("contentinfo", None),
        "aside" => ("complementary", None),
        "form" => ("form", None),
        "ul" | "ol" => ("list", None),
        "li" => ("listitem", None),
        "table" => ("table", None),
        "tr" => ("row", None),
        "td" => ("cell", None),
        "th" => ("columnheader", None),
        "img" => ("img", None),
        "dialog" => ("dialog", None),
        "section" | "article" => ("region", None),
        "p" => ("paragraph", None),
        "hr" => ("separator", None),
        "label" => ("LabelText", None),
        _ => ("generic", None),
    }
}

fn leak_or_map_role(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "alert" => "alert",
        "alertdialog" => "alertdialog",
        "application" => "application",
        "article" => "article",
        "banner" => "banner",
        "button" => "button",
        "cell" => "cell",
        "checkbox" => "checkbox",
        "columnheader" => "columnheader",
        "combobox" => "combobox",
        "complementary" => "complementary",
        "contentinfo" => "contentinfo",
        "dialog" => "dialog",
        "document" => "document",
        "form" => "form",
        "grid" => "grid",
        "gridcell" => "gridcell",
        "group" => "group",
        "heading" => "heading",
        "img" | "image" => "img",
        "link" => "link",
        "list" => "list",
        "listbox" => "listbox",
        "listitem" => "listitem",
        "log" => "log",
        "main" => "main",
        "menu" => "menu",
        "menubar" => "menubar",
        "menuitem" => "menuitem",
        "menuitemcheckbox" => "menuitemcheckbox",
        "menuitemradio" => "menuitemradio",
        "navigation" => "navigation",
        "none" | "presentation" => "none",
        "option" => "option",
        "paragraph" => "paragraph",
        "progressbar" => "progressbar",
        "radio" => "radio",
        "radiogroup" => "radiogroup",
        "region" => "region",
        "row" => "row",
        "rowgroup" => "rowgroup",
        "rowheader" => "rowheader",
        "search" => "search",
        "searchbox" => "searchbox",
        "separator" => "separator",
        "slider" => "slider",
        "spinbutton" => "spinbutton",
        "status" => "status",
        "switch" => "switch",
        "tab" => "tab",
        "table" => "table",
        "tablist" => "tablist",
        "tabpanel" => "tabpanel",
        "textbox" => "textbox",
        "toolbar" => "toolbar",
        "tooltip" => "tooltip",
        "tree" => "tree",
        "treeitem" => "treeitem",
        _ => "generic",
    }
}

fn collect_text_trimmed(dom: &Dom, root: NodeId, limit: usize) -> String {
    let mut out = String::new();
    let mut stack = vec![root];
    let mut steps = 0usize;
    while let Some(nid) = stack.pop() {
        steps += 1;
        if steps > 4096 || out.len() >= limit {
            break;
        }
        let Some(node) = dom.get(nid) else { continue };
        match &node.data {
            NodeData::Text(t) => {
                for word in t.split_whitespace() {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(word);
                    if out.len() >= limit {
                        break;
                    }
                }
            }
            NodeData::Element(el) => {
                if is_skipped_tag(&el.name.local) || has_hidden_or_display_none(el) {
                    continue;
                }
                let mut child = node.last_child;
                while let Some(cid) = child {
                    stack.push(cid);
                    child = dom.get(cid).and_then(|n| n.prev_sibling);
                }
            }
            _ => {}
        }
    }
    out
}

fn build_label_map(dom: &Dom) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut stack = vec![NodeId::DOCUMENT];
    let mut steps = 0usize;
    while let Some(nid) = stack.pop() {
        steps += 1;
        if steps > 50_000 {
            break;
        }
        let Some(node) = dom.get(nid) else { continue };
        if let Some(el) = node.as_element()
            && el.name.local.eq_ignore_ascii_case("label")
            && let Some(for_id) = get_attr(dom, nid.to_raw(), "for")
            && !for_id.trim().is_empty()
        {
            let text = collect_text_trimmed(dom, nid, 512);
            if !text.is_empty() {
                map.entry(for_id.trim().to_string()).or_insert(text);
            }
        }
        let mut child = node.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|n| n.prev_sibling);
        }
    }
    map
}

fn compute_accessible_name(
    dom: &Dom,
    nid: NodeId,
    el: &ElementData,
    labels: &HashMap<String, String>,
) -> String {
    let raw = nid.to_raw();
    if let Some(al) = get_attr(dom, raw, "aria-label").filter(|s| !s.trim().is_empty()) {
        return al.trim().to_string();
    }
    if let Some(lb) = get_attr(dom, raw, "aria-labelledby").filter(|s| !s.trim().is_empty()) {
        let mut parts = Vec::new();
        for ref_id in lb.split_whitespace() {
            if let Some(ref_nid) = dom.find_element_by_id_in_root(NodeId::DOCUMENT, ref_id) {
                let text = collect_text_trimmed(dom, ref_nid, 512);
                if !text.is_empty() {
                    parts.push(text);
                }
            }
        }
        if !parts.is_empty() {
            return parts.join(" ");
        }
    }
    if let Some(id_attr) = get_attr(dom, raw, "id")
        && let Some(label_text) = labels.get(id_attr.trim())
    {
        return label_text.clone();
    }
    if let Some(alt) = get_attr(dom, raw, "alt").filter(|s| !s.trim().is_empty()) {
        return alt.trim().to_string();
    }
    if let Some(ph) = get_attr(dom, raw, "placeholder").filter(|s| !s.trim().is_empty()) {
        return ph.trim().to_string();
    }
    if let Some(title) = get_attr(dom, raw, "title").filter(|s| !s.trim().is_empty()) {
        return title.trim().to_string();
    }
    let tag = el.name.local.to_ascii_lowercase();
    if tag == "input"
        && let Some(val) = get_attr(dom, raw, "value").filter(|s| !s.trim().is_empty())
    {
        let ty = get_attr(dom, raw, "type")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(ty.as_str(), "button" | "submit" | "reset") {
            return val.trim().to_string();
        }
    }
    if matches!(
        tag.as_str(),
        "button"
            | "a"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "option"
            | "summary"
            | "th"
            | "label"
    ) {
        return collect_text_trimmed(dom, nid, 512);
    }
    String::new()
}

fn is_ax_hidden(dom: &Dom, nid: NodeId, el: &ElementData) -> bool {
    if is_skipped_tag(&el.name.local) || has_hidden_or_display_none(el) {
        return true;
    }
    if el.name.local.eq_ignore_ascii_case("head") {
        return true;
    }
    if get_attr(dom, nid.to_raw(), "aria-hidden")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    {
        return true;
    }
    false
}

fn collect_live_control_values(scope: &mut v8::PinScope, root: NodeId) -> HashMap<u32, String> {
    let control_ids: Vec<u32> = with_dom(scope, |dom| {
        let mut out = Vec::new();
        let mut stack = vec![root];
        let mut visited = 0usize;
        while let Some(nid) = stack.pop() {
            visited += 1;
            if visited > MAX_AX_NODES * 4 {
                break;
            }
            let Some(node) = dom.get(nid) else { continue };
            if let Some(el) = node.as_element()
                && matches!(
                    el.name.local.to_ascii_lowercase().as_str(),
                    "input" | "textarea" | "select"
                )
            {
                out.push(nid.to_raw());
            }
            let mut child = node.last_child;
            while let Some(cid) = child {
                stack.push(cid);
                child = dom.get(cid).and_then(|c| c.prev_sibling);
            }
        }
        out
    })
    .unwrap_or_default();

    let mut values = HashMap::with_capacity(control_ids.len());
    for raw in control_ids {
        if let Some(obj) = wrap_node(scope, raw)
            && let Some(val) = get_prop(scope, obj, "value").and_then(|v| to_rust_string(scope, v))
        {
            values.insert(raw, val);
        }
    }
    values
}

struct AxBuildCtx<'a> {
    dom: &'a Dom,
    labels: HashMap<String, String>,
    live_values: &'a HashMap<u32, String>,
    active_el: Option<u32>,
    max_depth: usize,
    nodes: Vec<AXNode>,
}

impl<'a> AxBuildCtx<'a> {
    fn visit(&mut self, nid: NodeId, parent_ax_id: Option<String>, depth: usize) -> Option<String> {
        if self.nodes.len() >= MAX_AX_NODES || depth > self.max_depth {
            return None;
        }
        let node = self.dom.get(nid)?;
        let raw = nid.to_raw();
        let cdp_id = i64::from(raw) + 1;
        let ax_id = format!("ax-{cdp_id}");

        match &node.data {
            NodeData::Document => {
                let title = self
                    .dom
                    .get_elements_by_tag_name(NodeId::DOCUMENT, "title")
                    .into_iter()
                    .next()
                    .map(|t| collect_text_trimmed(self.dom, t, 256))
                    .unwrap_or_default();
                let idx = self.nodes.len();
                self.nodes.push(AXNode {
                    node_id: ax_id.clone(),
                    ignored: false,
                    role: Some(ax_str("role", "RootWebArea")),
                    name: Some(ax_str("computedString", title)),
                    value: None,
                    properties: Vec::new(),
                    parent_id: parent_ax_id,
                    child_ids: Vec::new(),
                    backend_dom_node_id: Some(cdp_id),
                });
                let mut child_ids = Vec::new();
                for cid in self.dom.children(nid) {
                    if let Some(child_ax) = self.visit(cid, Some(ax_id.clone()), depth + 1) {
                        child_ids.push(child_ax);
                    }
                }
                self.nodes[idx].child_ids = child_ids;
                Some(ax_id)
            }
            NodeData::Element(el) => {
                if is_ax_hidden(self.dom, nid, el) {
                    return None;
                }
                let (role, heading_level) = compute_role(el);
                let name = compute_accessible_name(self.dom, nid, el, &self.labels);
                let mut props = Vec::new();
                if let Some(lvl) = heading_level {
                    props.push(AXProperty {
                        name: "level".to_string(),
                        value: ax_int(lvl),
                    });
                }
                if get_attr(self.dom, raw, "disabled").is_some()
                    || get_attr(self.dom, raw, "aria-disabled")
                        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
                {
                    props.push(AXProperty {
                        name: "disabled".to_string(),
                        value: ax_bool(true),
                    });
                }
                if get_attr(self.dom, raw, "checked").is_some() {
                    props.push(AXProperty {
                        name: "checked".to_string(),
                        value: ax_str("tristate", "true"),
                    });
                }
                if get_attr(self.dom, raw, "selected").is_some() {
                    props.push(AXProperty {
                        name: "selected".to_string(),
                        value: ax_bool(true),
                    });
                }
                if get_attr(self.dom, raw, "required").is_some() {
                    props.push(AXProperty {
                        name: "required".to_string(),
                        value: ax_bool(true),
                    });
                }
                if get_attr(self.dom, raw, "readonly").is_some() {
                    props.push(AXProperty {
                        name: "readonly".to_string(),
                        value: ax_bool(true),
                    });
                }
                if let Some(exp) = get_attr(self.dom, raw, "aria-expanded") {
                    props.push(AXProperty {
                        name: "expanded".to_string(),
                        value: ax_bool(exp.trim().eq_ignore_ascii_case("true")),
                    });
                }
                if self.active_el == Some(raw) {
                    props.push(AXProperty {
                        name: "focused".to_string(),
                        value: ax_bool(true),
                    });
                }
                let val_opt = if matches!(
                    el.name.local.to_ascii_lowercase().as_str(),
                    "input" | "textarea" | "select"
                ) {
                    self.live_values
                        .get(&raw)
                        .cloned()
                        .or_else(|| get_attr(self.dom, raw, "value"))
                        .map(|v| ax_str("string", v))
                } else {
                    None
                };

                let idx = self.nodes.len();
                self.nodes.push(AXNode {
                    node_id: ax_id.clone(),
                    ignored: role == "none",
                    role: Some(ax_str("role", role)),
                    name: if name.is_empty() {
                        None
                    } else {
                        Some(ax_str("computedString", name))
                    },
                    value: val_opt,
                    properties: props,
                    parent_id: parent_ax_id,
                    child_ids: Vec::new(),
                    backend_dom_node_id: Some(cdp_id),
                });
                let mut child_ids = Vec::new();
                for cid in self.dom.children(nid) {
                    if let Some(child_ax) = self.visit(cid, Some(ax_id.clone()), depth + 1) {
                        child_ids.push(child_ax);
                    }
                }
                self.nodes[idx].child_ids = child_ids;
                Some(ax_id)
            }
            NodeData::Text(text) => {
                let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if collapsed.is_empty() {
                    return None;
                }
                self.nodes.push(AXNode {
                    node_id: ax_id.clone(),
                    ignored: false,
                    role: Some(ax_str("role", "StaticText")),
                    name: Some(ax_str("computedString", collapsed)),
                    value: None,
                    properties: Vec::new(),
                    parent_id: parent_ax_id,
                    child_ids: Vec::new(),
                    backend_dom_node_id: Some(cdp_id),
                });
                Some(ax_id)
            }
            _ => None,
        }
    }
}

/// Build the full semantic AXTree for `page` (`Accessibility.getFullAXTree`).
pub fn get_full_ax_tree(page: &mut Page, max_depth: Option<i64>) -> Vec<AXNode> {
    let limit_depth = match max_depth {
        Some(d) if d >= 0 => (d as usize).min(64),
        _ => 64,
    };
    page.event_loop.runtime_mut().with_scope(|scope| {
        let active_el = scope
            .get_slot::<DomWrapperCache>()
            .and_then(|c| c.active_element);
        let live_values = collect_live_control_values(scope, NodeId::DOCUMENT);
        with_dom(scope, |dom| {
            let labels = build_label_map(dom);
            let mut ctx = AxBuildCtx {
                dom,
                labels,
                live_values: &live_values,
                active_el,
                max_depth: limit_depth,
                nodes: Vec::new(),
            };
            ctx.visit(NodeId::DOCUMENT, None, 0);
            ctx.nodes
        })
        .unwrap_or_default()
    })
}

/// Query semantic AX nodes under a subtree matching optional `accessible_name`
/// and/or `role` (`Accessibility.queryAXTree`).
pub fn query_ax_tree(
    page: &mut Page,
    node_id: Option<i64>,
    backend_node_id: Option<i64>,
    object_id: Option<&str>,
    accessible_name: Option<&str>,
    role: Option<&str>,
) -> Result<Vec<AXNode>, HostError> {
    let root_raw = if node_id.is_none() && backend_node_id.is_none() && object_id.is_none() {
        NodeId::DOCUMENT.to_raw()
    } else {
        page.event_loop
            .runtime_mut()
            .with_scope(|scope| resolve_raw_node_id(scope, node_id, backend_node_id, object_id))?
    };

    let nodes = page.event_loop.runtime_mut().with_scope(|scope| {
        let active_el = scope
            .get_slot::<DomWrapperCache>()
            .and_then(|c| c.active_element);
        let root_nid = NodeId::from_raw(root_raw);
        let live_values = collect_live_control_values(scope, root_nid);
        with_dom(scope, |dom| {
            let labels = build_label_map(dom);
            let mut ctx = AxBuildCtx {
                dom,
                labels,
                live_values: &live_values,
                active_el,
                max_depth: 64,
                nodes: Vec::new(),
            };
            ctx.visit(root_nid, None, 0);
            ctx.nodes
        })
        .unwrap_or_default()
    });

    let want_role = role.map(str::trim).filter(|s| !s.is_empty());
    let want_name = accessible_name.map(str::trim).filter(|s| !s.is_empty());
    let filtered = nodes
        .into_iter()
        .filter(|n| {
            if n.ignored {
                return false;
            }
            if let Some(wr) = want_role {
                let got = n
                    .role
                    .as_ref()
                    .and_then(|v| v.value.as_ref())
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !got.eq_ignore_ascii_case(wr) {
                    return false;
                }
            }
            if let Some(wn) = want_name {
                let got = n
                    .name
                    .as_ref()
                    .and_then(|v| v.value.as_ref())
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if got != wn {
                    return false;
                }
            }
            true
        })
        .collect();
    Ok(filtered)
}
