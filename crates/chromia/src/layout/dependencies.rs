//! Whose style depends on what happens to another element.
//!
//! Most selectors ask for classes and ids above an element, which the masks of the
//! [`bloom`](super::bloom) filter show, or before it. Here is the rest: whatever
//! comes into a page may alter the style of all that it is in through a `:has()`,
//! and a class may count for elements below through a `:not()` or a selector in
//! another one. [`Dependencies`] tells for which rules a change matters, and
//! [`concerned`](super::concerned) finds the elements that they are about. Without
//! that, a page with one `:has()` would have to be laid out anew after each change.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::bloom::{AncestorKey, KeySlotMap, simple_ancestor_key};
use super::invalidation::{CompoundSlice, split_compounds};
use crate::css_selectors::ast::{
    AttributeOperator, Combinator, Component, PseudoClass, RelativeSelector, Selector,
    SimpleSelector,
};
use crate::dom::node::ElementData;

/// How deep selectors may be nested to be understood.
const MAX_DEPTH: usize = 8;

/// Elements whose style depends on another one, which their rule describes too.
#[derive(Debug, Clone)]
pub(super) struct Dependents {
    pub(super) reach: Reach,
    /// What they need if the rule is for them.
    pub(super) subject: Needs,
}

/// Where they are, seen from the other one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Reach {
    /// It is the same element.
    Itself,
    /// Beside it, as `z` in `x:has(y) + z`.
    Beside,
    /// In it, as in `x:has(y) z`.
    Inside,
    /// In an element beside it, as in `x:has(y) + p z`.
    Around,
}

impl Reach {
    /// From an element before one from where it is `self`.
    fn beside(self) -> Self {
        match self {
            Self::Itself | Self::Beside => Self::Beside,
            Self::Inside | Self::Around => Self::Around,
        }
    }
}

/// A selector in a `:has()`.
#[derive(Debug, Clone)]
pub(super) struct HasRule {
    pub(super) way: Way,
    /// Where the element that counts is, seen from the one that changes. That is
    /// another one for the `x` of `:has(:is(x y))`, where the `y` counts.
    pub(super) counting: Reach,
    /// What the element with the `:has()` needs.
    pub(super) anchor: Needs,
    /// The number of its [`Dependents`].
    pub(super) dependents: u32,
    /// Whether the number of an element among its siblings counts, so that the
    /// last of them may matter for the first.
    pub(super) counts_siblings: bool,
    /// Whether it asks which element stands right behind another.
    pub(super) looks_at_next: bool,
}

/// Where the element with `:has()` is, seen from one that counts for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    /// `:has(> x)`
    Parent,
    /// `:has(x)`
    Above,
    /// `:has(+ x)`
    Previous,
    /// `:has(~ x)`
    Before,
    /// `:has(~ x y)`: before the element, or before one that it is in.
    BeforeOrAbove,
}

impl Way {
    fn of(relative: &RelativeSelector, wishes: &Wishes) -> Self {
        let combinators = || {
            let components = relative.selector.components().iter();
            components.filter_map(|component| match component {
                Component::Combinator(combinator) => Some(*combinator),
                Component::Simple(_) => None,
            })
        };
        let goes_down = combinators().any(Combinator::goes_down);
        match relative.combinator.unwrap_or(Combinator::Descendant) {
            Combinator::Child if !goes_down => Self::Parent,
            Combinator::Child | Combinator::Descendant => Self::Above,
            _ if goes_down => Self::BeforeOrAbove,
            Combinator::NextSibling if combinators().next().is_none() && !wishes.order => {
                Self::Previous
            }
            Combinator::NextSibling | Combinator::SubsequentSibling => Self::Before,
        }
    }

    /// Whether elements count that are deeper in a tree than those right in the
    /// anchor or beside it.
    pub(super) fn is_deep(self) -> bool {
        matches!(self, Self::Above | Self::BeforeOrAbove)
    }
}

/// What an element has if a compound selector describes it: one of these, or
/// nothing that one could tell.
#[derive(Debug, Clone, Default)]
pub(super) struct Needs(Option<Arc<[AncestorKey]>>);

impl Needs {
    fn of(compound: &CompoundSlice<'_>) -> Self {
        Self(needs(compound, 0).map(Arc::from))
    }

    fn or(self, other: &Self) -> Self {
        Self(self.0.or_else(|| other.0.clone()))
    }

    /// Whether `element` has what is needed.
    pub(super) fn are_met(&self, element: &ElementData) -> bool {
        (self.0.as_deref()).is_none_or(|keys| keys.iter().any(|key| key.is_on(element)))
    }
}

fn needs(compound: &CompoundSlice<'_>, depth: usize) -> Option<Vec<AncestorKey>> {
    if depth > MAX_DEPTH {
        return None;
    }
    let simples = compound.simples.iter().copied();
    let own = simples.filter_map(simple_ancestor_key);
    if let Some(rarest) = own.min_by_key(AncestorKey::selectivity_rank) {
        return Some(vec![rarest]);
    }
    compound.simples.iter().find_map(|simple| {
        let SimpleSelector::PseudoClass(PseudoClass::Is(list) | PseudoClass::Where(list)) = simple
        else {
            return None;
        };
        let each = list
            .iter()
            .map(|selector| needs(&split_compounds(selector)[0], depth + 1));
        Some(each.collect::<Option<Vec<_>>>()?.concat())
    })
}

/// Numbers of rules by an id, a class, an attribute or a tag name.
#[derive(Debug, Default)]
pub(super) struct ByKey {
    places: KeySlotMap<u32>,
    numbers: Vec<Vec<u32>>,
}

impl ByKey {
    fn add(&mut self, key: &AncestorKey, number: u32) {
        let place = self.places.lookup(key).unwrap_or_else(|| {
            let place = self.numbers.len() as u32;
            self.places.insert(key, place);
            self.numbers.push(Vec::new());
            place
        });
        let numbers = &mut self.numbers[place as usize];
        if numbers.last() != Some(&number) {
            numbers.push(number);
        }
    }

    pub(super) fn of(&self, key: &AncestorKey) -> &[u32] {
        let place = self.places.lookup(key);
        place.map_or(&[], |place| &self.numbers[place as usize])
    }

    /// Tell `found` of the rules for anything that `element` has.
    pub(super) fn of_element(&self, element: &ElementData, mut found: impl FnMut(&[u32])) {
        let tell = |place: u32| found(&self.numbers[place as usize]);
        self.places.apply_element(element, tell);
    }
}

/// What the rules for the layout look at beyond the masks.
#[derive(Debug, Default)]
pub(crate) struct Dependencies {
    dependents: Vec<Dependents>,
    /// The dependents of an element, by each id, class and attribute of it that
    /// may count for them.
    pub(super) by_key: ByKey,
    /// Those for which it counts whether it is `:defined`.
    pub(super) by_own_definition: Vec<u32>,

    has_rules: Vec<HasRule>,
    /// By what an element needs to count for a `:has()`.
    pub(super) by_need: ByKey,
    /// Those for which every element may count.
    pub(super) by_any: Vec<u32>,
    /// By each id, class and attribute that they ask for.
    pub(super) by_mention: ByKey,
    /// Those for which it matters who stands beside whom.
    pub(super) by_order: Vec<u32>,
    /// Those with `:empty`.
    pub(super) by_emptiness: Vec<u32>,
    /// Those with `:defined`.
    pub(super) by_definition: Vec<u32>,
    /// Those that look at what is behind an element.
    pub(super) by_siblings: Vec<u32>,

    /// There is a selector with `:dir()`, for which the texts in an element may count.
    pub(super) ask_for_direction: bool,
    /// There is a selector that is nested too deep to be understood.
    pub(super) is_unclear: bool,
}

/// Where a selector stands in that of a rule.
struct Context<'a> {
    /// What the element that it describes needs besides.
    anchor: &'a Needs,
    reach: Reach,
    subject: &'a Needs,
    depth: usize,
}

impl Dependencies {
    pub(crate) fn is_empty(&self) -> bool {
        self.dependents.is_empty() && !self.is_unclear
    }

    /// Whether the style of elements may depend on what is in them or behind them.
    pub(super) fn include_has(&self) -> bool {
        !self.has_rules.is_empty() || self.is_unclear
    }

    pub(super) fn dependents(&self, number: u32) -> &Dependents {
        &self.dependents[number as usize]
    }

    pub(super) fn has_rule(&self, number: u32) -> &HasRule {
        &self.has_rules[number as usize]
    }

    /// Add the selector of a rule.
    pub(crate) fn add(&mut self, selector: &Selector) {
        self.ask_for_direction |= asks_for_direction(selector);
        if is_simple(selector) {
            return;
        }
        let context = Context {
            anchor: &Needs::default(),
            reach: Reach::Itself,
            subject: &Needs::of(&split_compounds(selector)[0]),
            depth: 0,
        };
        self.look_through(selector, &context);
    }

    fn look_through(&mut self, selector: &Selector, context: &Context<'_>) {
        if context.depth > MAX_DEPTH {
            self.is_unclear = true;
            return;
        }
        let mut reach = context.reach;
        for (place, compound) in split_compounds(selector).iter().enumerate() {
            let own = Needs::of(compound);
            let anchor = if place == 0 {
                own.or(context.anchor)
            } else {
                own
            };
            // The layout asks those beside a changed element without that.
            if matches!(reach, Reach::Inside | Reach::Around) {
                self.add_keys(compound, reach, context);
            }
            for simple in &compound.simples {
                let SimpleSelector::PseudoClass(class) = simple else {
                    continue;
                };
                let (list, anchor, reach) = match class {
                    PseudoClass::Has(relatives) => {
                        for relative in relatives {
                            self.add_has_rule(relative, &anchor, reach, context.subject);
                        }
                        continue;
                    }
                    PseudoClass::Is(list) | PseudoClass::Where(list) | PseudoClass::Not(list) => {
                        (list, &anchor, reach)
                    }
                    // One more sibling counts, or one less.
                    PseudoClass::NthChild(_, Some(list))
                    | PseudoClass::NthLastChild(_, Some(list)) => {
                        (list, &Needs::default(), reach.beside())
                    }
                    _ => continue,
                };
                for selector in list {
                    let context = Context {
                        anchor,
                        reach,
                        subject: context.subject,
                        depth: context.depth + 1,
                    };
                    self.look_through(selector, &context);
                }
            }
            reach = match compound.left_comb {
                Some(combinator) if combinator.goes_down() => Reach::Inside,
                Some(_) => reach.beside(),
                None => break,
            };
        }
    }

    /// Note what an element in `reach` of others is asked for by `compound`, apart
    /// from what the masks show.
    fn add_keys(&mut self, compound: &CompoundSlice<'_>, reach: Reach, context: &Context<'_>) {
        let hidden = |simple: &&&SimpleSelector| context.depth > 0 || asks_for_part(simple);
        let mut keys: Vec<_> = (compound.simples.iter().filter(hidden))
            .filter_map(|simple| key_of(simple))
            .collect();
        let states = || {
            compound
                .simples
                .iter()
                .filter_map(|simple| state_of(simple))
        };
        keys.extend(states().flat_map(attributes_of));
        let asks_for_definition = states().any(|state| *state == PseudoClass::Defined);
        if keys.is_empty() && !asks_for_definition {
            return;
        }
        let dependents = self.add_dependents(reach, context.subject);
        for key in &keys {
            self.by_key.add(key, dependents);
        }
        if asks_for_definition {
            self.by_own_definition.push(dependents);
        }
    }

    fn add_dependents(&mut self, reach: Reach, subject: &Needs) -> u32 {
        self.dependents.push(Dependents {
            reach,
            subject: subject.clone(),
        });
        self.dependents.len() as u32 - 1
    }

    fn add_has_rule(
        &mut self,
        relative: &RelativeSelector,
        anchor: &Needs,
        reach: Reach,
        subject: &Needs,
    ) {
        let dependents = self.add_dependents(reach, subject);
        let wishes = Wishes::of(&relative.selector);
        self.is_unclear |= wishes.is_unclear;
        let way = Way::of(relative, &wishes);
        let number = self.has_rules.len() as u32;
        self.has_rules.push(HasRule {
            way,
            counting: Reach::Itself,
            anchor: anchor.clone(),
            dependents,
            counts_siblings: wishes.order,
            looks_at_next: relative.combinator == Some(Combinator::NextSibling) || wishes.next,
        });
        for key in &wishes.needs {
            self.by_need.add(key, number);
        }
        // Without its class an element is not found as the one with the `:has()`.
        if reach != Reach::Itself {
            for key in anchor.0.as_deref().unwrap_or_default() {
                self.by_key.add(&key.without_value(), dependents);
            }
        }
        let looks_behind = matches!(way, Way::Previous | Way::Before | Way::BeforeOrAbove);
        for (rules, belongs) in [
            (&mut self.by_any, wishes.any),
            (&mut self.by_order, wishes.order),
            (&mut self.by_siblings, looks_behind),
        ] {
            if belongs {
                rules.push(number);
            }
        }
        // The rule once more for each place where others may count.
        let rules = &mut self.has_rules;
        let mut numbers = BTreeMap::from([(Reach::Itself, number)]);
        let mut number_for = |reach: Reach| {
            *numbers.entry(reach).or_insert_with(|| {
                let mut rule = rules[number as usize].clone();
                rule.counting = reach;
                rules.push(rule);
                rules.len() as u32 - 1
            })
        };
        for (key, reach) in &wishes.mentions {
            self.by_mention.add(key, number_for(*reach));
        }
        for (rules, places) in [
            (&mut self.by_order, wishes.neighbours),
            (&mut self.by_emptiness, wishes.emptiness),
            (&mut self.by_definition, wishes.definition),
        ] {
            rules.extend(places.into_iter().map(&mut number_for));
        }
    }
}

/// Whether there is no selector in `selector`, and the masks show what it asks for.
fn is_simple(selector: &Selector) -> bool {
    use PseudoClass::*;

    !selector
        .components()
        .iter()
        .any(|component| match component {
            Component::Simple(SimpleSelector::PseudoClass(class)) => match class {
                Has(_) | Is(_) | Where(_) | Not(_) | Defined => true,
                NthChild(_, list) | NthLastChild(_, list) => list.is_some(),
                _ => !class.attributes().is_empty(),
            },
            Component::Simple(simple) => asks_for_part(simple),
            Component::Combinator(_) => false,
        })
}

fn asks_for_direction(selector: &Selector) -> bool {
    let mut components = selector.components().iter();
    components.any(|component| match component {
        Component::Simple(SimpleSelector::PseudoClass(class)) => {
            matches!(class, PseudoClass::Dir(_)) || class.selectors().any(asks_for_direction)
        }
        _ => false,
    })
}

/// Whether it is about a part of the value of an attribute, as `[class*="col-"]`.
fn asks_for_part(simple: &SimpleSelector) -> bool {
    let SimpleSelector::Attribute(attribute) = simple else {
        return false;
    };
    let value = attribute.value.as_ref();
    value.is_some_and(|value| value.operator != AttributeOperator::Exact)
}

/// The id, the class or the attribute that a selector asks for.
fn key_of(simple: &SimpleSelector) -> Option<AncestorKey> {
    match simple {
        SimpleSelector::Id(id) => Some(AncestorKey::Id(id.clone())),
        SimpleSelector::Class(class) => Some(AncestorKey::Class(class.clone())),
        SimpleSelector::Attribute(attribute) => {
            Some(AncestorKey::Attr(attribute.name.to_ascii_lowercase()))
        }
        _ => None,
    }
}

fn state_of(simple: &SimpleSelector) -> Option<&PseudoClass> {
    match simple {
        SimpleSelector::PseudoClass(class) => Some(class),
        _ => None,
    }
}

/// The attributes that decide whether an element is in the state `class`.
fn attributes_of(class: &PseudoClass) -> impl Iterator<Item = AncestorKey> {
    let names = class.attributes().iter();
    names.map(|name| AncestorKey::Attr(name.to_string()))
}

/// What a selector in `:has()` asks for.
#[derive(Default)]
struct Wishes {
    /// An element that counts has one of these.
    needs: Vec<AncestorKey>,
    /// An element may also count without any of them.
    any: bool,
    /// Whether it matters which of its siblings an element that counts is.
    order: bool,
    /// Whether it asks which element stands right behind another.
    next: bool,

    // The rest it may ask of other elements too. So there is a place with each:
    // where the one that counts is, seen from them.
    /// All ids, classes and attributes in the selector.
    mentions: Vec<(AncestorKey, Reach)>,
    emptiness: Vec<Reach>,
    definition: Vec<Reach>,
    /// Who stands beside them.
    neighbours: Vec<Reach>,
    /// There is a selector that is nested too deep to be understood.
    is_unclear: bool,
}

impl Wishes {
    fn of(selector: &Selector) -> Self {
        let mut wishes = Self::default();
        for compound in &split_compounds(selector) {
            match needs(compound, 0) {
                Some(keys) => wishes.needs.extend(keys),
                None => wishes.any = true,
            }
            wishes.next |= compound.left_comb == Some(Combinator::NextSibling);
            for simple in &compound.simples {
                wishes.look_at(simple, Reach::Itself, 0);
            }
        }
        wishes
    }

    /// Note what `simple` asks of an element that the one that counts is in `reach`
    /// of.
    fn look_at(&mut self, simple: &SimpleSelector, reach: Reach, depth: usize) {
        use PseudoClass::*;

        self.mentions.extend(key_of(simple).map(|key| (key, reach)));
        let Some(class) = state_of(simple) else {
            return;
        };
        self.mentions
            .extend(attributes_of(class).map(|key| (key, reach)));
        match class {
            Is(list) | Where(list) | Not(list) => self.look_into(list, reach, depth),
            NthChild(_, list) | NthLastChild(_, list) => {
                self.count_siblings(reach);
                let reach = match reach {
                    Reach::Itself => reach,
                    _ => reach.beside(),
                };
                self.look_into(list.as_deref().unwrap_or_default(), reach, depth);
            }
            FirstChild | LastChild | OnlyChild | FirstOfType | LastOfType | OnlyOfType
            | NthOfType(_) | NthLastOfType(_) => self.count_siblings(reach),
            Empty => self.emptiness.push(reach),
            Defined => self.definition.push(reach),
            _ => {}
        }
    }

    fn count_siblings(&mut self, reach: Reach) {
        match reach {
            Reach::Itself => self.order = true,
            _ => self.neighbours.push(reach.beside()),
        }
    }

    fn look_into(&mut self, list: &[Selector], reach: Reach, depth: usize) {
        if depth > MAX_DEPTH {
            self.is_unclear = true;
            return;
        }
        for selector in list {
            let mut reach = reach;
            for component in selector.components() {
                match component {
                    Component::Simple(simple) => self.look_at(simple, reach, depth + 1),
                    Component::Combinator(combinator) if combinator.goes_down() => {
                        reach = Reach::Inside;
                    }
                    Component::Combinator(_) => {
                        reach = reach.beside();
                        self.neighbours.push(reach);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "dependencies_tests.rs"]
mod tests;
