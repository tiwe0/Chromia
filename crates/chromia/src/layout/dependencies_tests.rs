use super::*;
use crate::css_selectors::parse_selector_list;

fn dependencies(selectors: &str) -> Dependencies {
    let mut dependencies = Dependencies::default();
    for selector in &parse_selector_list(selectors).expect("a selector") {
        dependencies.add(selector);
    }
    dependencies
}

#[test]
fn elements_with_has_are_above_or_before() {
    for (selector, way) in [
        (":has(> x)", Way::Parent),
        (":has(> x + y)", Way::Parent),
        (":has(x)", Way::Above),
        (":has(> x y)", Way::Above),
        (":has(x:not(.y, .z))", Way::Above),
        (":has(+ x)", Way::Previous),
        (":has(+ x + y)", Way::Before),
        (":has(+ x:last-child)", Way::Before),
        (":has(~ x)", Way::Before),
        (":has(+ x > y)", Way::BeforeOrAbove),
        (":has(~ x y)", Way::BeforeOrAbove),
        (":has(x:not(y z))", Way::Above),
        (":has(~ :is(x y))", Way::Before),
    ] {
        assert_eq!(dependencies(selector).has_rule(0).way, way, "{selector}");
    }
}

/// The `y` of `:has(:is(.a y))` counts, and it is in the element with the class.
#[test]
fn others_may_count_because_of_a_class() {
    use Reach::*;

    for (selector, places) in [
        (":has(.a)", &[Itself][..]),
        (":has(x .a + y)", &[Itself]),
        (":has(:is(x .a))", &[Itself]),
        (":has(:nth-child(2 of .a))", &[Itself]),
        (":has(:is(.a x))", &[Inside]),
        (":has(:is(.a > x + y))", &[Inside]),
        (":has(:not(.a + x))", &[Beside]),
        (":has(:is(x:nth-child(2 of .a) y))", &[Around]),
        (":has(:is(.a ~ x y))", &[Around]),
        (":has(:is(.a, .a x))", &[Itself, Inside]),
    ] {
        let rules = dependencies(selector);
        let numbers = rules.by_mention.of(&AncestorKey::Class("a".to_string()));
        let found: Vec<_> = numbers
            .iter()
            .map(|&number| rules.has_rule(number).counting)
            .collect();
        assert_eq!(found, places, "{selector}");
    }
}

#[test]
fn a_rule_with_has_may_be_about_others() {
    for (selector, reach) in [
        ("a:has(b)", Reach::Itself),
        ("x + y a:has(b)", Reach::Itself),
        (":is(a:has(b), c)", Reach::Itself),
        ("a:has(b) + c", Reach::Beside),
        (":nth-child(2 of a:has(b))", Reach::Beside),
        ("a:has(b) c", Reach::Inside),
        ("a:has(b) c + d", Reach::Inside),
        (":is(a:has(b) c) d", Reach::Inside),
        ("a:has(b) + c d", Reach::Around),
        (":nth-child(2 of a:has(b)) c", Reach::Around),
    ] {
        let dependencies = dependencies(selector);
        let number = dependencies.has_rule(0).dependents;
        assert_eq!(dependencies.dependents(number).reach, reach, "{selector}");
    }
}

#[test]
fn rules_are_found_by_what_an_element_needs_for_them() {
    let class = |name: &str| AncestorKey::Class(name.to_string());
    let rules = dependencies(
        ":has(p.a), :has(.b .c), :has(:is(.d, .e)), :has(:not(.f)), :has(.g:first-child)",
    );
    let numbers = ["a", "b", "c", "d", "e", "f", "g"].map(|name| rules.by_need.of(&class(name)));
    assert_eq!(numbers, [&[0][..], &[1], &[1], &[2], &[2], &[], &[4]]);
    assert_eq!(rules.by_mention.of(&class("f")), [3]);
    assert_eq!(
        (&rules.by_any[..], &rules.by_order[..]),
        (&[3][..], &[4][..])
    );
}

/// A class above an element that the masks of the ancestors show needs no more.
#[test]
fn only_hidden_classes_above_an_element_are_noted() {
    let class = AncestorKey::Class("a".to_string());
    for (selector, is_noted) in [
        (".a b", false),
        ("c:has(d) .a b", false),
        ("b:not(.a)", false),
        ("c:not(.a) + b", false),
        (":not(.a) b", true),
        (":is(.a b, c)", true),
        ("c:not(.a) + d b", true),
        (".a:has(c) b", true),
    ] {
        let dependencies = dependencies(selector);
        let noted = !dependencies.by_key.of(&class).is_empty();
        assert_eq!(noted, is_noted, "{selector}");
    }
    let parts = dependencies("[class*=a] b, [x=a] b, [x] b");
    let by_name = |name: &str| parts.by_key.of(&AncestorKey::Attr(name.to_string())).len();
    assert_eq!((by_name("class"), by_name("x")), (1, 0));
}

#[test]
fn a_selector_that_is_nested_too_deep_is_not_ignored() {
    let nested = |depth: usize| {
        let mut selector = "a:has(b)".to_string();
        for _ in 0..depth {
            selector = format!(":is({selector})");
        }
        dependencies(&selector)
    };
    assert!(!nested(5).is_unclear && nested(5).include_has());
    assert!(nested(20).is_unclear && nested(20).include_has());
    let inside = format!("a:has({}b{})", ":is(".repeat(20), ")".repeat(20));
    assert!(dependencies(&inside).is_unclear);
}
