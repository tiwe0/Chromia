//! The places of elements among their siblings, for `:nth-child()` and the like.

use super::arena::Dom;
use super::node::{ElementData, Node, NodeId, QualName};
use crate::layout::fast_hash::FastMap;
use std::iter::successors;

/// Up to so many siblings are counted anew for each element.
const FEW: usize = 32;

/// Which siblings count, and where the first one is.
#[derive(Clone, Copy)]
pub(crate) struct Among {
    /// Only those with the same name and namespace.
    pub(crate) its_type: bool,
    pub(crate) from_end: bool,
}

/// Where an element stands among its siblings and among those of its type. The
/// first number counts from the start and the second one from the end.
#[derive(Clone, Copy)]
struct Place {
    among_all: [i32; 2],
    among_type: [i32; 2],
}

/// Where elements with many siblings stand. Counting for each of them anew
/// would take very long in a long list or table.
#[derive(Default)]
pub(super) struct Places {
    /// The version of the tree that they belong to.
    version: u64,
    places: FastMap<NodeId, Place>,
    /// The parents of all elements that were asked for, and whether `places`
    /// has their children.
    parents: FastMap<NodeId, bool>,
}

pub(super) fn is_same_type(a: &QualName, b: &QualName) -> bool {
    a.local == b.local && a.ns == b.ns
}

impl Dom {
    /// The place of the element `id` among its siblings, counted from 1.
    pub(crate) fn place_of(&self, id: NodeId, among: Among) -> i32 {
        let Some(node) = self.get(id) else {
            return 1;
        };
        let own = node.as_element();
        let counts = |sibling: &&Node| {
            let is_wanted = |other: &ElementData| {
                !among.its_type || own.is_some_and(|own| is_same_type(&own.name, &other.name))
            };
            sibling.as_element().is_some_and(is_wanted)
        };
        let step = |node: &&Node| {
            let next = match among.from_end {
                true => node.next_sibling,
                false => node.prev_sibling,
            };
            self.get(next?)
        };
        let mut others = successors(step(&node), step);
        let near = others.by_ref().take(FEW).filter(counts).count();
        let Some(next) = others.next() else {
            return 1 + near as i32;
        };
        if let Some(place) = self.known_place(node) {
            let places = match among.its_type {
                true => place.among_type,
                false => place.among_all,
            };
            return places[usize::from(among.from_end)];
        }
        let far = std::iter::once(next).chain(others).filter(counts).count();
        1 + (near + far) as i32
    }

    /// The place of `node`, or `None` if nobody has asked for one of its
    /// siblings yet: a single element is counted sooner than all.
    fn known_place(&self, node: &Node) -> Option<Place> {
        let mut known = self.places.try_borrow_mut().ok()?;
        if known.version != self.version() {
            *known = Places {
                version: self.version(),
                ..Places::default()
            };
        }
        if let Some(place) = known.places.get(&node.id) {
            return Some(*place);
        }
        match known.parents.get_mut(&node.parent?) {
            Some(is_known) if !*is_known => *is_known = true,
            Some(_) => return None,
            None => {
                known.parents.insert(node.parent?, false);
                return None;
            }
        }
        self.count_children(node.parent?, &mut known.places);
        known.places.get(&node.id).copied()
    }

    fn count_children(&self, parent: NodeId, places: &mut FastMap<NodeId, Place>) {
        let first = self
            .get(parent)
            .and_then(|node| self.get(node.first_child?));
        let children = successors(first, |node| self.get(node.next_sibling?));
        let elements: Vec<_> = children
            .filter_map(|node| Some((node.id, &node.as_element()?.name)))
            .collect();

        let mut of_type: FastMap<_, i32> = FastMap::default();
        places.reserve(elements.len());
        for (before, (id, name)) in elements.iter().enumerate() {
            let same = of_type.entry((&name.ns, &name.local)).or_default();
            *same += 1;
            let place = Place {
                among_all: [before as i32 + 1, (elements.len() - before) as i32],
                among_type: [*same, 0],
            };
            places.insert(*id, place);
        }
        // Only now it is known how many there are of each type.
        for (id, name) in &elements {
            if let Some(place) = places.get_mut(id) {
                let all = of_type[&(&name.ns, &name.local)];
                place.among_type[1] = all - place.among_type[0] + 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_parser::parse_html;

    /// The places of all children of the first `<ul>`, each counted by hand.
    fn check(dom: &Dom) {
        let list = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "ul")[0];
        let items = dom.child_elements(list);
        let name = |id: &NodeId| {
            dom.get(*id)
                .unwrap()
                .as_element()
                .unwrap()
                .name
                .local
                .clone()
        };
        for (i, id) in items.iter().enumerate() {
            for its_type in [false, true] {
                let counts = |other: &&NodeId| !its_type || name(other) == name(id);
                let before = items[..i].iter().filter(counts).count();
                let behind = items[i + 1..].iter().filter(counts).count();
                for (from_end, others) in [(false, before), (true, behind)] {
                    let among = Among { its_type, from_end };
                    assert_eq!(dom.place_of(*id, among), others as i32 + 1, "{i}");
                }
            }
        }
    }

    #[test]
    fn places_in_long_lists() {
        for length in [0, 1, FEW, FEW + 1, 500] {
            let item = |i: usize| ["<li>a", "<li>b</li> ", "<p>c</p>", "<!-- d -->"][i % 7 % 4];
            let items: String = (0..length).map(item).collect();
            let mut dom = parse_html(&format!("<ul>{items}</ul>"));
            check(&dom);

            // They follow the changes of the list.
            let list = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "ul")[0];
            let items = dom.child_elements(list);
            for id in items.iter().step_by(3) {
                dom.detach(*id);
            }
            check(&dom);
            if let Some(last) = items.get(1) {
                dom.append_child(list, *last);
                check(&dom);
            }
        }
    }

    #[test]
    fn counted_once_for_all() {
        let dom = parse_html(&format!("<ul>{}</ul>", "<li>".repeat(100)));
        let list = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "ul")[0];
        let among = Among {
            its_type: false,
            from_end: false,
        };
        let items = dom.child_elements(list);
        assert_eq!(dom.place_of(items[20], among), 21);
        assert!(dom.places.borrow().parents.is_empty());
        assert_eq!(dom.place_of(items[98], among), 99);
        assert!(dom.places.borrow().places.is_empty());
        assert_eq!(dom.place_of(items[99], among), 100);
        assert_eq!(dom.places.borrow().places.len(), 100);
    }
}
