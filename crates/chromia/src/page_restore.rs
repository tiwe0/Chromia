//! Pages that come with their content and whose scripts then remove it, because
//! they fail before they show it again. What the server has sent is the page then.

use std::time::Duration;

use crate::dom::Dom;
use crate::dom::node::{ElementData, Node, NodeId};
use crate::html_parser::parse_html;
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::dom::markup::show_in_body;
use crate::page::Page;
use crate::v8_deadline::V8ActionGuard;

/// With fewer characters than this, what the server has sent may be a loading
/// screen.
const MIN_TEXT: usize = 1000;

/// A page is empty if this part of the text is left, or less.
const LEFT: usize = 20;

/// How long the scripts of custom elements may run that come with the content.
const LIMIT: Duration = Duration::from_secs(2);

impl Page {
    /// If the scripts of the page have failed and left it empty, show the body of
    /// `html` in it, which the server has sent. Scripts in there do not run
    /// again. Returns whether that was so.
    ///
    /// A page that works shows what it wants to show, however little that is. One
    /// that is not at rest may fill itself yet, in the elements that it has.
    pub(crate) fn restore_if_emptied(&mut self, html: &str) -> bool {
        // No page has more text than markup.
        let enough = html.len() / LEFT;
        if html.len() < MIN_TEXT
            || !self.event_loop().has_failed()
            || !self.event_loop().came_to_rest()
            || self.event_loop().waits_for_answers()
            || self.text_in_body(enough) >= enough
        {
            return false;
        }
        let sent = parse_html(html);
        let text = text_in_body(&sent, usize::MAX);
        let Some(body) = body(&sent) else {
            return false;
        };
        if text < MIN_TEXT || self.text_in_body(text) > text / LEFT {
            return false;
        }
        tracing::debug!(text, "scripts have failed, showing what was sent");

        let content = sent.serialize_inner_html(body);
        let runtime = self.event_loop().runtime_mut();
        let guard = V8ActionGuard::new(runtime.isolate_handle(), LIMIT);
        runtime.with_scope(|scope| show_in_body(scope, &content));
        guard.finish();
        true
    }

    fn text_in_body(&mut self, enough: usize) -> usize {
        let op_state = self.event_loop().runtime_mut().op_state();
        let op_state = op_state.borrow();
        let state = op_state.try_borrow::<DomState>();
        state.map_or(0, |state| text_in_body(&state.dom, enough))
    }
}

fn is_element(node: &Node, names: &[&str]) -> bool {
    node.as_element()
        .is_some_and(|element| names.contains(&element.name.local.as_str()))
}

fn body(dom: &Dom) -> Option<NodeId> {
    let mut nodes = dom.preorder(NodeId::DOCUMENT);
    nodes
        .find(|node| is_element(node, &["body"]))
        .map(|node| node.id)
}

/// Whether there is something to use or to look at in `node` that is no text.
fn is_more_than_text(node: &Node) -> bool {
    let Some(element) = node.as_element() else {
        return false;
    };
    match element.name.local.as_str() {
        "a" | "button" | "canvas" | "embed" | "input" | "object" | "select" | "textarea"
        | "video" => true,
        // Advertisers and statistics hide theirs.
        "iframe" => !is_hidden(element),
        _ => element.attribute("contenteditable").is_some(),
    }
}

/// Whether the attributes of an element say so.
fn is_hidden(element: &ElementData) -> bool {
    let style = element.attribute("style").unwrap_or_default();
    let style = style.replace(' ', "").to_ascii_lowercase();
    let is_dot = |side| matches!(element.attribute(side), Some("0" | "1"));
    element.attribute("hidden").is_some()
        || style.contains("display:none")
        || style.contains("visibility:hidden")
        || is_dot("width")
        || is_dot("height")
}

/// How many characters a reader finds in the body, without white space, or some
/// number from `enough` on. Something else to use is always enough.
fn text_in_body(dom: &Dom, enough: usize) -> usize {
    let Some(body) = body(dom) else {
        return 0;
    };
    let mut count = 0;
    for node in dom.shadow_including(body) {
        if is_more_than_text(node) {
            return enough;
        }
        let parent = node.parent.and_then(|parent| dom.get(parent));
        if let Some(text) = node.as_text()
            && !parent.is_some_and(|node| is_element(node, &["noscript", "script", "style"]))
        {
            count += text.chars().filter(|c| !c.is_whitespace()).count();
        }
        if count >= enough {
            break;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(html: &str) -> usize {
        text_in_body(&parse_html(html), 100)
    }

    #[test]
    fn what_a_reader_finds() {
        assert_eq!(text("<title>title</title>"), 0);
        assert_eq!(text("<p>four <b>5</b>\n</p>"), 5);
        assert_eq!(
            text("<script>1</script><style>2</style><noscript>3</noscript>"),
            0
        );
        assert_eq!(text("<template>1</template>"), 0);
        assert_eq!(
            text("<div><template shadowrootmode=open>in a shadow tree</template></div>"),
            13
        );
        assert!(text(&"a".repeat(1000)) >= 100);
        for other in ["input", "canvas", "iframe", "div contenteditable"] {
            assert!(text(&format!("<{other}>")) >= 100, "{other}");
        }
        for hidden in ["hidden", "width=1 height=1", "style='display: none'"] {
            assert_eq!(text(&format!("<iframe {hidden}></iframe>")), 0, "{hidden}");
        }
    }

    /// How scripts tell that something went wrong.
    const FAILURES: [&str; 4] = [
        "setTimeout(() => { throw new Error('no application') })",
        "addEventListener('load', () => nothing())",
        "console.error(new Error('caught by a framework'))",
        "reportError(new Error('caught by a framework'))",
    ];

    /// The server sends `text`, and scripts replace it by `left` and then run
    /// `end`.
    async fn page(text: &str, left: &str, end: &str) -> (Page, bool) {
        let scripts = format!(
            "globalThis.runs = (globalThis.runs ?? 0) + 1;
             addEventListener('resize', () => {{ runs = 'heard'; }});
             document.querySelector('main').innerHTML = {left:?};
             {end}"
        );
        let sent = format!("<body class=sent><main>{text}</main><script>{scripts}</script></body>");
        let mut page = Page::from_html(&sent, None).await.unwrap();
        let was_empty = page.restore_if_emptied(&sent);
        (page, was_empty)
    }

    #[tokio::test]
    async fn an_emptied_page_shows_what_was_sent() {
        let text = "the content ".repeat(200);
        for (left, failure) in ["", "Loading…", "", "Loading…"].iter().zip(FAILURES) {
            let (mut page, was_empty) = page(&text, left, failure).await;
            assert!(was_empty, "{failure}");
            let now = page.evaluate("document.querySelector('main').textContent");
            assert_eq!(now.unwrap(), text);
            // It is the same page, and its scripts do not run again.
            assert_eq!(page.evaluate("runs").unwrap(), "1");
            page.evaluate("dispatchEvent(new Event('resize'))").unwrap();
            assert_eq!(page.evaluate("runs").unwrap(), "heard");
        }
    }

    /// Their elements are on the page, and the application knows them.
    #[tokio::test]
    async fn a_page_that_works_stays() {
        let text = "the content ".repeat(200);
        for left in [
            "",
            "OK",
            "<img alt='a picture'>",
            "<div class=spinner></div>",
        ] {
            assert!(!page(&text, left, "").await.1, "{left}");
        }
    }

    #[tokio::test]
    async fn a_page_with_other_content_stays() {
        let text = "the content ".repeat(200);
        let other = "something else ".repeat(10);
        for (text, left) in [
            (&*text, &*other),
            (&*text, "<button>Log in</button>"),
            ("Please wait.", ""),
            ("", "done"),
        ] {
            assert!(!page(text, left, FAILURES[0]).await.1, "{left}");
        }
    }

    /// The scripts that hang may be why the page is empty.
    #[tokio::test]
    async fn elements_that_never_end_do_not_keep_the_page() {
        let text = "the content ".repeat(200);
        let sent = format!("<body><x-endless></x-endless><p>{text}</p></body>");
        let failed = format!("<script>{}</script>", FAILURES[0]);
        let mut page = Page::from_html(&failed, None).await.unwrap();
        let define = "customElements.define('x-endless', class extends HTMLElement {
            connectedCallback() { for (;;); } })";
        page.evaluate(define).unwrap();
        let started = std::time::Instant::now();
        assert!(page.restore_if_emptied(&sent));
        assert!(started.elapsed() < LIMIT * 3);
        assert_eq!(
            page.evaluate("document.querySelector('p').textContent")
                .unwrap(),
            text
        );
    }
}
