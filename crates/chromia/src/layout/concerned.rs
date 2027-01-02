//! Finds the elements whose style a change may alter although it happens to
//! others.
//!
//! [`Dependencies`] tells for which rules it counts. Elements with a `:has()` are
//! above the change or before it, and the others below. The search looks no further
//! than at what an element needs for a rule, so some are found whose style stays
//! as it is.

use std::collections::BTreeMap;
use std::iter::successors;

use super::bloom::AncestorKey;
use super::dependencies::{Dependencies, Dependents, HasRule, Reach, Way};
use super::fast_hash::split_ascii_whitespace;
use crate::dom::node::{Node, NodeId};
use crate::dom::{Dom, node::ElementData};

/// A place among the children of `parent`, where some left or others came.
#[derive(Debug, Clone, Copy)]
pub struct Gap {
    pub parent: NodeId,
    /// The child before the place, if any.
    pub previous: Option<NodeId>,
    /// The child behind it.
    pub next: Option<NodeId>,
}

/// From where the elements with a `:has()` are looked for.
#[derive(Clone, Copy)]
struct Spot {
    /// The element that has changed. There is none where some came or left.
    at: Option<NodeId>,
    above: Option<NodeId>,
    before: Option<NodeId>,
}

/// Where dependents are looked for.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Scope {
    /// The raw number of the node that they are in.
    root: u32,
    /// Whether they may be in its children too.
    is_deep: bool,
}

/// It would take longer to find them than to lay the page out anew.
pub(super) struct TooMany;

/// The elements that were found.
pub(super) struct Concerned {
    pub(super) elements: Vec<NodeId>,
    /// How many more elements may be looked at.
    pub(super) patience: usize,
    /// Whether there are some below the change.
    pub(super) include_dependents: bool,
}

pub(super) struct Search<'a> {
    dom: &'a Dom,
    rules: &'a Dependencies,
    patience: usize,
    found: Vec<NodeId>,
    /// With the numbers of the dependents.
    scopes: BTreeMap<Scope, Vec<u32>>,
    /// Whether elements with a `:has()` were looked for below the change.
    has_looked_below: bool,
}

impl<'a> Search<'a> {
    pub(super) fn new(dom: &'a Dom, rules: &'a Dependencies, patience: usize) -> Self {
        Self {
            dom,
            rules,
            patience,
            found: Vec::new(),
            scopes: BTreeMap::new(),
            has_looked_below: false,
        }
    }

    /// Some trees left the place `gap`, or came there.
    pub(super) fn after_exchange(
        &mut self,
        gap: Gap,
        trees: impl Iterator<Item = NodeId>,
    ) -> Result<(), TooMany> {
        let rules = self.rules;
        let mut hits = Vec::new();
        let mut has_elements = false;
        for root in trees {
            for node in self.dom.preorder(root) {
                self.look_at(1)?;
                let Some(element) = node.as_element() else {
                    continue;
                };
                has_elements = true;
                rules.by_need.of_element(element, |found| {
                    let counts =
                        |&&rule: &&u32| node.id == root || rules.has_rule(rule).way.is_deep();
                    hits.extend(found.iter().filter(counts));
                });
            }
        }
        if has_elements {
            hits.extend(&rules.by_any);
            hits.extend(&rules.by_order);
            if let Some(next) = self.next_element(gap.next)? {
                rules.by_need.of_element(next, |found| {
                    let counts = |&&rule: &&u32| rules.has_rule(rule).looks_at_next;
                    hits.extend(found.iter().filter(counts));
                });
            }
        }
        let spot = Spot {
            at: None,
            above: Some(gap.parent),
            before: gap.previous,
        };
        self.look_from(spot, hits)?;
        self.after_filling(gap.parent)
    }

    /// The tree `root` is back where it was at the last layout, or beside it.
    pub(super) fn after_return(&mut self, root: NodeId) -> Result<(), TooMany> {
        for &rule in &self.rules.by_siblings {
            self.try_at(rule, Some(root))?;
        }
        Ok(())
    }

    /// The attribute `name` of the element `id` has another value.
    pub(super) fn after_attribute(
        &mut self,
        id: NodeId,
        name: &str,
        old: Option<&str>,
        new: Option<&str>,
    ) -> Result<(), TooMany> {
        let rules = self.rules;
        let (mut hits, mut dependents) = (Vec::new(), Vec::new());
        let mut look_up = |key: AncestorKey| {
            hits.extend(rules.by_mention.of(&key));
            dependents.extend(rules.by_key.of(&key));
        };
        let (old, new) = (old.unwrap_or_default(), new.unwrap_or_default());
        match name {
            "class" => {
                for (classes, others) in [(old, new), (new, old)] {
                    let is_other = |class: &&str| {
                        let mut others = split_ascii_whitespace(others);
                        others.all(|other| other != *class)
                    };
                    for class in split_ascii_whitespace(classes).filter(is_other) {
                        look_up(AncestorKey::Class(class.to_string()));
                    }
                }
            }
            "id" => {
                look_up(AncestorKey::Id(old.to_string()));
                look_up(AncestorKey::Id(new.to_string()));
            }
            _ => {}
        }
        look_up(AncestorKey::Attr(name.to_string()));
        self.look_from(self.place_of(id), hits)?;
        for number in dependents {
            self.reach_from(number, id);
        }
        Ok(())
    }

    /// Something in the element `id` is new or gone, so it may be `:empty` now.
    pub(super) fn after_filling(&mut self, id: NodeId) -> Result<(), TooMany> {
        self.look_from(self.place_of(id), self.rules.by_emptiness.clone())
    }

    /// The custom element `id` is `:defined` now.
    pub(super) fn after_definition(&mut self, id: NodeId) -> Result<(), TooMany> {
        self.look_from(self.place_of(id), self.rules.by_definition.clone())?;
        for &number in &self.rules.by_own_definition {
            self.reach_from(number, id);
        }
        Ok(())
    }

    /// All elements that are concerned.
    pub(super) fn finish(mut self) -> Result<Concerned, TooMany> {
        let scopes = std::mem::take(&mut self.scopes);
        let include_dependents = !scopes.is_empty() || self.has_looked_below;
        for (Scope { root, is_deep }, numbers) in scopes {
            let root = NodeId::from_raw(root);
            if is_deep {
                self.look_for(&numbers, self.dom.preorder(root).skip(1))?;
            } else {
                let first = self.dom.get(root).and_then(|root| root.first_child);
                let children = successors(first.and_then(|id| self.dom.get(id)), |child| {
                    self.dom.get(child.next_sibling?)
                });
                self.look_for(&numbers, children)?;
            }
        }
        Ok(Concerned {
            elements: self.found,
            patience: self.patience,
            include_dependents,
        })
    }

    /// Note those of `nodes` that are dependents with one of these numbers.
    fn look_for(
        &mut self,
        numbers: &[u32],
        nodes: impl Iterator<Item = &'a Node>,
    ) -> Result<(), TooMany> {
        let dependents = numbers.iter().map(|&number| self.rules.dependents(number));
        let subjects: Vec<_> = dependents.map(|dependents| &dependents.subject).collect();
        for node in nodes {
            self.look_at(subjects.len())?;
            let is_meant =
                |element: &ElementData| subjects.iter().any(|subject| subject.are_met(element));
            if node.as_element().is_some_and(is_meant) {
                self.found.push(node.id);
            }
        }
        Ok(())
    }

    fn look_at(&mut self, count: usize) -> Result<(), TooMany> {
        self.patience = self.patience.checked_sub(count).ok_or(TooMany)?;
        Ok(())
    }

    fn place_of(&self, id: NodeId) -> Spot {
        let node = self.dom.get(id);
        Spot {
            at: Some(id),
            above: node.and_then(|node| node.parent),
            before: node.and_then(|node| node.prev_sibling),
        }
    }

    /// The first element among `id` and its siblings behind it.
    fn next_element(&mut self, id: Option<NodeId>) -> Result<Option<&'a ElementData>, TooMany> {
        let mut next = id;
        while let Some(node) = next.and_then(|id| self.dom.get(id)) {
            self.look_at(1)?;
            if let Some(element) = node.as_element() {
                return Ok(Some(element));
            }
            next = node.next_sibling;
        }
        Ok(None)
    }

    /// Look for the elements that `rules` stand at, from `spot` on.
    fn look_from(&mut self, spot: Spot, mut rules: Vec<u32>) -> Result<(), TooMany> {
        rules.sort_unstable();
        rules.dedup();
        for number in rules {
            let rule = self.rules.has_rule(number);
            self.look_below(number, rule.counting, spot)?;
            let before = if rule.counts_siblings {
                let parent = spot.above.and_then(|id| self.dom.get(id));
                parent.and_then(|parent| parent.last_child)
            } else {
                spot.before
            };
            match rule.way {
                Way::Parent => {
                    self.try_at(number, spot.above)?;
                }
                Way::Above => self.try_above(number, spot.above)?,
                Way::Previous => {
                    // Texts and comments may stand between them.
                    let mut before = before;
                    while let Some(node) = before.and_then(|id| self.dom.get(id))
                        && !self.try_at(number, before)?
                    {
                        before = node.prev_sibling;
                    }
                }
                Way::Before => self.try_before(number, before)?,
                Way::BeforeOrAbove => {
                    self.try_before(number, before)?;
                    let mut above = spot.above;
                    while let Some(node) = above.and_then(|id| self.dom.get(id)) {
                        self.try_before(number, node.prev_sibling)?;
                        above = node.parent;
                    }
                }
            }
        }
        Ok(())
    }

    /// Look for those that the rule stands at where the elements that count may be:
    /// in the changed one, or in the others there.
    fn look_below(&mut self, number: u32, counting: Reach, spot: Spot) -> Result<(), TooMany> {
        let root = match counting {
            Reach::Itself => return Ok(()),
            Reach::Inside => spot.at,
            Reach::Beside | Reach::Around => spot.above,
        };
        self.has_looked_below = true;
        let Some(root) = root else {
            return Ok(());
        };
        if counting == Reach::Beside {
            return self.try_before(number, self.dom.get(root).and_then(|root| root.last_child));
        }
        for node in self.dom.preorder(root) {
            self.try_at(number, Some(node.id))?;
        }
        Ok(())
    }

    /// Note who is concerned if the rule stands at the element `id`. Returns
    /// whether that is an element at all.
    fn try_at(&mut self, number: u32, id: Option<NodeId>) -> Result<bool, TooMany> {
        self.look_at(1)?;
        let node = id.and_then(|id| self.dom.get(id));
        let Some((node, element)) = node.and_then(|node| Some((node, node.as_element()?))) else {
            return Ok(false);
        };
        let HasRule {
            anchor, dependents, ..
        } = self.rules.has_rule(number);
        if anchor.are_met(element) {
            self.reach_from(*dependents, node.id);
        }
        Ok(true)
    }

    /// The same for all elements above the children of `id`.
    fn try_above(&mut self, number: u32, id: Option<NodeId>) -> Result<(), TooMany> {
        let HasRule {
            anchor, dependents, ..
        } = self.rules.has_rule(number);
        let reach = self.rules.dependents(*dependents).reach;
        let mut topmost = None;
        let mut above = id;
        while let Some(node) = above.and_then(|id| self.dom.get(id)) {
            self.look_at(1)?;
            if (node.as_element()).is_some_and(|element| anchor.are_met(element)) {
                match reach {
                    Reach::Itself | Reach::Beside => self.reach_from(*dependents, node.id),
                    // What the others reach is within its reach.
                    Reach::Inside | Reach::Around => topmost = Some(node.id),
                }
            }
            above = node.parent;
        }
        if let Some(topmost) = topmost {
            self.reach_from(*dependents, topmost);
        }
        Ok(())
    }

    /// The same for `id` and all its siblings before it.
    fn try_before(&mut self, number: u32, id: Option<NodeId>) -> Result<(), TooMany> {
        let mut before = id;
        while let Some(node) = before.and_then(|id| self.dom.get(id)) {
            self.try_at(number, before)?;
            before = node.prev_sibling;
        }
        Ok(())
    }

    /// Note the dependents of the element `id` with this number.
    fn reach_from(&mut self, number: u32, id: NodeId) {
        let Dependents { reach, .. } = self.rules.dependents(number);
        let parent = || self.dom.get(id).and_then(|node| node.parent);
        let root = match reach {
            Reach::Itself => return self.found.push(id),
            Reach::Inside => id,
            Reach::Beside | Reach::Around => parent().unwrap_or(id),
        };
        let scope = Scope {
            root: root.to_raw(),
            is_deep: *reach != Reach::Beside,
        };
        let numbers = self.scopes.entry(scope).or_default();
        if !numbers.contains(&number) {
            numbers.push(number);
        }
    }
}
