//! Layout performance & bounded-recursion regression tests modeling
//! `react-native-web` (`x.com/home`) deep nested flexbox DOMs.

use std::time::{Duration, Instant};

use chromia::dom::Dom;
use chromia::dom::node::{Attribute, NodeId, QualName};
use chromia::layout::{LayoutEngine, Viewport};

fn attr(name: &str, value: &str) -> Attribute {
    Attribute {
        name: QualName::new(name),
        value: value.to_string(),
    }
}

/// Build a 30-level nested alternating `display: flex` column/row tree with
/// `flex-wrap`, `flex-shrink`, `min-width: 0`, `min-height: 0`, padding, and
/// text leaves — the exact shape that triggers exponential cache-slot thrashing
/// in `taffy::TaffyTree`'s 9-slot direct-mapped cache.
#[test]
fn deep_30_level_nested_flexbox_dom_computes_under_100ms() {
    let mut dom = Dom::new();
    let html = dom.create_element(QualName::new("html"), vec![]);
    dom.append_child(NodeId::DOCUMENT, html);
    let body = dom.create_element(
        QualName::new("body"),
        vec![attr("style", "display: flex; flex-direction: column")],
    );
    dom.append_child(html, body);

    let mut parent = body;
    let mut wrappers = Vec::new();
    for depth in 0..30 {
        let dir = if depth % 2 == 0 { "column" } else { "row" };
        let wrap = if depth % 4 == 0 { "wrap" } else { "nowrap" };
        let div = dom.create_element(
            QualName::new("div"),
            vec![attr(
                "style",
                &format!(
                    "display: flex; flex-direction: {dir}; flex-wrap: {wrap}; flex-shrink: 1; min-width: 0px; min-height: 0px; padding: 1px"
                ),
            )],
        );
        dom.append_child(parent, div);
        // Add a sibling flex badge at alternating levels so flex-line distribution runs.
        if depth % 3 == 0 {
            let badge = dom.create_element(
                QualName::new("span"),
                vec![attr("style", "display: flex; flex-shrink: 0")],
            );
            let badge_txt = dom.create_text(format!("L{depth}"));
            dom.append_child(badge, badge_txt);
            dom.append_child(div, badge);
        }
        wrappers.push(div);
        parent = div;
    }

    let leaf_text = dom.create_text("Deep react-native-web tweet body content".to_string());
    dom.append_child(parent, leaf_text);

    let mut engine = LayoutEngine::new(Viewport::new(1440.0, 900.0));
    let t0 = Instant::now();
    engine.compute(&dom);
    let elapsed = t0.elapsed();

    let limit = if cfg!(debug_assertions) {
        Duration::from_millis(1_500)
    } else {
        Duration::from_millis(100)
    };
    assert!(
        elapsed < limit,
        "30-level nested flex DOM layout stalled for {elapsed:?} (limit {limit:?})"
    );

    let deepest_box = engine.computed_bounding_rect(*wrappers.last().unwrap());
    assert!(
        deepest_box.width > 0.0 && deepest_box.height > 0.0,
        "expected non-zero deepest flex box, got {deepest_box:?}"
    );
    let leaf_box = engine.computed_bounding_rect(leaf_text);
    assert!(
        leaf_box.width > 0.0 && leaf_box.height > 0.0,
        "expected non-zero text leaf box, got {leaf_box:?}"
    );
}

/// Build a multi-article timeline feed (12 articles × 22 nested flex levels
/// each, ~400+ flex containers and text leaves) and verify full layout +
/// `getBoundingClientRect` queries via `Page::evaluate` complete well under
/// budget without stalling the event loop.
#[tokio::test]
async fn x_like_nested_flex_timeline_get_bounding_client_rect_stays_fast() {
    let mut articles = String::new();
    for i in 0..12 {
        articles.push_str(&format!(
            r#"<article id="tweet-{i}" style="display:flex;flex-direction:column;padding:8px">"#
        ));
        for d in 0..22 {
            let dir = if d % 2 == 0 { "column" } else { "row" };
            let wrap = if d % 5 == 0 { "wrap" } else { "nowrap" };
            articles.push_str(&format!(
                r#"<div style="display:flex;flex-direction:{dir};flex-wrap:{wrap};min-width:0;min-height:0;flex-shrink:1;padding:1px">"#
            ));
        }
        articles.push_str(&format!(
            r#"<span id="txt-{i}">Timeline item #{i} nested flex content</span>"#
        ));
        for _ in 0..22 {
            articles.push_str("</div>");
        }
        articles.push_str("</article>");
    }

    let html = format!(
        r#"<!DOCTYPE html><html><body style="display:flex;flex-direction:column"><main style="display:flex;flex-direction:row"><section style="display:flex;flex-direction:column;flex-grow:1">{articles}</section><aside style="display:flex;flex-direction:column;width:300px">Sidebar</aside></main></body></html>"#
    );

    let mut page = chromia::Page::from_html(&html, None)
        .await
        .expect("from_html");

    let eval_timeout = if cfg!(debug_assertions) {
        Duration::from_secs(5)
    } else {
        Duration::from_secs(2)
    };
    let t0 = Instant::now();
    let res = page
        .evaluate_with_options(
            r#"(async () => {
                await new Promise(r => setTimeout(r, 20));
                const rects = Array.from(document.querySelectorAll('article')).map(a => {
                    const r = a.getBoundingClientRect();
                    return r.width > 0 && r.height > 0;
                });
                const leaf = document.getElementById('txt-11').getBoundingClientRect();
                return JSON.stringify({ count: rects.filter(Boolean).length, leafW: leaf.width, leafH: leaf.height });
            })()"#,
            true,
            eval_timeout,
        )
        .await
        .expect("await_promise + getBoundingClientRect on nested flex timeline");
    let elapsed = t0.elapsed();

    let limit = if cfg!(debug_assertions) {
        Duration::from_millis(2_500)
    } else {
        Duration::from_millis(500)
    };
    assert!(
        elapsed < limit,
        "nested flex timeline evaluate + layout took {elapsed:?} (limit {limit:?}, res={res})"
    );
    let parsed: serde_json::Value = serde_json::from_str(&res).expect("valid json");
    assert_eq!(parsed["count"], 12);
    assert!(parsed["leafW"].as_f64().unwrap_or(0.0) > 0.0);
    assert!(parsed["leafH"].as_f64().unwrap_or(0.0) > 0.0);
}
