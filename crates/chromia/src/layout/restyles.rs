//! Whose style a layout in parts has to look at again.

use super::fast_hash::FastMap;
use crate::dom::node::NodeId;

/// Elements and texts whose style may be another one.
///
/// That of an element may depend on those before it. So the ones behind an element
/// that has changed itself are looked at too, also if it has been looked at already for
/// another reason, such as a `:has()`.
#[derive(Default)]
pub(super) struct Restyles {
    todo: Vec<(NodeId, bool)>,
    position: usize,
    /// Everything that was added, and whether with those behind it.
    added: FastMap<u32, bool>,
    /// Likewise what has been looked at.
    done: FastMap<u32, bool>,
}

impl Restyles {
    /// Look at `id`, and at those behind it if it `has_changed_itself`.
    pub(super) fn add(&mut self, id: NodeId, has_changed_itself: bool) {
        if raise(&mut self.added, id, has_changed_itself) {
            self.todo.push((id, has_changed_itself));
        }
    }

    /// The next one that has not been looked at.
    pub(super) fn next(&mut self) -> Option<(NodeId, bool)> {
        while let Some(&(id, has_changed_itself)) = self.todo.get(self.position) {
            self.position += 1;
            if raise(&mut self.done, id, has_changed_itself) {
                return Some((id, has_changed_itself));
            }
        }
        None
    }

    /// Somebody has looked at `id`, and `with_those_behind` as well.
    pub(super) fn set_done(&mut self, id: NodeId, with_those_behind: bool) {
        raise(&mut self.done, id, with_those_behind);
    }
}

/// Note `id`. Returns whether that says more than before.
fn raise(known: &mut FastMap<u32, bool>, id: NodeId, with_those_behind: bool) -> bool {
    match known.insert(id.to_raw(), with_those_behind) {
        None => true,
        Some(false) => with_those_behind,
        Some(true) => {
            known.insert(id.to_raw(), true);
            false
        }
    }
}
