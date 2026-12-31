use std::collections::HashMap;

use super::*;
use crate::dom::node::{Attribute, QualName};

fn make_dom_with_styled_div(style: &str) -> Dom {
    let mut dom = Dom::new();
    let html = dom.create_element(QualName::new("html"), vec![]);
    dom.append_child(NodeId::DOCUMENT, html);
    let body = dom.create_element(QualName::new("body"), vec![]);
    dom.append_child(html, body);
    let div = dom.create_element(
        QualName::new("div"),
        vec![Attribute {
            name: QualName::new("style"),
            value: style.to_string(),
        }],
    );
    dom.append_child(body, div);
    dom
}

#[test]
fn layout_basic_div() {
    let dom = make_dom_with_styled_div("width: 200px; height: 100px");
    let viewport = Viewport::new(1920.0, 1080.0);
    let mut engine = LayoutEngine::new(viewport);
    engine.compute(&dom);

    // Find the div (it's the child of body, which is child of html, which is child of document)
    let html = dom.child_elements(NodeId::DOCUMENT)[0];
    let body = dom.child_elements(html)[0];
    let div = dom.child_elements(body)[0];

    let rect = engine.get_bounding_rect(&dom, div);
    // Width includes border (default 3px medium border on each side)
    // Content: 200px + border: 3+3 = 206px (content-box)
    assert!(
        rect.width >= 200.0,
        "width should be >= 200, got {}",
        rect.width
    );
    assert!(
        rect.height >= 100.0,
        "height should be >= 100, got {}",
        rect.height
    );
}

#[test]
fn layout_text_node_has_size() {
    let mut dom = Dom::new();
    let html = dom.create_element(QualName::new("html"), vec![]);
    dom.append_child(NodeId::DOCUMENT, html);
    let body = dom.create_element(QualName::new("body"), vec![]);
    dom.append_child(html, body);
    let text = dom.create_text("Hello world".to_string());
    dom.append_child(body, text);

    let viewport = Viewport::new(1920.0, 1080.0);
    let mut engine = LayoutEngine::new(viewport);
    engine.compute(&dom);

    let (w, h) = engine.taffy_size(text);
    assert!(w > 0.0, "text width should be > 0, got {}", w);
    assert!(h > 0.0, "text height should be > 0, got {}", h);
}

#[test]
fn layout_offset_width() {
    let dom = make_dom_with_styled_div("width: 300px; height: 150px");
    let viewport = Viewport::new(1920.0, 1080.0);
    let mut engine = LayoutEngine::new(viewport);

    let html = dom.child_elements(NodeId::DOCUMENT)[0];
    let body = dom.child_elements(html)[0];
    let div = dom.child_elements(body)[0];

    let w = engine.get_offset_width(&dom, div);
    assert!(w >= 300.0, "offsetWidth should be >= 300, got {}", w);
    let h = engine.get_offset_height(&dom, div);
    assert!(h >= 150.0, "offsetHeight should be >= 150, got {}", h);
}

#[test]
fn dirty_tracking() {
    let dom = make_dom_with_styled_div("width: 100px");
    let viewport = Viewport::new(1920.0, 1080.0);
    let mut engine = LayoutEngine::new(viewport);

    assert!(engine.dirty);
    engine.compute(&dom);
    assert!(!engine.dirty);
    engine.mark_dirty();
    assert!(engine.dirty);
}

#[test]
fn dom_rect_from_layout() {
    let layout = taffy::Layout::new();
    let rect = DOMRect::from_taffy_layout(&layout);
    assert_eq!(rect.width, 0.0);
}

#[test]
fn slice_and_index_cache_namespaces_do_not_alias() {
    let dom = make_dom_with_styled_div("width: 100px");
    let mut engine = LayoutEngine::new(Viewport::new(1920.0, 1080.0));
    let sel = crate::css_selectors::parse_selector_list("div").unwrap();
    let decl = HashMap::from([("height".to_string(), "50px".to_string())]);
    let rules = [LayoutRule {
        selectors: &sel,
        declarations: &decl,
    }];
    engine.compute_for_root_with_rules(&dom, NodeId::DOCUMENT, &rules);
    assert!(engine.needs_layout_for_index(NodeId::DOCUMENT, 1));
    let idx = CompiledLayoutRuleIndex::from_layout_rules(&rules);
    engine.compute_for_root_with_index(&dom, NodeId::DOCUMENT, &idx, 1);
    assert!(!engine.needs_layout_for_index(NodeId::DOCUMENT, 1));
    assert!(engine.needs_layout_for(NodeId::DOCUMENT, 1));
}
