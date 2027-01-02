//! The matcher against one that does what the standard says, step by step and
//! without a thought for speed, on random trees and selectors.

use super::ast::*;
use super::{Element, matches_selector, parse_selector_list};
use crate::dom::{Dom, DomElement, NodeId};
use crate::html_parser::parse_html;
use std::iter::successors;

/// Xorshift, so that a failure can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    fn tree(&mut self, size: usize) -> String {
        let mut html = String::new();
        let mut depth = 0;
        for _ in 0..size {
            let (tag, class) = (self.pick(&["b", "i"]), self.pick(&["x", "y", "z", "x y"]));
            html += &format!("<{tag} class='{class}'>");
            depth += 1;
            // Most branches are deep, some parents have many children.
            while depth > 0 && self.below(5) < 2 {
                html += "</b></i>";
                depth -= 1;
            }
        }
        html
    }

    fn compound(&mut self, nesting: usize) -> String {
        let simple = [
            "b",
            "i",
            ".x",
            ".y",
            ".z",
            "*",
            ".x.y",
            "b.x",
            ":scope",
            "&",
            ":first-child",
            ":last-child",
            ":only-child",
            ":empty",
            ":first-of-type",
            ":last-of-type",
            ":only-of-type",
            ":nth-child(2n+1)",
            ":nth-last-child(-n+2)",
            ":nth-of-type(2)",
            ":nth-last-of-type(2n)",
            "b:nth-child(2)",
        ];
        if nesting == 0 || self.below(4) > 0 {
            return self.pick(&simple).to_string();
        }
        let inner = (self.complex(nesting - 1), self.complex(nesting - 1));
        let (a, b) = inner;
        match self.below(6) {
            0 => format!(":not({a})"),
            1 => format!(":not({a}, {b})"),
            2 => format!(":is({a}, {b})"),
            3 => format!(".x:where({a}, {b})"),
            4 => format!(":nth-child(2n+1 of {a}, {b})"),
            _ => format!(":nth-last-child(2 of {a})"),
        }
    }

    fn complex(&mut self, nesting: usize) -> String {
        let mut selector = self.compound(nesting);
        for _ in 0..self.below(5) {
            selector += self.pick(&[" ", " ", " > ", " + ", " ~ ", " ~ "]);
            selector += &self.compound(nesting);
        }
        selector
    }

    fn selector(&mut self) -> String {
        if self.below(3) > 0 {
            return self.complex(1);
        }
        let way = self.pick(&["", "", "> ", "+ ", "~ "]);
        let inner = self.complex(0);
        let before = self.pick(&["", "", ".x ", ".y > "]);
        let behind = self.pick(&["", "", " .z", " ~ .y"]);
        format!("{before}:has({way}{inner}){behind}")
    }
}

type El<'a> = DomElement<'a>;

fn parents<'a>(element: &El<'a>) -> impl Iterator<Item = El<'a>> {
    successors(element.parent_element(), Element::parent_element)
}

fn before<'a>(element: &El<'a>) -> impl Iterator<Item = El<'a>> {
    successors(
        element.prev_sibling_element(),
        Element::prev_sibling_element,
    )
}

fn behind<'a>(element: &El<'a>) -> impl Iterator<Item = El<'a>> {
    successors(
        element.next_sibling_element(),
        Element::next_sibling_element,
    )
}

/// Whether `to` stands to the left of `element` as `combinator` says, and fits.
fn leads(element: &El, combinator: Combinator, mut to: impl FnMut(&El) -> bool) -> bool {
    match combinator {
        Combinator::Child => parents(element).take(1).any(|e| to(&e)),
        Combinator::Descendant => parents(element).any(|e| to(&e)),
        Combinator::NextSibling => before(element).take(1).any(|e| to(&e)),
        Combinator::SubsequentSibling => before(element).any(|e| to(&e)),
    }
}

/// `anchor` is the element whose `:has()` holds the selector.
fn fits(element: &El, components: &[Component], anchor: Option<(Combinator, &El)>) -> bool {
    let is_combinator = |c: &Component| matches!(c, Component::Combinator(_));
    let end = components.iter().position(is_combinator);
    let (compound, rest) = components.split_at(end.unwrap_or(components.len()));
    let all = compound.iter().all(|component| match component {
        Component::Simple(simple) => fits_simple(element, simple),
        Component::Combinator(_) => false,
    });
    all && match (rest, anchor) {
        ([Component::Combinator(combinator), rest @ ..], _) => {
            leads(element, *combinator, |e| fits(e, rest, anchor))
        }
        (_, Some((combinator, anchor))) => leads(element, combinator, |e| e.same_element(anchor)),
        _ => true,
    }
}

fn fits_any(element: &El, list: &SelectorList) -> bool {
    list.iter().any(|s| fits(element, s.components(), None))
}

fn fits_simple(element: &El, simple: &SimpleSelector) -> bool {
    let is_same = |other: &El| element.local_name() == other.local_name();
    let place = |others: &mut dyn Iterator<Item = El>| others.count() as i32 + 1;
    let SimpleSelector::PseudoClass(class) = simple else {
        return match simple {
            SimpleSelector::Type(name) => element.local_name() == name,
            SimpleSelector::Class(name) => {
                let classes = element.attribute_value("class").unwrap_or_default();
                classes.split(' ').any(|class| class == name)
            }
            SimpleSelector::Universal => true,
            SimpleSelector::Nesting => element.local_name() == "html",
            other => panic!("{other:?}"),
        };
    };
    match class {
        PseudoClass::Scope => element.local_name() == "html",
        PseudoClass::Empty => element.first_child_element().is_none(),
        PseudoClass::FirstChild => before(element).count() == 0,
        PseudoClass::LastChild => behind(element).count() == 0,
        PseudoClass::OnlyChild => before(element).chain(behind(element)).count() == 0,
        PseudoClass::FirstOfType => !before(element).any(|e| is_same(&e)),
        PseudoClass::LastOfType => !behind(element).any(|e| is_same(&e)),
        PseudoClass::OnlyOfType => !before(element).chain(behind(element)).any(|e| is_same(&e)),
        PseudoClass::NthChild(nth, None) => nth.matches(place(&mut before(element))),
        PseudoClass::NthLastChild(nth, None) => nth.matches(place(&mut behind(element))),
        PseudoClass::NthChild(nth, Some(of)) => {
            fits_any(element, of)
                && nth.matches(place(&mut before(element).filter(|e| fits_any(e, of))))
        }
        PseudoClass::NthLastChild(nth, Some(of)) => {
            fits_any(element, of)
                && nth.matches(place(&mut behind(element).filter(|e| fits_any(e, of))))
        }
        PseudoClass::NthOfType(nth) => nth.matches(place(&mut before(element).filter(is_same))),
        PseudoClass::NthLastOfType(nth) => nth.matches(place(&mut behind(element).filter(is_same))),
        PseudoClass::Is(list) | PseudoClass::Where(list) => fits_any(element, list),
        PseudoClass::Not(list) => !fits_any(element, list),
        PseudoClass::Has(relatives) => relatives.iter().any(|relative| {
            let way = relative.combinator.unwrap_or(Combinator::Descendant);
            let components = relative.selector.components();
            all_elements(element.dom)
                .iter()
                .any(|e| fits(e, components, Some((way, element))))
        }),
        other => panic!("{other:?}"),
    }
}

fn all_elements(dom: &Dom) -> Vec<El<'_>> {
    let nodes = dom.preorder(NodeId::DOCUMENT);
    nodes.filter_map(|node| El::new(dom, node.id)).collect()
}

#[test]
fn as_the_standard_says() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut found = 0;
    for _ in 0..60 {
        let size = 1 + random.below(40);
        let html = random.tree(size);
        let dom = parse_html(&html);
        for _ in 0..40 {
            let text = random.selector();
            let selectors = parse_selector_list(&text).expect(&text);
            for element in all_elements(&dom) {
                let wanted = fits(&element, selectors[0].components(), None);
                let fits = matches_selector(&element, &selectors[0]);
                assert_eq!(fits, wanted, "{text}\n{element:?}\n{html}");
                found += usize::from(fits);
            }
        }
    }
    assert!(found > 5_000, "{found} are not enough to tell");
}

/// To look at every way to fit these would take longer than there is time.
#[test]
fn many_ways_to_fit_take_no_time() {
    let deep = "<b class=x>".repeat(300);
    let wide = "<b class=x></b>".repeat(300);
    let dom = parse_html(&format!("{deep}<p></p>{wide}<i></i>"));
    let elements = all_elements(&dom);
    let last = elements.last().unwrap();
    assert_eq!(last.local_name(), "i");

    for (way, repeated) in [
        (" ", " .x"),
        (" ~ ", " ~ .x"),
        (" > ", " .x > .x"),
        (" + ", " ~ .x + .x"),
    ] {
        for (first, wanted) in [("html", way == " " || way == " > "), ("u", false)] {
            let text = format!("{first}{}{way}i", repeated.repeat(12));
            for selector in [
                text.clone(),
                format!("i:is({text})"),
                format!("i:not(:not({text}))"),
            ] {
                let selectors = parse_selector_list(&selector).expect(&selector);
                let fits = matches_selector(last, &selectors[0]);
                assert_eq!(fits, wanted, "{selector}");
            }
            let has = format!(":has({text})");
            let selectors = parse_selector_list(&has).expect(&has);
            let fitting = elements
                .iter()
                .filter(|e| matches_selector(*e, &selectors[0]));
            assert!(fitting.count() < 300, "{has}");
        }
    }
}
