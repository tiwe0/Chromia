//! Unit tests of the selector parser. What it has in common with Chrome is in
//! `tests/like_chrome.rs`.

use super::*;

#[test]
fn nesting_without_end_takes_no_stack() {
    for level in [
        ":not(",
        ":is(",
        ":where(",
        ":has(",
        ":nth-child(1 of ",
        ":f(",
    ] {
        let open = level.repeat(100_000);
        let _ = parse_selector_list(&open);
        let _ = parse_selector_list(&format!("{open}a{}", ")".repeat(100_000)));
    }
    let deep = format!("{}a{}", ":not(".repeat(50), ")".repeat(50));
    assert!(parse_selector_list(&deep).is_ok());
}

#[test]
fn functions_may_hold_functions() {
    for selector in [":is(:not(.a), .b)", ":is(.b, :not(.a))"] {
        let list = parse_selector_list(selector).unwrap();
        let [Component::Simple(SimpleSelector::PseudoClass(PseudoClass::Is(inner)))] =
            list[0].components()
        else {
            panic!("{selector}: {list:?}");
        };
        assert_eq!(inner.len(), 2, "{selector}");
    }
}

#[test]
fn parse_type_selector() {
    let list = parse_selector_list("div").unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0].components(),
        &[Component::Simple(SimpleSelector::Type("div".into()))]
    );
}

#[test]
fn parse_class_selector() {
    let list = parse_selector_list(".foo").unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0].components(),
        &[Component::Simple(SimpleSelector::Class("foo".into()))]
    );
}

#[test]
fn parse_id_selector() {
    let list = parse_selector_list("#bar").unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0].components(),
        &[Component::Simple(SimpleSelector::Id("bar".into()))]
    );
}

#[test]
fn parse_universal() {
    let list = parse_selector_list("*").unwrap();
    assert_eq!(
        list[0].components(),
        &[Component::Simple(SimpleSelector::Universal)]
    );
}

#[test]
fn parse_compound() {
    let list = parse_selector_list("div.foo#bar").unwrap();
    // Stored right-to-left, so reversed from parse order
    let comps = list[0].components();
    assert_eq!(comps.len(), 3);
    // Right-to-left: #bar, .foo, div
    assert!(matches!(&comps[0], Component::Simple(SimpleSelector::Id(s)) if s == "bar"));
    assert!(matches!(&comps[1], Component::Simple(SimpleSelector::Class(s)) if s == "foo"));
    assert!(matches!(&comps[2], Component::Simple(SimpleSelector::Type(s)) if s == "div"));
}

#[test]
fn parse_descendant() {
    let list = parse_selector_list("div span").unwrap();
    let comps = list[0].components();
    // RTL: span, Descendant, div
    assert_eq!(comps.len(), 3);
    assert!(matches!(&comps[0], Component::Simple(SimpleSelector::Type(s)) if s == "span"));
    assert_eq!(comps[1], Component::Combinator(Combinator::Descendant));
    assert!(matches!(&comps[2], Component::Simple(SimpleSelector::Type(s)) if s == "div"));
}

#[test]
fn parse_child_combinator() {
    let list = parse_selector_list("div > span").unwrap();
    let comps = list[0].components();
    assert_eq!(comps.len(), 3);
    assert!(matches!(&comps[0], Component::Simple(SimpleSelector::Type(s)) if s == "span"));
    assert_eq!(comps[1], Component::Combinator(Combinator::Child));
}

#[test]
fn parse_next_sibling() {
    let list = parse_selector_list("h1 + p").unwrap();
    let comps = list[0].components();
    assert_eq!(comps[1], Component::Combinator(Combinator::NextSibling));
}

#[test]
fn parse_subsequent_sibling() {
    let list = parse_selector_list("h1 ~ p").unwrap();
    let comps = list[0].components();
    assert_eq!(
        comps[1],
        Component::Combinator(Combinator::SubsequentSibling)
    );
}

#[test]
fn parse_selector_list_comma() {
    let list = parse_selector_list("h1, h2, h3").unwrap();
    assert_eq!(list.len(), 3);
}

#[test]
fn parse_attribute_presence() {
    let list = parse_selector_list("[href]").unwrap();
    assert!(matches!(
        &list[0].components()[0],
        Component::Simple(SimpleSelector::Attribute(a)) if a.name == "href" && a.value.is_none()
    ));
}

#[test]
fn parse_attribute_exact() {
    let list = parse_selector_list("[type=\"text\"]").unwrap();
    assert!(matches!(
        &list[0].components()[0],
        Component::Simple(SimpleSelector::Attribute(a))
            if a.name == "type"
                && a.value.as_ref().is_some_and(|value| {
                    value.text == "text" && value.operator == AttributeOperator::Exact
                })
    ));
}

#[test]
fn parse_attribute_case_insensitive() {
    let list = parse_selector_list("[type=\"text\" i]").unwrap();
    assert!(matches!(
        &list[0].components()[0],
        Component::Simple(SimpleSelector::Attribute(a))
            if a.value.as_ref().is_some_and(|value| {
                value.case_sensitivity == CaseSensitivity::CaseInsensitive
            })
    ));
}

#[test]
fn parse_pseudo_class_hover() {
    let list = parse_selector_list("a:hover").unwrap();
    let comps = list[0].components();
    assert!(matches!(
        &comps[0],
        Component::Simple(SimpleSelector::PseudoClass(PseudoClass::Hover))
    ));
}

#[test]
fn parse_pseudo_first_child() {
    let list = parse_selector_list(":first-child").unwrap();
    assert!(matches!(
        &list[0].components()[0],
        Component::Simple(SimpleSelector::PseudoClass(PseudoClass::FirstChild))
    ));
}

#[test]
fn parse_nth_child() {
    let list = parse_selector_list(":nth-child(2n+1)").unwrap();
    assert!(matches!(
        &list[0].components()[0],
        Component::Simple(SimpleSelector::PseudoClass(PseudoClass::NthChild(
            NthExpr { a: 2, b: 1 },
            None
        )))
    ));
}

#[test]
fn parse_not() {
    let list = parse_selector_list(":not(.hidden)").unwrap();
    assert!(matches!(
        &list[0].components()[0],
        Component::Simple(SimpleSelector::PseudoClass(PseudoClass::Not(_)))
    ));
}

#[test]
fn parse_is() {
    let list = parse_selector_list(":is(h1, h2, h3)").unwrap();
    if let Component::Simple(SimpleSelector::PseudoClass(PseudoClass::Is(inner))) =
        &list[0].components()[0]
    {
        assert_eq!(inner.len(), 3);
    } else {
        panic!("Expected :is()");
    }
}

#[test]
fn parse_pseudo_element_before() {
    let list = parse_selector_list("p::before").unwrap();
    let comps = list[0].components();
    assert!(matches!(
        &comps[0],
        Component::Simple(SimpleSelector::PseudoElement(PseudoElement::Before))
    ));
}

#[test]
fn parse_nesting_selector() {
    let list = parse_selector_list("& .child").unwrap();
    let comps = list[0].components();
    // RTL: .child, Descendant, &
    assert!(matches!(
        &comps[2],
        Component::Simple(SimpleSelector::Nesting)
    ));
}

#[test]
fn specificity_computed() {
    let list = parse_selector_list("#main .content > p:first-child").unwrap();
    let spec = list[0].specificity();
    // #main = (1,0,0), .content = (0,1,0), p = (0,0,1), :first-child = (0,1,0)
    assert_eq!(spec, Specificity::new(1, 2, 1));
}

#[test]
fn parse_empty_selector_is_error() {
    assert!(parse_selector_list("").is_err());
}
