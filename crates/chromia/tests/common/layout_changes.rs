//! Changes of a page that tell its layout of them, as the DOM does.

use chromia::dom::Dom;
use chromia::dom::node::{Attribute, NodeId, QualName};
use chromia::layout::{Gap, LayoutEngine};

pub fn set_attr(dom: &mut Dom, id: NodeId, name: &str, val: &str) {
    if let Some(el) = dom.get_mut(id).and_then(|n| n.as_element_mut()) {
        if let Some(a) = el
            .attrs
            .iter_mut()
            .find(|a| a.name.local.eq_ignore_ascii_case(name))
        {
            a.value = val.to_string();
        } else {
            el.attrs.push(Attribute {
                name: QualName::new(name),
                value: val.to_string(),
            });
        }
    }
}

fn remove_attr(dom: &mut Dom, id: NodeId, name: &str) {
    if let Some(el) = dom.get_mut(id).and_then(|n| n.as_element_mut()) {
        el.attrs
            .retain(|a| !a.name.local.eq_ignore_ascii_case(name));
    }
}

/// Set or remove an attribute, and tell the layout of it.
pub fn change_attr(
    dom: &mut Dom,
    inc: &mut LayoutEngine,
    id: NodeId,
    name: &str,
    new: Option<&str>,
) {
    let Some(element) = dom.get(id).and_then(|n| n.as_element()) else {
        return;
    };
    let old = element.attribute(name).map(str::to_string);
    match new {
        Some(new) => set_attr(dom, id, name, new),
        None => remove_attr(dom, id, name),
    }
    inc.attribute_changed(dom, id, name, [old.as_deref(), new], true);
}

/// Take `old` out of `parent`, put `new` before its child `next`, and tell the
/// layout of it.
pub fn exchange(
    dom: &mut Dom,
    inc: &mut LayoutEngine,
    parent: NodeId,
    (old, new): (Option<NodeId>, Option<NodeId>),
    next: Option<NodeId>,
) {
    if let Some(old) = old {
        dom.detach(old);
    }
    let previous = match next {
        Some(next) => dom.get(next).unwrap().prev_sibling,
        None => dom.get(parent).unwrap().last_child,
    };
    if let Some(new) = new {
        match next {
            Some(next) => dom.insert_before(parent, new, next),
            None => dom.append_child(parent, new),
        }
    }
    let gap = Gap {
        parent,
        previous,
        next,
    };
    inc.children_changed(dom, gap, old.into_iter(), new.into_iter());
}
