//! The cascade layers of a document (`@layer`), and which of them wins.

use super::UNLAYERED_RANK;
use crate::layout::fast_hash::FastMap;

#[derive(Default)]
struct Layer {
    /// The layers inside of this one, in the order of their first mention.
    children: Vec<usize>,
    by_name: FastMap<Box<str>, usize>,
}

/// Tree of cascade layers established in first-encounter document order. The
/// root stands for the rules outside of any layer.
///
/// Post-order DFS numbering produces exact CSS Cascading Level 5 §6.4.2 layer
/// precedence: sub-layers sort before unlayered rules in their parent layer
/// (`a.b < a`), and sibling layers sort in first-encounter order (`a < c`).
pub(super) struct LayerTree {
    layers: Vec<Layer>,
}

impl LayerTree {
    pub(super) const ROOT: usize = 0;

    pub(super) fn new() -> Self {
        Self {
            layers: vec![Layer::default()],
        }
    }

    /// Whether there is no layer at all.
    pub(super) fn is_empty(&self) -> bool {
        self.layers.len() == 1
    }

    /// The layer that `dotted` names, such as `base.forms`, inside of `parent`.
    pub(super) fn named(&mut self, parent: usize, dotted: &str) -> usize {
        let names = dotted.split('.').map(str::trim).filter(|s| !s.is_empty());
        names.fold(parent, |layer, name| {
            if let Some(&known) = self.layers[layer].by_name.get(name) {
                return known;
            }
            let new = self.anonymous(layer);
            self.layers[layer].by_name.insert(name.into(), new);
            new
        })
    }

    /// A new layer without a name inside of `parent`.
    pub(super) fn anonymous(&mut self, parent: usize) -> usize {
        let new = self.layers.len();
        self.layers.push(Layer::default());
        self.layers[parent].children.push(new);
        new
    }

    /// The rank of each layer. A style sheet can put any number of layers in
    /// each other, so this must not call itself for the next level.
    pub(super) fn ranks(&self) -> Vec<u32> {
        let mut ranks = vec![UNLAYERED_RANK; self.layers.len()];
        let mut next_rank = 0;
        // The layers around the current one, each with the number of its
        // sub-layers that have their rank.
        let mut open = vec![(Self::ROOT, 0)];
        while let Some((layer, done)) = open.last_mut() {
            if let Some(&child) = self.layers[*layer].children.get(*done) {
                *done += 1;
                open.push((child, 0));
                continue;
            }
            if *layer != Self::ROOT {
                ranks[*layer] = next_rank;
                next_rank += 1;
            }
            open.pop();
        }
        ranks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_win_in_the_order_of_the_standard() {
        let mut tree = LayerTree::new();
        let a = tree.named(LayerTree::ROOT, "a");
        let ab = tree.named(LayerTree::ROOT, "a.b");
        let ac = tree.named(LayerTree::ROOT, "a.c");
        let c = tree.named(LayerTree::ROOT, "c");
        let ranks = tree.ranks();
        assert!(ranks[ab] < ranks[ac]);
        assert!(ranks[ac] < ranks[a]);
        assert!(ranks[a] < ranks[c]);
        assert!(ranks[c] < UNLAYERED_RANK);
    }

    #[test]
    fn names_may_be_long() {
        let mut tree = LayerTree::new();
        let last = tree.named(LayerTree::ROOT, &"a.".repeat(1_000_000));
        assert_eq!(last, 1_000_000);
        assert_eq!(tree.ranks()[last], 0);
    }
}
