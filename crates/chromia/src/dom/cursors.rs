//! Where the `NodeIterator`s of scripts are. When the node that one has come to
//! leaves the tree, the iterator goes on beside it
//! (<https://dom.spec.whatwg.org/#nodeiterator-pre-removing-steps>).

use super::arena::Dom;
use super::node::NodeId;
use std::cell::Cell;
use std::rc::{Rc, Weak};

/// A place before or after a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Position {
    pub(crate) node: NodeId,
    pub(crate) is_before: bool,
}

/// The place of an iterator in the tree below `root`.
pub(crate) struct Cursor {
    root: NodeId,
    /// At the node that the script got last.
    reference: Cell<Position>,
    /// At the node that its filter looks at, which may remove nodes too.
    candidate: Cell<Position>,
}

impl Cursor {
    pub(crate) fn reference(&self) -> Position {
        self.reference.get()
    }

    /// Look for the next node from the one that the script got last.
    pub(crate) fn begin(&self) {
        self.candidate.set(self.reference.get());
    }

    /// The next node that the filter has to look at.
    pub(crate) fn step(&self, dom: &Dom, forward: bool) -> Option<NodeId> {
        let Position { node, is_before } = self.candidate.get();
        let node = if is_before == forward {
            node
        } else if forward {
            dom.node_after(node, self.root)?
        } else {
            dom.node_before(node, self.root)?
        };
        self.candidate.set(Position {
            node,
            is_before: !forward,
        });
        Some(node)
    }

    /// The script gets the node that the filter has looked at.
    pub(crate) fn accept(&self) {
        self.reference.set(self.candidate.get());
    }
}

impl Dom {
    /// A new cursor before `root`.
    pub(crate) fn cursor(&mut self, root: NodeId) -> Rc<Cursor> {
        let start = Position {
            node: root,
            is_before: true,
        };
        let cursor = Rc::new(Cursor {
            root,
            reference: Cell::new(start),
            candidate: Cell::new(start),
        });
        if self.cursors.len() == self.cursors.capacity() {
            self.cursors.retain(|cursor| cursor.strong_count() > 0);
        }
        self.cursors.push(Rc::downgrade(&cursor));
        cursor
    }

    /// Take the iterators out of the tree of `id`, which is about to leave its
    /// parent.
    pub(crate) fn move_cursors_out_of(&self, id: NodeId) {
        for cursor in self.cursors.iter().filter_map(Weak::upgrade) {
            for position in [&cursor.reference, &cursor.candidate] {
                position.set(self.position_without(id, cursor.root, position.get()));
            }
        }
    }

    /// Where an iterator in the tree of `root` goes from `at` without `id`.
    fn position_without(&self, id: NodeId, root: NodeId, at: Position) -> Position {
        let mut above = at.node;
        while above != id {
            match self.get(above).and_then(|node| node.parent) {
                Some(parent) if above != root => above = parent,
                _ => return at,
            }
        }
        if id == root {
            return at;
        }
        let behind = self.node_after_tree(id, root).filter(|_| at.is_before);
        Position {
            node: behind
                .or_else(|| self.node_before(id, root))
                .unwrap_or(root),
            is_before: behind.is_some(),
        }
    }

    /// The node after `id` in the tree of `root`, in document order.
    fn node_after(&self, id: NodeId, root: NodeId) -> Option<NodeId> {
        let child = self.get(id)?.first_child;
        child.or_else(|| self.node_after_tree(id, root))
    }

    /// The node after `id` and all that is in it, in the tree of `root`.
    pub(crate) fn node_after_tree(&self, id: NodeId, root: NodeId) -> Option<NodeId> {
        let mut at = id;
        while at != root {
            let node = self.get(at)?;
            if node.next_sibling.is_some() {
                return node.next_sibling;
            }
            at = node.parent?;
        }
        None
    }

    /// The node before `id` in the tree of `root`, in document order.
    fn node_before(&self, id: NodeId, root: NodeId) -> Option<NodeId> {
        let node = self.get(id).filter(|_| id != root)?;
        let Some(mut last) = node.prev_sibling else {
            return node.parent;
        };
        while let Some(child) = self.get(last)?.last_child {
            last = child;
        }
        Some(last)
    }
}
