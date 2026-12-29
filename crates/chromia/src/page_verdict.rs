//! Live-DOM verdict refinement for [`Page::challenge_verdict`].
//!
//! Refines `ThinShell` / `RenderIncomplete` from
//! [`crate::classify::engine_classify`] using live DOM arena structure and
//! runtime health signals so legitimate short static pages (e.g. `example.com`)
//! return [`ChallengeVerdict::Pass`] while unhydrated SPA shells, errored
//! builds, terminated isolates, and anti-bot challenges keep their exact
//! verdicts.

use crate::dom::Dom;
use crate::dom::node::{ElementData, NodeData, NodeId};
use crate::dom_text::{
    MAX_DOM_WALK_STEPS, extract_visible_text, has_hidden_or_display_none, is_skipped_tag,
};
use crate::page::{ChallengeVerdict, Page};
use std::collections::HashSet;

const NOSCRIPT_JS_GATE_PHRASES: &[&str] = &[
    "enable javascript",
    "javascript is required",
    "javascript must be enabled",
    "turn on javascript",
    "requires javascript",
    "needs javascript",
    "without javascript",
];

const STUB_COPY_PHRASES: &[&str] = &[
    "unsupported browser",
    "browser not supported",
    "browser is not supported",
    "hydration placeholder",
    "loading...",
];

fn is_spa_mount_element(el: &ElementData) -> bool {
    for attr in &el.attrs {
        let k = attr.name.local.as_str();
        if k.eq_ignore_ascii_case("data-reactroot")
            || k.eq_ignore_ascii_case("data-v-app")
            || k.eq_ignore_ascii_case("ng-app")
        {
            return true;
        }
        if k.eq_ignore_ascii_case("id") {
            let v = attr.value.trim().to_ascii_lowercase();
            if matches!(
                v.as_str(),
                "root"
                    | "app"
                    | "__next"
                    | "__nuxt"
                    | "svelte"
                    | "svelte-app"
                    | "mount"
                    | "react-root"
            ) {
                return true;
            }
        }
    }
    false
}

fn element_has_visible_content(dom: &Dom, root: NodeId) -> bool {
    let mut stack = Vec::new();
    let mut child = dom.get(root).and_then(|n| n.first_child);
    while let Some(c) = child {
        stack.push(c);
        child = dom.get(c).and_then(|n| n.next_sibling);
    }
    let mut visited = HashSet::with_capacity(32);
    let mut steps = 0usize;
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        steps += 1;
        if steps > 10_000 {
            return true;
        }
        let Some(node) = dom.get(id) else { continue };
        match &node.data {
            NodeData::Text(t) if !t.trim().is_empty() => return true,
            NodeData::Element(el) => {
                if is_skipped_tag(&el.name.local) || has_hidden_or_display_none(el) {
                    continue;
                }
                let tag = el.name.local.as_str();
                if tag.eq_ignore_ascii_case("img")
                    || tag.eq_ignore_ascii_case("canvas")
                    || tag.eq_ignore_ascii_case("svg")
                    || tag.eq_ignore_ascii_case("video")
                    || tag.eq_ignore_ascii_case("input")
                {
                    return true;
                }
                let mut c = node.first_child;
                while let Some(cid) = c {
                    stack.push(cid);
                    c = dom.get(cid).and_then(|n| n.next_sibling);
                }
            }
            _ => {}
        }
    }
    false
}

fn is_semantic_content_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "h1" | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "p"
            | "article"
            | "main"
            | "section"
            | "pre"
            | "table"
            | "ul"
            | "ol"
            | "blockquote"
            | "dl"
            | "form"
    )
}

fn is_heading_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
    )
}

fn is_prose_body_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "p" | "article" | "main" | "pre" | "table" | "ul" | "ol" | "blockquote"
    )
}

struct DomVerdictSignals {
    script_count: usize,
    has_js_required_noscript: bool,
    has_empty_spa_mount: bool,
    has_semantic_content: bool,
    has_heading: bool,
    has_prose_body: bool,
}

fn collect_dom_verdict_signals(dom: &Dom) -> DomVerdictSignals {
    let mut sig = DomVerdictSignals {
        script_count: 0,
        has_js_required_noscript: false,
        has_empty_spa_mount: false,
        has_semantic_content: false,
        has_heading: false,
        has_prose_body: false,
    };
    let mut stack = vec![(NodeId::DOCUMENT, false)];
    let mut visited = HashSet::with_capacity(128);
    let mut steps = 0usize;

    while let Some((id, in_body)) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        steps += 1;
        if steps > MAX_DOM_WALK_STEPS {
            break;
        }
        let Some(node) = dom.get(id) else { continue };
        let mut child_in_body = in_body;

        if let NodeData::Element(el) = &node.data {
            let tag = el.name.local.as_str();
            if tag.eq_ignore_ascii_case("script") {
                sig.script_count += 1;
                continue;
            }
            if tag.eq_ignore_ascii_case("noscript") {
                let ns_text = dom.text_content(id).to_ascii_lowercase();
                if NOSCRIPT_JS_GATE_PHRASES.iter().any(|p| ns_text.contains(p)) {
                    sig.has_js_required_noscript = true;
                }
                continue;
            }
            if tag.eq_ignore_ascii_case("style")
                || tag.eq_ignore_ascii_case("template")
                || has_hidden_or_display_none(el)
            {
                continue;
            }
            if tag.eq_ignore_ascii_case("body") {
                child_in_body = true;
            } else if in_body {
                if is_spa_mount_element(el) && !element_has_visible_content(dom, id) {
                    sig.has_empty_spa_mount = true;
                }
                if is_semantic_content_tag(tag) && element_has_visible_content(dom, id) {
                    sig.has_semantic_content = true;
                    if is_heading_tag(tag) {
                        sig.has_heading = true;
                    }
                    if is_prose_body_tag(tag) {
                        sig.has_prose_body = true;
                    }
                }
            }
        }

        let mut child = node.first_child;
        while let Some(c) = child {
            stack.push((c, child_in_body));
            child = dom.get(c).and_then(|n| n.next_sibling);
        }
    }
    sig
}

/// Refine [`crate::classify::engine_classify`] with live DOM + runtime signals
/// so genuine short static pages (like `https://example.com`) classify as
/// [`ChallengeVerdict::Pass`] without misclassifying unhydrated SPA shells,
/// errored/terminated builds, or anti-bot challenges.
pub(crate) fn classify_page_verdict(page: &mut Page) -> ChallengeVerdict {
    let html = page.content();
    let base = crate::classify::engine_classify(&html).verdict;
    if !matches!(
        base,
        ChallengeVerdict::ThinShell | ChallengeVerdict::RenderIncomplete
    ) {
        return base;
    }

    let (pending_scripts, has_errors, js_terminated) = {
        let rt = page.event_loop().runtime_mut();
        (
            rt.pending_scripts(),
            !rt.script_errors_snapshot().is_empty(),
            rt.is_js_terminated(),
        )
    };
    if pending_scripts > 0 || has_errors || js_terminated {
        return base;
    }

    let should_promote = {
        let op_state = page.event_loop().runtime_mut().op_state();
        let state = op_state.borrow();
        state
            .try_borrow::<crate::js_runtime::state::DomState>()
            .is_some_and(|ds| {
                let visible = extract_visible_text(&ds.dom);
                let non_ws_chars = visible.chars().filter(|c| !c.is_whitespace()).count();
                let lower = visible.to_ascii_lowercase();
                if STUB_COPY_PHRASES.iter().any(|p| lower.contains(p)) {
                    return false;
                }
                let sig = collect_dom_verdict_signals(&ds.dom);
                if sig.has_js_required_noscript
                    || sig.has_empty_spa_mount
                    || !sig.has_semantic_content
                {
                    return false;
                }
                if sig.script_count == 0 {
                    non_ws_chars >= 15
                } else {
                    non_ws_chars >= 40
                        && sig.has_prose_body
                        && (sig.has_heading || non_ws_chars >= 80)
                }
            })
    };

    if should_promote {
        ChallengeVerdict::Pass
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verdict_passes_minimal_static_pages_and_keeps_spa_shells_incomplete() {
        let example_html = r#"<!doctype html>
<html>
<head><title>Example Domain</title><style>body{margin:0}</style></head>
<body><div><h1>Example Domain</h1><p>This domain is for use in documentation examples without needing permission.</p></div></body>
</html>"#;
        let mut example = Page::from_html(example_html, None).await.unwrap();
        assert_eq!(example.challenge_verdict(), ChallengeVerdict::Pass);
        assert!(!example.text_content().contains("body{margin:0}"));
        assert!(example.text_content().contains("Example Domain"));

        let spa_shell = r#"<!doctype html>
<html><head><title>SPA</title></head>
<body><div id="root"></div><noscript>Please enable JavaScript to run this app.</noscript><script>window.__noop = 1;</script></body>
</html>"#;
        let mut shell = Page::from_html(spa_shell, None).await.unwrap();
        assert!(matches!(
            shell.challenge_verdict(),
            ChallengeVerdict::RenderIncomplete | ChallengeVerdict::ThinShell
        ));

        let empty_html = "<!doctype html><html><head></head><body></body></html>";
        let mut empty = Page::from_html(empty_html, None).await.unwrap();
        assert_eq!(
            empty.challenge_verdict(),
            ChallengeVerdict::RenderIncomplete
        );
    }
}
