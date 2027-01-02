//! The part of a document that shows up on the page, in reading order, with
//! the styles that decide how it reads.

use std::collections::HashMap;
use std::sync::Arc;

use crate::css_cascade::ua::{default_display, shows_children};
use crate::css_values::property::{CssValue, PropertyId};
use crate::css_values::types::display::{
    Display, Float, Position, TextTransform, Visibility, WhiteSpace,
};
use crate::dom::Dom;
use crate::dom::node::{ElementData, Node, NodeData, NodeId};
use crate::js_runtime::state::collect_doc_style_elements;
use crate::js_runtime::webidl::cssom::media_query::MediaEnv;
use crate::layout::CompiledLayoutRuleIndex;
use crate::layout::bloom::AncestorMask;
use crate::layout::resolve::ResolveContext;
use crate::layout::rule_index::sheet_cache::{evaluate_document_sheets, get_or_parse_stylesheet};
use crate::layout::rule_index::{DocumentRules, TreeResolveInput};

/// Upper bound on the nodes one walk visits, see [`crate::dom::walk`].
const WALK_LIMIT: usize = 2_000_000;

/// How many slots may be in slots of others before their content stays out.
const MAX_NESTED_SLOTS: usize = 200;

/// The children a reader follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tree {
    /// Those of the document, as scripts see them.
    Light,
    /// Those on the page: shadow roots stand in for the children of their
    /// hosts, and slots for the children that were put into them.
    Flat,
}

/// Styles of an element that matter to a reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadStyle {
    /// The box the element becomes, after blockification.
    pub display: Display,
    pub position: Position,
    pub visible: bool,
    pub white_space: WhiteSpace,
    pub text_transform: TextTransform,
    /// Whether the children are items of a flex or grid container.
    items: bool,
}

impl ReadStyle {
    const INITIAL: Self = Self {
        display: Display::Block,
        position: Position::Static,
        visible: true,
        white_space: WhiteSpace::Normal,
        text_transform: TextTransform::None,
        items: false,
    };
}

/// One step of the walk. Every `Open` has its `Close`.
#[derive(Clone, Copy)]
pub(crate) enum Step<'a> {
    Open(&'a ElementData, ReadStyle),
    Text(&'a str, ReadStyle),
    Close(&'a ElementData, ReadStyle),
}

/// Rules of the style sheets in one tree: the document or a shadow root.
type Sheet = Arc<CompiledLayoutRuleIndex>;

/// Children that are still to visit.
enum Pending {
    Siblings(Option<NodeId>),
    Listed(std::vec::IntoIter<NodeId>),
    /// Children of a shadow host, each with the style of the slot it is in.
    Slotted(std::vec::IntoIter<(NodeId, ReadStyle)>),
    None,
}

/// What the rules need to know about the parent of an element.
#[derive(Clone)]
struct Scope {
    sheet: Sheet,
    /// What the parent and its ancestors match.
    mask: AncestorMask,
    /// Start and number of the rules in `Rendered::candidates` that select
    /// children of the parent.
    candidates: (usize, usize),
}

/// An element whose children are being visited.
struct Frame<'a> {
    node: &'a Node,
    style: ReadStyle,
    /// What the children inherit: `style`, or that of the slot they are in.
    inherited: ReadStyle,
    /// For the children.
    scope: Scope,
    /// Length of `Rendered::candidates` without this element.
    candidates_before: usize,
    /// Whether this is in a part of the page that is folded away.
    is_folded: bool,
    pending: Pending,
}

/// Iterator over the rendered nodes below a root. It can go on from one root to the
/// next, and then only looks up the styles of ancestors that it has not met yet.
pub(crate) struct Rendered<'a> {
    dom: &'a Dom,
    tree: Tree,
    media: &'a MediaEnv,
    ctx: ResolveContext,
    frames: Vec<Frame<'a>>,
    /// Frames above the root of the walk.
    base: usize,
    candidates: Vec<u32>,
    shadow_sheets: HashMap<String, Sheet>,
    /// Slots whose style is being looked up, one in the other.
    nested_slots: usize,
    /// Whether the root is in a part of the page that is folded away.
    is_folded: bool,
    budget: usize,
}

impl<'a> Rendered<'a> {
    /// A walk over `document`, which begins with [`Self::go_to`].
    pub(crate) fn of(
        dom: &'a Dom,
        document: &'a Node,
        tree: Tree,
        rules: &Sheet,
        media: &'a MediaEnv,
    ) -> Self {
        let document = Frame {
            node: document,
            style: ReadStyle::INITIAL,
            inherited: ReadStyle::INITIAL,
            scope: Scope {
                sheet: Arc::clone(rules),
                mask: AncestorMask::EMPTY,
                candidates: (0, 0),
            },
            candidates_before: 0,
            is_folded: false,
            pending: Pending::None,
        };
        Self {
            dom,
            tree,
            media,
            ctx: ResolveContext::default(),
            frames: vec![document],
            base: 1,
            candidates: Vec::new(),
            shadow_sheets: HashMap::new(),
            nested_slots: 0,
            is_folded: false,
            budget: WALK_LIMIT,
        }
    }

    /// Walk the children of `root` from now on. `None` if the page does not show
    /// `root`, or if it is not in this document.
    pub(crate) fn go_to(&mut self, root: NodeId) -> Option<()> {
        let path = path_from_document(self.dom, root)?;
        let known = self.frames[..self.base].iter().zip(&path);
        let known = known
            .take_while(|(frame, id)| frame.node.id == **id)
            .count();
        self.is_folded = self.frames[known.checked_sub(1)?].is_folded;
        if let Some(frame) = self.frames.get(known) {
            self.candidates.truncate(frame.candidates_before);
            self.frames.truncate(known);
        }
        let found = self.descend(&path[known..]);
        self.base = self.frames.len();
        found?;
        self.budget = WALK_LIMIT;
        if !self.is_folded {
            self.visit_children();
        }
        Some(())
    }

    /// Whether the root is in a part of the page that is folded away, such as
    /// a closed `<details>`. It has a box, but nobody sees it.
    pub(crate) fn is_folded(&self) -> bool {
        self.is_folded
    }

    /// The root of the walk and its ancestors, from the inside out.
    pub(crate) fn path(&self) -> impl Iterator<Item = (&'a Node, &'a ElementData, ReadStyle)> {
        let path = self.frames[..self.base].iter().rev();
        path.filter_map(|frame| Some((frame.node, frame.node.as_element()?, frame.style)))
    }

    /// Open the nodes of `path`, each of them a child or the shadow root of
    /// the one before it. `None` if the page does not show one of them.
    fn descend(&mut self, path: &[NodeId]) -> Option<()> {
        for id in path {
            let node = self.dom.get(*id)?;
            match &node.data {
                NodeData::Element(el) => {
                    let parent = self.frames.last()?.node;
                    if let Some(above) = parent.as_element() {
                        if !shows_children(above)
                            || is_menu(above)
                            || is_html(above, "slot") && slotted(self.dom, parent).is_some()
                        {
                            return None;
                        }
                        self.is_folded |=
                            is_closed_details(above) && summary_of(self.dom, parent) != Some(*id);
                        if let Some(shadow) = above.shadow_root {
                            let style = self.style_of_slot(shadow, slot_name(node)?)?;
                            self.frames.last_mut()?.inherited = style;
                        }
                    }
                    self.is_folded |= waits_for_search(el);
                    self.enter(node, el)?;
                }
                NodeData::ShadowRoot { .. } => self.enter_shadow(node),
                _ => return None,
            }
        }
        Some(())
    }

    /// The children of the innermost frame, the host of `shadow`, that are in
    /// a slot, each with the style of that slot.
    fn in_slots(&mut self, host: &'a Node, shadow: NodeId) -> Vec<(NodeId, ReadStyle)> {
        let mut styles: HashMap<&str, Option<ReadStyle>> = HashMap::new();
        let mut shown = Vec::new();
        for child in children(self.dom, host) {
            let Some(name) = slot_name(child) else {
                continue;
            };
            let style = match styles.get(name) {
                Some(style) => *style,
                None => *styles
                    .entry(name)
                    .or_insert(self.style_of_slot(shadow, name)),
            };
            shown.extend(style.map(|style| (child.id, style)));
        }
        shown
    }

    /// The style of the slot `name` in the tree of `shadow`, whose host is the
    /// innermost frame. `None` if there is none, or if nobody sees it.
    fn style_of_slot(&mut self, shadow: NodeId, name: &str) -> Option<ReadStyle> {
        if self.nested_slots == MAX_NESTED_SLOTS {
            return None;
        }
        let slot = slot_called(self.dom, shadow, name)?;
        let mut path: Vec<NodeId> =
            std::iter::successors(Some(slot), |id| self.dom.get(*id)?.parent)
                .take(WALK_LIMIT)
                .collect();
        path.reverse();
        let (frames, candidates) = (self.frames.len(), self.candidates.len());
        let was_folded = std::mem::take(&mut self.is_folded);
        self.nested_slots += 1;
        let found = self.descend(&path).filter(|()| !self.is_folded);
        let style = found.map(|()| self.style());
        self.nested_slots -= 1;
        self.is_folded = was_folded;
        self.frames.truncate(frames);
        self.candidates.truncate(candidates);
        style
    }

    /// What the next child inherits.
    fn style(&self) -> ReadStyle {
        let innermost = self.frames.last();
        innermost.map_or(ReadStyle::INITIAL, |frame| frame.inherited)
    }

    /// Resolve `el` below the innermost frame and open it. `None` if it does
    /// not show up.
    fn enter(&mut self, node: &'a Node, el: &'a ElementData) -> Option<ReadStyle> {
        let parent = self.frames.last()?;
        let before = self.candidates.len();
        let (style, own) = resolve_style(
            &parent.scope.sheet,
            TreeResolveInput {
                dom: self.dom,
                node_id: node.id,
                elem: el,
                ctx: &self.ctx,
                ancestor_mask: parent.scope.mask,
                parent_cand_range: parent.scope.candidates,
            },
            parent.inherited,
            &mut self.candidates,
        );
        if style.display == Display::None || is_html(el, "noscript") {
            self.candidates.truncate(before);
            return None;
        }
        self.frames.push(Frame {
            node,
            style,
            inherited: style,
            scope: Scope {
                sheet: Arc::clone(&parent.scope.sheet),
                mask: parent.scope.mask.union(own),
                candidates: (before, self.candidates.len() - before),
            },
            candidates_before: before,
            is_folded: self.is_folded,
            pending: Pending::None,
        });
        Some(style)
    }

    /// Open a shadow root: its styles come from its host, its rules from its
    /// own style sheets.
    fn enter_shadow(&mut self, shadow: &'a Node) {
        let sheet = self.shadow_sheet(shadow.id);
        let before = self.candidates.len();
        let style = self.frames.last().map_or(ReadStyle::INITIAL, |f| f.style);
        self.frames.push(Frame {
            node: shadow,
            style,
            inherited: style,
            scope: Scope {
                sheet,
                mask: AncestorMask::EMPTY,
                candidates: (before, 0),
            },
            candidates_before: before,
            is_folded: self.is_folded,
            pending: Pending::Siblings(shadow.first_child),
        });
    }

    /// Get ready to visit the children of the innermost frame.
    fn visit_children(&mut self) {
        let Some(top) = self.frames.len().checked_sub(1) else {
            return;
        };
        let node = self.frames[top].node;
        let Some(el) = node.as_element() else {
            self.frames[top].pending = Pending::Siblings(node.first_child);
            return;
        };
        if !shows_children(el) {
            return;
        }
        if let Some(shadow) = el.shadow_root {
            if self.tree == Tree::Light {
                let shown = self.in_slots(node, shadow);
                self.frames[top].pending = Pending::Slotted(shown.into_iter());
            } else if let Some(shadow) = self.dom.get(shadow) {
                self.enter_shadow(shadow);
            }
            return;
        }
        if is_html(el, "slot")
            && let Some((host, assigned)) = slotted(self.dom, node)
        {
            if self.tree == Tree::Flat {
                // Slotted elements keep the rules of the tree they come from.
                if let Some(frame) = self.frames.iter().rfind(|f| f.node.id == host) {
                    self.frames[top].scope = frame.scope.clone();
                }
                self.frames[top].pending = Pending::Listed(assigned.into_iter());
            }
            return;
        }
        self.frames[top].pending = if is_closed_details(el) {
            Pending::Listed(Vec::from_iter(summary_of(self.dom, node)).into_iter())
        } else {
            Pending::Siblings(node.first_child)
        };
    }

    /// Rules of the `<style>` elements in a shadow root. Components of one
    /// kind share the text of their styles, and so share the compiled rules.
    fn shadow_sheet(&mut self, shadow: NodeId) -> Sheet {
        let mut css = String::new();
        for (_, media, text) in collect_doc_style_elements(self.dom, shadow) {
            match media.filter(|m| !m.trim().is_empty()) {
                Some(media) => css.push_str(&format!("@media {media} {{{text}}}\n")),
                None => {
                    css.push_str(&text);
                    css.push('\n');
                }
            }
        }
        let media = self.media;
        Arc::clone(self.shadow_sheets.entry(css).or_insert_with_key(|css| {
            let active = evaluate_document_sheets(&[get_or_parse_stylesheet(css)], media);
            let rules = DocumentRules::new(0, Arc::from(active.rules));
            Arc::clone(rules.readers())
        }))
    }

    fn next_child(&mut self) -> Option<&'a Node> {
        let frame = self.frames.last_mut()?;
        match &mut frame.pending {
            Pending::Siblings(next) => {
                let node = self.dom.get((*next)?)?;
                *next = node.next_sibling;
                Some(node)
            }
            Pending::Listed(ids) => ids.find_map(|id| self.dom.get(id)),
            Pending::Slotted(shown) => {
                let (id, style) = shown.next()?;
                frame.inherited = style;
                self.dom.get(id)
            }
            Pending::None => None,
        }
    }

    /// Whether white space between the children of `style` is not part of
    /// the page: between the items of a container and the parts of a table.
    fn drops_white_space(style: ReadStyle) -> bool {
        style.items
            || matches!(
                style.display,
                Display::Table
                    | Display::InlineTable
                    | Display::TableRow
                    | Display::TableRowGroup
                    | Display::TableHeaderGroup
                    | Display::TableFooterGroup
                    | Display::TableColumnGroup
            )
    }
}

impl<'a> Iterator for Rendered<'a> {
    type Item = Step<'a>;

    fn next(&mut self) -> Option<Step<'a>> {
        loop {
            let child = if self.budget > 0 {
                self.next_child()
            } else {
                None
            };
            let Some(node) = child else {
                if self.frames.len() <= self.base {
                    // The children of the root itself are done.
                    return None;
                }
                let frame = self.frames.pop()?;
                self.candidates.truncate(frame.candidates_before);
                match &frame.node.data {
                    NodeData::Element(el) => return Some(Step::Close(el, frame.style)),
                    _ => continue,
                }
            };
            self.budget -= 1;
            match &node.data {
                NodeData::Text(text) => {
                    let style = self.style();
                    if Self::drops_white_space(style) && text.trim_ascii().is_empty() {
                        continue;
                    }
                    return Some(Step::Text(text, style));
                }
                NodeData::Element(el) => {
                    if waits_for_search(el) {
                        continue;
                    }
                    let Some(style) = self.enter(node, el) else {
                        continue;
                    };
                    self.visit_children();
                    return Some(Step::Open(el, style));
                }
                _ => {}
            }
        }
    }
}

/// Styles of `input.elem`, and what it matches for the rules of its children.
fn resolve_style(
    rules: &CompiledLayoutRuleIndex,
    input: TreeResolveInput<'_>,
    parent: ReadStyle,
    candidates: &mut Vec<u32>,
) -> (ReadStyle, AncestorMask) {
    let el = input.elem;
    let default = match default_display(el) {
        // Nearly every component sets a `display` on itself with `:host`,
        // which the selectors do not know yet. A line too many reads better
        // than words of two components in one.
        Display::Inline if el.shadow_root.is_some() => Display::Block,
        display => display,
    };
    let mut style = ReadStyle {
        display: default,
        position: Position::Static,
        ..parent
    };
    match el.name.local.as_str() {
        _ if !el.name.is_html() => {}
        "pre" | "listing" | "xmp" | "plaintext" => style.white_space = WhiteSpace::Pre,
        "nobr" => style.white_space = WhiteSpace::Nowrap,
        _ => {}
    }
    let mut floats = false;
    let own = rules.winning_values(input, candidates, |property, value| match property {
        PropertyId::Display => match value {
            CssValue::Display(display) => style.display = *display,
            CssValue::Initial | CssValue::Unset => style.display = Display::Inline,
            CssValue::Inherit => style.display = parent.display,
            _ => style.display = default,
        },
        PropertyId::Visibility => match value {
            CssValue::Visibility(v) => style.visible = *v == Visibility::Visible,
            CssValue::Initial => style.visible = true,
            _ => style.visible = parent.visible,
        },
        PropertyId::WhiteSpace => match value {
            CssValue::WhiteSpace(w) => style.white_space = *w,
            CssValue::Initial => style.white_space = WhiteSpace::Normal,
            _ => style.white_space = parent.white_space,
        },
        PropertyId::TextTransform => match value {
            CssValue::TextTransform(t) => style.text_transform = *t,
            CssValue::Initial => style.text_transform = TextTransform::None,
            _ => style.text_transform = parent.text_transform,
        },
        PropertyId::Float => {
            floats = matches!(value, CssValue::Float(f) if *f != Float::None);
        }
        PropertyId::Position => {
            style.position = match value {
                CssValue::Position(position) => *position,
                CssValue::Inherit => parent.position,
                _ => Position::Static,
            };
        }
        _ => {}
    });
    let leaves_line = floats || matches!(style.position, Position::Absolute | Position::Fixed);
    if leaves_line || parent.items {
        style.display = style.display.blockified();
    }
    style.items =
        style.display.blockifies_children() || (style.display == Display::Contents && parent.items);
    (style, own)
}

/// The nodes from the document down to `node`, through the hosts of shadow
/// roots. `None` for a node outside of any document.
fn path_from_document(dom: &Dom, node: NodeId) -> Option<Vec<NodeId>> {
    let mut path = vec![node];
    loop {
        let node = dom.get(*path.last()?)?;
        let parent = match &node.data {
            NodeData::Document => break,
            NodeData::ShadowRoot { host, .. } => *host,
            _ => node.parent?,
        };
        if path.len() > WALK_LIMIT {
            return None;
        }
        path.push(parent);
    }
    path.reverse();
    Some(path)
}

/// Whether `el` is the HTML element `tag`.
pub(crate) fn is_html(el: &ElementData, tag: &str) -> bool {
    el.name.is_html() && el.name.local == tag
}

/// Whether `el` is folded away until somebody searches for its text.
fn waits_for_search(el: &ElementData) -> bool {
    let hidden = el.attribute("hidden").filter(|_| el.name.is_html());
    hidden.is_some_and(|value| value.eq_ignore_ascii_case("until-found"))
}

/// Whether `el` is a menu. Its options have no boxes, unlike those of a list.
fn is_menu(el: &ElementData) -> bool {
    let size = el.attribute("size").and_then(|size| size.parse().ok());
    is_html(el, "select") && el.attribute("multiple").is_none() && size.unwrap_or(1) <= 1
}

fn is_closed_details(el: &ElementData) -> bool {
    is_html(el, "details") && el.attribute("open").is_none()
}

fn children<'a>(dom: &'a Dom, node: &Node) -> impl Iterator<Item = &'a Node> {
    let first = node.first_child.and_then(|id| dom.get(id));
    std::iter::successors(first, |node| dom.get(node.next_sibling?))
}

/// The line of a `<details>` element that stays on the page when it is closed.
fn summary_of(dom: &Dom, details: &Node) -> Option<NodeId> {
    children(dom, details)
        .find(|child| child.as_element().is_some_and(|el| is_html(el, "summary")))
        .map(|child| child.id)
}

/// The name of the slot that `child` of a shadow host is meant for. Only
/// elements and text have one.
fn slot_name(child: &Node) -> Option<&str> {
    match &child.data {
        NodeData::Element(el) => Some(el.attribute("slot").unwrap_or_default()),
        NodeData::Text(_) => Some(""),
        _ => None,
    }
}

/// The slot `name` in the tree of `shadow`: the first one, if there are more.
fn slot_called(dom: &Dom, shadow: NodeId, name: &str) -> Option<NodeId> {
    let mut nodes = dom.preorder(shadow);
    let is_it =
        |el: &ElementData| is_html(el, "slot") && el.attribute("name").unwrap_or_default() == name;
    nodes
        .find(|node| node.as_element().is_some_and(is_it))
        .map(|slot| slot.id)
}

/// The host of the shadow tree that `slot` belongs to, and the children of
/// that host which show up in the slot. `None` if there are none, so that the
/// slot shows its own children.
fn slotted(dom: &Dom, slot: &Node) -> Option<(NodeId, Vec<NodeId>)> {
    let name = slot.as_element()?.attribute("name").unwrap_or_default();
    let root = std::iter::successors(Some(slot), |node| dom.get(node.parent?)).last()?;
    let host = dom.host_of(root.id)?;
    let assigned: Vec<NodeId> = children(dom, dom.get(host)?)
        .filter(|child| slot_name(child) == Some(name))
        .map(|child| child.id)
        .collect();
    let is_first = || slot_called(dom, root.id, name) == Some(slot.id);
    (!assigned.is_empty() && is_first()).then_some((host, assigned))
}
