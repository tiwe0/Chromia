//! `<script>` elements: what they hold, and whether they have run
//! (<https://html.spec.whatwg.org/multipage/scripting.html#prepare-the-script-element>).

use super::arena::Dom;
use super::node::{ElementData, Node, NodeId};

const SVG_NS: &str = "http://www.w3.org/2000/svg";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptKind {
    Classic,
    Module,
    ImportMap,
}

impl ElementData {
    pub fn is_script(&self) -> bool {
        self.name.local == "script" && matches!(self.name.ns.as_deref(), None | Some(SVG_NS))
    }

    /// The attribute of a `<script>` that says where its code is.
    pub fn script_source(&self) -> Option<&str> {
        match self.name.is_html() {
            true => self.attribute("src"),
            false => self.attribute("href").or_else(|| {
                let mut links = self.attrs.iter().filter(|attr| attr.is_xlink());
                Some(&links.find(|attr| attr.name.local == "href")?.value)
            }),
        }
    }

    /// What a `<script>` holds. `None` if it is data for other scripts, such as
    /// JSON or a template.
    pub fn script_kind(&self) -> Option<ScriptKind> {
        let kind = match (self.attribute("type"), self.attribute("language")) {
            (Some(""), _) | (None, None | Some("")) => return Some(ScriptKind::Classic),
            (Some(mime), _) => mime
                .trim_matches(|c: char| c.is_ascii_whitespace())
                .to_string(),
            (None, Some(language)) => format!("text/{language}"),
        };
        match kind.to_ascii_lowercase().as_str() {
            "module" => Some(ScriptKind::Module),
            "importmap" => Some(ScriptKind::ImportMap),
            "application/ecmascript"
            | "application/javascript"
            | "application/x-ecmascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "text/javascript"
            | "text/javascript1.0"
            | "text/javascript1.1"
            | "text/javascript1.2"
            | "text/javascript1.3"
            | "text/javascript1.4"
            | "text/javascript1.5"
            | "text/jscript"
            | "text/livescript"
            | "text/x-ecmascript"
            | "text/x-javascript" => Some(ScriptKind::Classic),
            _ => None,
        }
    }
}

impl Dom {
    /// The code in the script element `id`: its texts, without those of other
    /// elements in it.
    pub(crate) fn child_text(&self, id: NodeId) -> String {
        let next = |id: &NodeId| self.get(*id)?.next_sibling;
        let children = std::iter::successors(self.get(id).and_then(|n| n.first_child), next);
        children
            .filter_map(|child| self.get(child)?.as_text())
            .collect()
    }

    /// Count the scripts at and below `root` that have something to run as
    /// started, in a document where none runs.
    pub(crate) fn retire_scripts(&mut self, root: NodeId) {
        let is_ready = |node: &&Node| {
            let has_code = |el: &ElementData| {
                let is_new = el.is_script() && !el.script_started && el.script_kind().is_some();
                is_new && (el.script_source().is_some() || !self.child_text(node.id).is_empty())
            };
            node.as_element().is_some_and(has_code)
        };
        let scripts = self.shadow_including(root).filter(is_ready);
        let scripts: Vec<NodeId> = scripts.map(|node| node.id).collect();
        for script in scripts {
            self.start_script(script);
        }
    }

    /// Whether the script element `id` may run now. It may only once, however
    /// often something moves it.
    pub(crate) fn start_script(&mut self, id: NodeId) -> bool {
        match self.get_mut(id).and_then(|n| n.as_element_mut()) {
            Some(el) => !std::mem::replace(&mut el.script_started, true),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_parser::parse_html;

    #[test]
    fn kinds_of_scripts() {
        for (attrs, kind) in [
            ("", Some(ScriptKind::Classic)),
            ("type", Some(ScriptKind::Classic)),
            ("type=' Text/JavaScript '", Some(ScriptKind::Classic)),
            ("type=application/x-javascript", Some(ScriptKind::Classic)),
            ("language=JavaScript", Some(ScriptKind::Classic)),
            ("type=MODULE", Some(ScriptKind::Module)),
            ("type=importmap", Some(ScriptKind::ImportMap)),
            ("type=text/plain", None),
            ("type=application/ld+json", None),
            ("type=text/x-handlebars-template", None),
            ("type='text/javascript; charset=utf-8'", None),
            ("language=vbscript", None),
        ] {
            let dom = parse_html(&format!("<script {attrs}>1</script>"));
            let id = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "script")[0];
            let element = dom.get(id).and_then(|n| n.as_element());
            assert_eq!(element.and_then(ElementData::script_kind), kind, "{attrs}");
        }
    }
}
