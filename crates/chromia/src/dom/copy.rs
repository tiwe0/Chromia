//! Copies of nodes (`cloneNode()`, `importNode()`).

use super::arena::Dom;
use super::node::{ElementData, NodeData, NodeId};

impl Dom {
    /// A copy of `source` without a parent, with everything below it if `deep`.
    /// A shadow root cannot be copied. `on_field` gets each `<input>` and
    /// `<textarea>` with its copy, which have more to copy than attributes.
    pub(crate) fn copy(
        &mut self,
        source: NodeId,
        deep: bool,
        mut on_field: impl FnMut(NodeId, NodeId),
    ) -> Option<NodeId> {
        let copy = self.copy_alone(source, &mut on_field)?;
        // Elements whose trees are still to copy.
        let mut open = vec![(source, copy, deep)];
        while let Some((from, to, deep)) = open.pop() {
            if let Some(shadow) = self.shadow_root_of(from)
                && let Some(NodeData::ShadowRoot { mode, options, .. }) =
                    self.get(shadow).map(|n| n.data.clone())
                && options.clonable
            {
                let shadow_copy = self.create_shadow_root(to, mode, options);
                self.copy_children(shadow, shadow_copy, &mut open, &mut on_field);
            }
            if !deep {
                continue;
            }
            if let Some(content) = self.template_content(from) {
                let content_copy = self.create_document_fragment();
                self.set_template_content(to, content_copy);
                self.copy_children(content, content_copy, &mut open, &mut on_field);
            }
            self.copy_children(from, to, &mut open, &mut on_field);
        }
        Some(copy)
    }

    fn copy_children(
        &mut self,
        from: NodeId,
        to: NodeId,
        open: &mut Vec<(NodeId, NodeId, bool)>,
        on_field: &mut impl FnMut(NodeId, NodeId),
    ) {
        let mut next = self.get(from).and_then(|n| n.first_child);
        while let Some(child) = next {
            if let Some(copy) = self.copy_alone(child, on_field) {
                self.append_child(to, copy);
                open.push((child, copy, true));
            }
            next = self.get(child).and_then(|n| n.next_sibling);
        }
    }

    fn copy_alone(
        &mut self,
        source: NodeId,
        on_field: &mut impl FnMut(NodeId, NodeId),
    ) -> Option<NodeId> {
        let data = match &self.get(source)?.data {
            NodeData::ShadowRoot { .. } => return None,
            NodeData::Element(el) => NodeData::Element(ElementData {
                script_started: el.script_started,
                ..ElementData::new(el.name.clone(), el.attrs.clone())
            }),
            data => data.clone(),
        };
        let is_field = match &data {
            NodeData::Element(el) => matches!(&*el.name.local, "input" | "textarea"),
            _ => false,
        };
        let copy = self.allocate(data);
        if is_field {
            on_field(source, copy);
        }
        Some(copy)
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::{NodeId, ShadowOptions, ShadowRootMode};
    use crate::html_parser::parse_html;

    #[test]
    fn a_deep_copy_has_everything_and_shares_nothing() {
        let markup =
            "<ul class=\"a\"><li>x<!--c--></li><li><template><b>t</b></template></li></ul>";
        let mut dom = parse_html(markup);
        let list = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "ul")[0];
        let copy = dom.copy(list, true, |_, _| ()).expect("an element");
        assert_eq!(dom.get(copy).and_then(|n| n.parent), None);
        dom.detach(dom.children(list)[0]);
        assert_eq!(dom.serialize_html(copy), markup);

        let alone = dom.copy(list, false, |_, _| ()).expect("an element");
        assert_eq!(dom.serialize_html(alone), "<ul class=\"a\"></ul>");
    }

    /// As deep as `cloneNode()` must go without using the stack.
    #[test]
    fn deep_trees_are_copied_completely() {
        let mut dom = crate::dom::Dom::new();
        let top = dom.create_element(crate::dom::QualName::new("i"), vec![]);
        let mut parent = top;
        for _ in 0..50_000 {
            let child = dom.create_element(crate::dom::QualName::new("i"), vec![]);
            dom.append_child(parent, child);
            parent = child;
        }
        let copy = dom.copy(top, true, |_, _| ()).expect("an element");
        assert_eq!(dom.preorder(copy).count(), 50_001);
    }

    #[test]
    fn a_shadow_tree_is_copied_if_it_is_clonable() {
        for clonable in [true, false] {
            let mut dom = parse_html("<div></div>");
            let host = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "div")[0];
            let options = ShadowOptions {
                clonable,
                ..ShadowOptions::default()
            };
            let shadow = dom.create_shadow_root(host, ShadowRootMode::Open, options);
            let text = dom.create_text("x".to_string());
            dom.append_child(shadow, text);
            let copy = dom.copy(host, false, |_, _| ()).expect("an element");
            let shadow = dom.shadow_root_of(copy);
            assert_eq!(
                shadow.map(|id| dom.text_content(id)),
                clonable.then(|| "x".to_string())
            );
            assert!(dom.copy(host, true, |_, _| ()).is_some());
        }
    }
}
