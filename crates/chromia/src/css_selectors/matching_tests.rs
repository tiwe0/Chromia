//! Unit tests for CSS selector & pseudo-element matching.

use super::ast::Specificity;
use super::element::Element;
use super::matching::{
    matches_pseudo_selector, matches_selector, normalize_pseudo_element_name, query_selector,
    query_selector_all, selector_has_pseudo_element,
};
use super::parser::parse_selector_list;

#[derive(Debug, Clone)]
struct MockElement {
    tag: String,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, String)>,
    parent: Option<Box<MockElement>>,
    children: Vec<MockElement>,
    prev_sibling: Option<Box<MockElement>>,
    next_sibling: Option<Box<MockElement>>,
    is_root: bool,
    is_scope_override: Option<bool>,
}

impl MockElement {
    fn new(tag: &str) -> Self {
        Self {
            tag: tag.to_string(),
            id: None,
            classes: Vec::new(),
            attrs: Vec::new(),
            parent: None,
            children: Vec::new(),
            prev_sibling: None,
            next_sibling: None,
            is_root: false,
            is_scope_override: None,
        }
    }

    fn with_scope_flag(mut self, is_scope: bool) -> Self {
        self.is_scope_override = Some(is_scope);
        self
    }

    fn with_id(mut self, id: &str) -> Self {
        self.id = Some(id.to_string());
        self
    }

    fn with_class(mut self, class: &str) -> Self {
        self.classes.push(class.to_string());
        self
    }

    fn with_attr(mut self, name: &str, value: &str) -> Self {
        self.attrs.push((name.to_string(), value.to_string()));
        self
    }

    #[allow(
        clippy::wrong_self_convention,
        reason = "test builder: by-value chaining"
    )]
    fn as_root(mut self) -> Self {
        self.is_root = true;
        self
    }
}

impl Element for MockElement {
    fn local_name(&self) -> &str {
        &self.tag
    }
    fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
    fn has_class(&self, name: &str) -> bool {
        self.classes.iter().any(|c| c == name)
    }
    fn has_attribute(&self, name: &str) -> bool {
        self.attrs.iter().any(|(n, _)| n == name)
    }
    fn attribute_value(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
    fn parent_element(&self) -> Option<Self> {
        self.parent.as_ref().map(|p| *p.clone())
    }
    fn prev_sibling_element(&self) -> Option<Self> {
        self.prev_sibling.as_ref().map(|s| *s.clone())
    }
    fn next_sibling_element(&self) -> Option<Self> {
        self.next_sibling.as_ref().map(|s| *s.clone())
    }
    fn first_child_element(&self) -> Option<Self> {
        self.children.first().cloned()
    }
    fn last_child_element(&self) -> Option<Self> {
        self.children.last().cloned()
    }
    fn is_root(&self) -> bool {
        self.is_root
    }
    fn is_scope(&self) -> bool {
        self.is_scope_override.unwrap_or(self.is_root)
    }
    fn is_empty(&self) -> bool {
        self.children.is_empty()
    }
    fn child_elements(&self) -> Vec<Self> {
        self.children.clone()
    }
}

#[test]
fn match_type() {
    let el = MockElement::new("div");
    let sels = parse_selector_list("div").unwrap();
    assert!(matches_selector(&el, &sels[0]));
    let sels2 = parse_selector_list("span").unwrap();
    assert!(!matches_selector(&el, &sels2[0]));
}

#[test]
fn match_class() {
    let el = MockElement::new("div").with_class("foo");
    let sels = parse_selector_list(".foo").unwrap();
    assert!(matches_selector(&el, &sels[0]));
    let sels2 = parse_selector_list(".bar").unwrap();
    assert!(!matches_selector(&el, &sels2[0]));
}

#[test]
fn match_id() {
    let el = MockElement::new("div").with_id("main");
    let sels = parse_selector_list("#main").unwrap();
    assert!(matches_selector(&el, &sels[0]));
}

#[test]
fn match_attribute_presence() {
    let el = MockElement::new("a").with_attr("href", "https://example.com");
    let sels = parse_selector_list("[href]").unwrap();
    assert!(matches_selector(&el, &sels[0]));
}

#[test]
fn match_attribute_exact() {
    let el = MockElement::new("input").with_attr("type", "text");
    let sels = parse_selector_list("[type=\"text\"]").unwrap();
    assert!(matches_selector(&el, &sels[0]));
    let sels2 = parse_selector_list("[type=\"password\"]").unwrap();
    assert!(!matches_selector(&el, &sels2[0]));
}

#[test]
fn match_attribute_prefix() {
    let el = MockElement::new("a").with_attr("href", "https://example.com");
    let sels = parse_selector_list("[href^=\"https\"]").unwrap();
    assert!(matches_selector(&el, &sels[0]));
}

#[test]
fn match_attribute_suffix() {
    let el = MockElement::new("a").with_attr("href", "style.css");
    let sels = parse_selector_list("[href$=\".css\"]").unwrap();
    assert!(matches_selector(&el, &sels[0]));
}

#[test]
fn match_attribute_substring() {
    let el = MockElement::new("a").with_attr("href", "https://example.com/page");
    let sels = parse_selector_list("[href*=\"example\"]").unwrap();
    assert!(matches_selector(&el, &sels[0]));
}

#[test]
fn match_universal() {
    let el = MockElement::new("anything");
    let sels = parse_selector_list("*").unwrap();
    assert!(matches_selector(&el, &sels[0]));
}

#[test]
fn match_compound() {
    let el = MockElement::new("div")
        .with_id("main")
        .with_class("content");
    let sels = parse_selector_list("div#main.content").unwrap();
    assert!(matches_selector(&el, &sels[0]));
}

#[test]
fn match_child_combinator() {
    let parent = MockElement::new("div").with_class("parent");
    let child = MockElement {
        parent: Some(Box::new(parent)),
        ..MockElement::new("span")
    };
    let sels = parse_selector_list("div > span").unwrap();
    assert!(matches_selector(&child, &sels[0]));
}

#[test]
fn match_descendant_combinator() {
    let grandparent = MockElement::new("div").with_class("outer");
    let parent = MockElement {
        parent: Some(Box::new(grandparent)),
        ..MockElement::new("section")
    };
    let child = MockElement {
        parent: Some(Box::new(parent)),
        ..MockElement::new("p")
    };
    let sels = parse_selector_list("div p").unwrap();
    assert!(matches_selector(&child, &sels[0]));
}

#[test]
fn match_root() {
    let el = MockElement::new("html").as_root();
    let sels = parse_selector_list(":root").unwrap();
    assert!(matches_selector(&el, &sels[0]));
}

#[test]
fn match_empty() {
    let el = MockElement::new("div");
    let sels = parse_selector_list(":empty").unwrap();
    assert!(matches_selector(&el, &sels[0]));

    let el_with_child = MockElement {
        children: vec![MockElement::new("span")],
        ..MockElement::new("div")
    };
    assert!(!matches_selector(&el_with_child, &sels[0]));
}

#[test]
fn match_first_child() {
    let el = MockElement::new("li");
    let sels = parse_selector_list(":first-child").unwrap();
    assert!(matches_selector(&el, &sels[0]));

    let el_with_prev = MockElement {
        prev_sibling: Some(Box::new(MockElement::new("li"))),
        ..MockElement::new("li")
    };
    assert!(!matches_selector(&el_with_prev, &sels[0]));
}

#[test]
fn match_not() {
    let el = MockElement::new("div").with_class("visible");
    let sels = parse_selector_list(":not(.hidden)").unwrap();
    assert!(matches_selector(&el, &sels[0]));

    let hidden_el = MockElement::new("div").with_class("hidden");
    assert!(!matches_selector(&hidden_el, &sels[0]));
}

#[test]
fn match_is() {
    let el = MockElement::new("h2");
    let sels = parse_selector_list(":is(h1, h2, h3)").unwrap();
    assert!(matches_selector(&el, &sels[0]));

    let p = MockElement::new("p");
    assert!(!matches_selector(&p, &sels[0]));
}

#[test]
fn query_selector_first() {
    let root = MockElement {
        children: vec![
            MockElement::new("div").with_class("a"),
            MockElement::new("div").with_class("b"),
        ],
        ..MockElement::new("body")
    };

    let result = query_selector(&root, "div").unwrap();
    assert!(result.is_some());
    assert_eq!(result.unwrap().local_name(), "div");
}

#[test]
fn query_selector_all_multiple() {
    let root = MockElement {
        children: vec![
            MockElement::new("div").with_class("a"),
            MockElement::new("span"),
            MockElement::new("div").with_class("b"),
        ],
        ..MockElement::new("body")
    };

    let results = query_selector_all(&root, "div").unwrap();
    assert_eq!(results.len(), 2);
}

#[test]
fn match_scope_pseudo_class() {
    let html = MockElement::new("html").as_root();
    let sels = parse_selector_list(":scope").unwrap();
    assert!(matches_selector(&html, &sels[0]));
    assert_eq!(sels[0].specificity(), Specificity::new(0, 1, 0));

    let scope_el = MockElement::new("div").with_scope_flag(true);
    let direct_child = MockElement {
        parent: Some(Box::new(scope_el.clone())),
        ..MockElement::new("div").with_attr("data-sticky-height", "--sticky-header-height")
    };
    let nested_parent = MockElement {
        parent: Some(Box::new(scope_el)),
        ..MockElement::new("section").with_scope_flag(false)
    };
    let grandchild = MockElement {
        parent: Some(Box::new(nested_parent)),
        ..MockElement::new("div").with_attr("data-sticky-height", "--sticky-header-height")
    };

    let sticky =
        parse_selector_list(r#":scope > [data-sticky-height="--sticky-header-height"]"#).unwrap();
    assert!(matches_selector(&direct_child, &sticky[0]));
    assert!(!matches_selector(&grandchild, &sticky[0]));
}

#[test]
fn pseudo_element_never_matches_elements() {
    let div = MockElement::new("div");
    let btn = MockElement::new("button");
    let span_in_div = MockElement {
        parent: Some(Box::new(div.clone())),
        ..MockElement::new("span")
    };

    for raw in [
        "::-webkit-datetime-edit",
        "::-webkit-date-and-time-value",
        "::before",
        "::after",
        "::backdrop",
        "::file-selector-button",
        "button::before",
        "div > span::after",
        "div::before > span",
    ] {
        let sels = parse_selector_list(raw).unwrap();
        assert!(!matches_selector(&div, &sels[0]), "div matched `{raw}`");
        assert!(!matches_selector(&btn, &sels[0]), "button matched `{raw}`");
        assert!(
            !matches_selector(&span_in_div, &sels[0]),
            "span matched `{raw}`"
        );
    }

    let root = MockElement {
        children: vec![div, btn],
        ..MockElement::new("body")
    };
    assert!(
        query_selector_all(&root, "::-webkit-datetime-edit")
            .unwrap()
            .is_empty()
    );
    assert!(
        query_selector_all(&root, "button::before")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn selector_has_pseudo_element_anywhere() {
    let plain = parse_selector_list("div > span.item").unwrap();
    assert!(!selector_has_pseudo_element(&plain[0]));

    for raw in [
        "::-webkit-datetime-edit",
        "button::before",
        "div > span::after",
        "div::before > span",
    ] {
        let sels = parse_selector_list(raw).unwrap();
        assert!(selector_has_pseudo_element(&sels[0]), "missed `{raw}`");
    }

    let tailwind_list = parse_selector_list(
        r#"button, input:where([type="button"], [type="reset"], [type="submit"]), ::file-selector-button"#,
    )
    .unwrap();
    assert_eq!(tailwind_list.len(), 3);
    assert!(!selector_has_pseudo_element(&tailwind_list[0]));
    assert!(!selector_has_pseudo_element(&tailwind_list[1]));
    assert!(selector_has_pseudo_element(&tailwind_list[2]));
}

#[test]
fn normalize_pseudo_element_name_rules() {
    assert_eq!(
        normalize_pseudo_element_name("::before").as_deref(),
        Some("before")
    );
    assert_eq!(
        normalize_pseudo_element_name(":before").as_deref(),
        Some("before")
    );
    assert_eq!(
        normalize_pseudo_element_name("::BEFORE").as_deref(),
        Some("before")
    );
    assert_eq!(
        normalize_pseudo_element_name(":AFTER").as_deref(),
        Some("after")
    );
    assert_eq!(
        normalize_pseudo_element_name(":first-line").as_deref(),
        Some("first-line")
    );
    assert_eq!(
        normalize_pseudo_element_name(":first-letter").as_deref(),
        Some("first-letter")
    );
    assert_eq!(
        normalize_pseudo_element_name("::-webkit-datetime-edit").as_deref(),
        Some("-webkit-datetime-edit")
    );
    assert_eq!(
        normalize_pseudo_element_name("::file-selector-button").as_deref(),
        Some("file-selector-button")
    );
    for invalid in [
        "",
        "   ",
        "before",
        ":placeholder",
        ":-webkit-datetime-edit",
        "::",
        "::---",
        "::before after",
    ] {
        assert_eq!(
            normalize_pseudo_element_name(invalid),
            None,
            "expected None for `{invalid}`"
        );
    }
}

#[test]
fn matches_pseudo_selector_resolution() {
    let card = MockElement::new("div").with_class("card");
    let btn = MockElement {
        parent: Some(Box::new(card.clone())),
        ..MockElement::new("button").with_class("primary")
    };
    let div = MockElement::new("div");

    let tw_dt = parse_selector_list("::-webkit-datetime-edit").unwrap();
    assert!(matches_pseudo_selector(
        &btn,
        &tw_dt[0],
        "::-webkit-datetime-edit"
    ));
    assert!(matches_pseudo_selector(
        &btn,
        &tw_dt[0],
        "-webkit-datetime-edit"
    ));
    assert!(!matches_pseudo_selector(&btn, &tw_dt[0], "::before"));

    let btn_before = parse_selector_list("button::before").unwrap();
    assert!(matches_pseudo_selector(&btn, &btn_before[0], "::before"));
    assert!(matches_pseudo_selector(&btn, &btn_before[0], ":before"));
    assert!(matches_pseudo_selector(&btn, &btn_before[0], "before"));
    assert!(!matches_pseudo_selector(&btn, &btn_before[0], "::after"));
    assert!(!matches_pseudo_selector(&div, &btn_before[0], "::before"));

    // Plain element rules must never match a pseudo-element query.
    let plain_btn = parse_selector_list("button").unwrap();
    assert!(!matches_pseudo_selector(&btn, &plain_btn[0], "::before"));

    // Combinator-linked pseudo-element rule.
    let card_btn_after = parse_selector_list(".card > button.primary::after").unwrap();
    assert!(matches_pseudo_selector(&btn, &card_btn_after[0], "::after"));
    assert!(!matches_pseudo_selector(
        &MockElement::new("button").with_class("primary"),
        &card_btn_after[0],
        "::after"
    ));

    // Pseudo-elements in ancestor compounds or chained pseudo-elements must not match.
    let bad_ancestor = parse_selector_list("div::before > button::after").unwrap();
    assert!(!matches_pseudo_selector(&btn, &bad_ancestor[0], "::after"));

    let bad_non_subject = parse_selector_list("div::before > button").unwrap();
    assert!(!matches_pseudo_selector(
        &btn,
        &bad_non_subject[0],
        "::before"
    ));

    let bad_chained = parse_selector_list("button::before::after").unwrap();
    assert!(!matches_pseudo_selector(&btn, &bad_chained[0], "::before"));
    assert!(!matches_pseudo_selector(&btn, &bad_chained[0], "::after"));
}

#[test]
fn has_respects_relative_combinators_and_anchor_boundaries() {
    use super::ast::{
        Combinator, Component, PseudoClass, RelativeSelector, Selector, SimpleSelector,
    };
    use crate::dom::arena::Dom;
    use crate::dom::element::DomElement;
    use crate::dom::node::{Attribute, NodeId, QualName};

    // DOM:
    // <section class="outer">
    //   <div id="a" class="box">
    //     <div class="mid"><span data-popup-open="1"></span></div>
    //   </div>
    //   <div id="b" class="box">
    //     <span data-popup-open="1"></span>
    //   </div>
    //   <div id="c" class="sib"><em class="leaf"></em></div>
    // </section>
    let mut dom = Dom::new();
    let outer = dom.create_element(
        QualName::new("section"),
        vec![Attribute {
            name: QualName::new("class"),
            value: "outer".into(),
        }],
    );
    dom.append_child(NodeId::DOCUMENT, outer);

    let a = dom.create_element(
        QualName::new("div"),
        vec![
            Attribute {
                name: QualName::new("id"),
                value: "a".into(),
            },
            Attribute {
                name: QualName::new("class"),
                value: "box".into(),
            },
        ],
    );
    dom.append_child(outer, a);
    let mid = dom.create_element(
        QualName::new("div"),
        vec![Attribute {
            name: QualName::new("class"),
            value: "mid".into(),
        }],
    );
    dom.append_child(a, mid);
    let deep_popup = dom.create_element(
        QualName::new("span"),
        vec![Attribute {
            name: QualName::new("data-popup-open"),
            value: "1".into(),
        }],
    );
    dom.append_child(mid, deep_popup);

    let b = dom.create_element(
        QualName::new("div"),
        vec![
            Attribute {
                name: QualName::new("id"),
                value: "b".into(),
            },
            Attribute {
                name: QualName::new("class"),
                value: "box".into(),
            },
        ],
    );
    dom.append_child(outer, b);
    let direct_popup = dom.create_element(
        QualName::new("span"),
        vec![Attribute {
            name: QualName::new("data-popup-open"),
            value: "1".into(),
        }],
    );
    dom.append_child(b, direct_popup);

    let c = dom.create_element(
        QualName::new("div"),
        vec![
            Attribute {
                name: QualName::new("id"),
                value: "c".into(),
            },
            Attribute {
                name: QualName::new("class"),
                value: "sib".into(),
            },
        ],
    );
    dom.append_child(outer, c);
    let leaf = dom.create_element(
        QualName::new("em"),
        vec![Attribute {
            name: QualName::new("class"),
            value: "leaf".into(),
        }],
    );
    dom.append_child(c, leaf);

    let outer_el = DomElement::new(&dom, outer).unwrap();
    let a_el = DomElement::new(&dom, a).unwrap();
    let b_el = DomElement::new(&dom, b).unwrap();
    let c_el = DomElement::new(&dom, c).unwrap();

    let make_has = |comb: Option<Combinator>, inner: &str| {
        let inner_sel = parse_selector_list(inner).unwrap().pop().unwrap();
        Selector::new(
            vec![Component::Simple(SimpleSelector::PseudoClass(
                PseudoClass::Has(vec![RelativeSelector {
                    combinator: comb,
                    selector: inner_sel,
                }]),
            ))],
            Specificity::default(),
        )
    };

    // `:has(> [data-popup-open])`: matches #b (direct child), NOT #a (grandchild) or outer.
    let has_child = make_has(Some(Combinator::Child), "[data-popup-open]");
    assert!(matches_selector(&b_el, &has_child));
    assert!(!matches_selector(&a_el, &has_child));
    assert!(!matches_selector(&outer_el, &has_child));

    // `:has([data-popup-open])` (descendant): matches #a, #b, and outer; NOT #c.
    let has_desc = make_has(None, "[data-popup-open]");
    assert!(matches_selector(&a_el, &has_desc));
    assert!(matches_selector(&b_el, &has_desc));
    assert!(matches_selector(&outer_el, &has_desc));
    assert!(!matches_selector(&c_el, &has_desc));

    // `:has(> .mid span)`: #a has direct child .mid containing span; outer does NOT.
    let has_child_desc = make_has(Some(Combinator::Child), ".mid span");
    assert!(matches_selector(&a_el, &has_child_desc));
    assert!(!matches_selector(&outer_el, &has_child_desc));
    assert!(!matches_selector(&b_el, &has_child_desc));

    // `:has(.outer span)`: anchor boundary forbids matching ancestor `.outer` outside #a!
    let has_outside_anc = make_has(None, ".outer span");
    assert!(!matches_selector(&a_el, &has_outside_anc));
    assert!(!matches_selector(&outer_el, &has_outside_anc));

    // `:has(+ .sib)`: only #b immediately precedes #c.
    let has_next_sib = make_has(Some(Combinator::NextSibling), ".sib");
    assert!(matches_selector(&b_el, &has_next_sib));
    assert!(!matches_selector(&a_el, &has_next_sib));
    assert!(!matches_selector(&c_el, &has_next_sib));

    // `:has(~ .sib)`: both #a and #b have following sibling .sib.
    let has_sub_sib = make_has(Some(Combinator::SubsequentSibling), ".sib");
    assert!(matches_selector(&a_el, &has_sub_sib));
    assert!(matches_selector(&b_el, &has_sub_sib));
    assert!(!matches_selector(&c_el, &has_sub_sib));

    // `:has(+ .sib .leaf)`: #b's immediate next sibling contains .leaf.
    let has_next_sib_desc = make_has(Some(Combinator::NextSibling), ".sib .leaf");
    assert!(matches_selector(&b_el, &has_next_sib_desc));
    assert!(!matches_selector(&a_el, &has_next_sib_desc));
}

#[test]
fn parent_combinator_short_circuits_before_has_traversal() {
    use std::cell::Cell;

    #[derive(Clone)]
    struct CountingEl<'a> {
        tag: &'static str,
        parent: Option<Box<CountingEl<'a>>>,
        child_probes: &'a Cell<usize>,
    }

    impl Element for CountingEl<'_> {
        fn local_name(&self) -> &str {
            self.tag
        }
        fn id(&self) -> Option<&str> {
            None
        }
        fn has_class(&self, _name: &str) -> bool {
            false
        }
        fn has_attribute(&self, _name: &str) -> bool {
            false
        }
        fn attribute_value(&self, _name: &str) -> Option<&str> {
            None
        }
        fn parent_element(&self) -> Option<Self> {
            self.parent.as_deref().cloned()
        }
        fn prev_sibling_element(&self) -> Option<Self> {
            None
        }
        fn next_sibling_element(&self) -> Option<Self> {
            None
        }
        fn first_child_element(&self) -> Option<Self> {
            self.child_probes.set(self.child_probes.get() + 1);
            None
        }
        fn last_child_element(&self) -> Option<Self> {
            None
        }
    }

    let probes = Cell::new(0usize);
    let parent = CountingEl {
        tag: "div",
        parent: None,
        child_probes: &probes,
    };
    let child = CountingEl {
        tag: "span",
        parent: Some(Box::new(parent)),
        child_probes: &probes,
    };

    // Parent selector `[data-truncated-list]` fails, so `:has(...)` must NOT probe children.
    let failing = parse_selector_list("[data-truncated-list] > :has([data-popup-open])").unwrap();
    assert!(!matches_selector(&child, &failing[0]));
    assert_eq!(
        probes.get(),
        0,
        "failing parent combinator must short-circuit before :has() probes children"
    );

    // When parent selector `div` succeeds, `:has(...)` is evaluated.
    let passing_parent = parse_selector_list("div > :has([data-popup-open])").unwrap();
    assert!(!matches_selector(&child, &passing_parent[0]));
    assert_eq!(probes.get(), 1);

    // Complex `:not(:where(.a, .a *))` containing a combinator must also defer
    // until after the outer ancestor combinator `.x-commerce` is checked.
    let complex_not =
        parse_selector_list(".x-commerce :not(:where(.not-x-commerce, .not-x-commerce *))")
            .unwrap();
    assert!(!matches_selector(&child, &complex_not[0]));
    let complex_not_has =
        parse_selector_list("[data-truncated-list] > :not(:has([data-popup-open]))").unwrap();
    assert!(!matches_selector(&child, &complex_not_has[0]));
    assert_eq!(
        probes.get(),
        1,
        "failing parent combinator must also short-circuit before :not(:has(...))"
    );
}
