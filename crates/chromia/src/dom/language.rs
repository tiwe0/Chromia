//! The language and the direction of the text of elements.

use super::arena::Dom;
use super::node::{Attribute, ElementData, Node, NodeData, NodeId};
use super::walk::Edge;

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

/// What the `dir` attribute of an HTML element says.
enum Direction {
    Ltr,
    Rtl,
    /// That of the first letter in it.
    Auto,
}

impl Direction {
    fn of(element: &ElementData) -> Option<Self> {
        let dir = element
            .attribute("dir")
            .filter(|_| element.name.is_html())?;
        [("ltr", Self::Ltr), ("rtl", Self::Rtl), ("auto", Self::Auto)]
            .into_iter()
            .find(|(name, _)| dir.eq_ignore_ascii_case(name))
            .map(|(_, direction)| direction)
    }
}

impl Dom {
    /// The elements from `id` upwards, also out of shadow trees.
    fn and_ancestors(&self, id: NodeId) -> impl Iterator<Item = (NodeId, &ElementData)> {
        let parent = |node: &&Node| match &node.data {
            NodeData::ShadowRoot { host, .. } => self.get(*host),
            _ => self.get(node.parent?),
        };
        std::iter::successors(self.get(id), parent)
            .filter_map(|node| Some((node.id, node.as_element()?)))
    }

    /// The language that the element `id` or one of its ancestors declares.
    pub(crate) fn language_of(&self, id: NodeId) -> Option<&str> {
        let is_xml_lang = |attr: &&Attribute| attr.name.is(Some(XML_NS), "lang");
        self.and_ancestors(id).find_map(|(_, element)| {
            let xml = element.attrs.iter().find(is_xml_lang);
            xml.map(|attr| attr.value.as_str())
                .or_else(|| element.attribute("lang"))
        })
    }

    /// Whether the text of the element `id` runs from right to left
    /// (<https://html.spec.whatwg.org/multipage/dom.html#the-directionality>).
    pub(crate) fn is_rtl(&self, id: NodeId) -> bool {
        let said = self.and_ancestors(id).find_map(|(id, element)| {
            let is_html = element.name.is_html();
            match Direction::of(element) {
                Some(Direction::Ltr) => Some(false),
                Some(Direction::Rtl) => Some(true),
                Some(Direction::Auto) => Some(self.begins_rtl(id, element)),
                None if is_html && element.name.local == "bdi" => {
                    Some(self.begins_rtl(id, element))
                }
                // Telephone numbers always run from left to right.
                None if is_html && element.name.local == "input" => {
                    let kind = element.attribute("type")?;
                    kind.eq_ignore_ascii_case("tel").then_some(false)
                }
                None => None,
            }
        });
        said.unwrap_or(false)
    }

    /// Whether the first letter in the element `id` may say in which direction a text
    /// runs: its own, or that of an element that it is in.
    pub(crate) fn has_text_for_direction(&self, id: NodeId) -> bool {
        let says = self.and_ancestors(id).find_map(|(_, element)| {
            let direction = Direction::of(element);
            is_apart(element).then(|| match direction {
                Some(direction) => matches!(direction, Direction::Auto),
                None => element.name.local == "bdi",
            })
        });
        says.unwrap_or(false)
    }

    /// Whether the first letter in the element `id` runs from right to left.
    fn begins_rtl(&self, id: NodeId, element: &ElementData) -> bool {
        if element.name.local == "input" {
            let kind = element.attribute("type").unwrap_or("text");
            let has_letters = [
                "text", "search", "tel", "url", "email", "hidden", "password",
            ]
            .iter()
            .any(|known| kind.eq_ignore_ascii_case(known));
            let value = element.attribute("value").filter(|_| has_letters);
            return value.and_then(first_is_rtl).unwrap_or(false);
        }
        let mut nodes = self.edges(id);
        while let Some(edge) = nodes.next() {
            match edge {
                Edge::Open(node) if node.id != id && node.as_element().is_some_and(is_apart) => {
                    nodes.skip_children();
                }
                Edge::Open(Node {
                    data: NodeData::Text(text),
                    ..
                }) => {
                    if let Some(is_rtl) = first_is_rtl(text) {
                        return is_rtl;
                    }
                }
                _ => {}
            }
        }
        false
    }
}

/// Whether the text in `element` does not count for the direction of those that it is
/// in.
fn is_apart(element: &ElementData) -> bool {
    let names = ["bdi", "script", "style", "textarea"];
    let has_name = element.name.is_html() && names.contains(&&*element.name.local);
    has_name || Direction::of(element).is_some()
}

/// Whether the first letter in `text` runs from right to left. `None` if there
/// is no letter.
fn first_is_rtl(text: &str) -> Option<bool> {
    let is_rtl = |c: char| {
        matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefe}'
            | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}' | '\u{200f}')
    };
    let mut letters = text
        .chars()
        .filter(|c| c.is_alphabetic() || *c == '\u{200f}');
    letters.next().map(is_rtl)
}
