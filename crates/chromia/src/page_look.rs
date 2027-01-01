//! What the navigation loop and the hosts ask about the content of a page. The
//! page is written out for that, so the answer is kept until the document
//! changes.

use crate::classify::{EngineClass, engine_classify};
use crate::dom::Dom;
use crate::dom::node::NodeId;
use crate::dom_text::document_element;
use crate::js_runtime::state::DomState;
use crate::page::Page;

/// What the markup of a document says about it.
#[derive(Clone, Copy)]
pub(crate) struct Look {
    /// `document.body.outerHTML.length`. `0` without a body, which may also be
    /// a `<frameset>`.
    pub body_len: usize,
    pub class: EngineClass,
}

impl Look {
    fn at(dom: &Dom) -> Self {
        let body = dom.preorder(NodeId::DOCUMENT).find(|node| {
            node.as_element()
                .is_some_and(|el| matches!(el.name.local.as_str(), "body" | "frameset"))
        });
        let (html, body) = dom.serialize_around(document_element(dom), body.map(|body| body.id));
        Self {
            body_len: utf16_len(&html[body]),
            class: engine_classify(&html),
        }
    }
}

impl Page {
    /// Look at the document, unless it is the same as the last time.
    pub(crate) fn look(&mut self) -> Look {
        let op_state = self.event_loop().runtime_mut().op_state();
        let mut state = op_state.borrow_mut();
        let Some(state) = state.try_borrow_mut::<DomState>() else {
            return Look::at(&Dom::new());
        };
        let version = state.dom.version();
        match state.last_look {
            Some((seen, look)) if seen == version => look,
            _ => {
                let look = Look::at(&state.dom);
                state.last_look = Some((version, look));
                look
            }
        }
    }
}

/// The length of `text` in UTF-16, which is what scripts see.
fn utf16_len(text: &str) -> usize {
    // One unit for the first byte of a character, and another one if the
    // character is so far up that it has four bytes.
    let units = |byte: u8| usize::from(byte & 0xC0 != 0x80) + usize::from(byte >= 0xF0);
    text.bytes().map(units).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_parser::parse_html;

    fn body_len(html: &str) -> usize {
        Look::at(&parse_html(html)).body_len
    }

    #[test]
    fn the_length_of_the_body_is_that_of_scripts() {
        for text in ["", "a", "é", "中文", "😀", "a\u{FFFF}😀é"] {
            assert_eq!(utf16_len(text), text.encode_utf16().count(), "{text}");
        }
        let html = "<title>中文</title><body class=a>1 &lt; 2 中😀</body>";
        assert_eq!(
            body_len(html),
            "<body class=\"a\">1 &lt; 2 ___</body>".len()
        );
        assert_eq!(
            body_len("<frameset><frame></frameset>"),
            "<frameset><frame></frameset>".len()
        );
    }

    #[test]
    fn a_document_without_a_body_has_no_length() {
        let mut dom = parse_html("<p>a</p>");
        let body = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "body")[0];
        dom.remove(body);
        assert_eq!(Look::at(&dom).body_len, 0);
        assert_eq!(Look::at(&Dom::new()).body_len, 0);
    }

    #[tokio::test]
    async fn a_page_that_changes_is_looked_at_again() {
        let mut page = Page::from_html("<p>a</p>", None).await.unwrap();
        let first = page.look();
        assert_eq!(first.body_len, "<body><p>a</p></body>".len());
        for (script, body) in [
            ("document.body.append('b')", "<body><p>a</p>b</body>"),
            (
                "document.body.firstChild.firstChild.data = 'aa'",
                "<body><p>aa</p>b</body>",
            ),
            ("document.body.id = 'c'", "<body id=\"c\"><p>aa</p>b</body>"),
            (
                "document.body.innerHTML = '<template></template>'",
                "<body id=\"c\"><template></template></body>",
            ),
            (
                "document.body.firstChild.innerHTML = 'd'",
                "<body id=\"c\"><template>d</template></body>",
            ),
            ("document.body.remove()", ""),
        ] {
            page.evaluate(script).unwrap();
            assert_eq!(page.look().body_len, body.len(), "{script}");
        }
        page.reload_html("<p>a</p>", "about:blank");
        assert_eq!(page.look().body_len, first.body_len);
    }

    #[tokio::test]
    async fn a_challenge_is_seen_when_it_appears_and_when_it_is_gone() {
        let mut page = Page::from_html("<p>a</p>", None).await.unwrap();
        assert!(!page.is_anti_bot_challenge());
        page.evaluate("document.body.innerHTML = '<i id=cf-browser-verification></i>'")
            .unwrap();
        assert!(page.is_anti_bot_challenge());
        page.evaluate("document.body.firstChild.id = ''").unwrap();
        assert!(!page.is_anti_bot_challenge());
    }
}
