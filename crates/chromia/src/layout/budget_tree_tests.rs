use super::*;

#[test]
fn nested_30_level_alternating_flexbox_runs_in_linear_time() {
    let mut tree = BudgetedLayoutTree::new();
    let leaf = tree.new_leaf(Style {
        size: Size {
            width: Dimension::length(120.0),
            height: Dimension::length(24.0),
        },
        ..Default::default()
    });
    let mut child = leaf;
    for depth in 0..30 {
        let dir = if depth % 2 == 0 {
            FlexDirection::Column
        } else {
            FlexDirection::Row
        };
        let sibling = tree.new_leaf(Style {
            size: Size {
                width: Dimension::length(16.0),
                height: Dimension::length(16.0),
            },
            ..Default::default()
        });
        let style = Style {
            display: Display::Flex,
            flex_direction: dir,
            flex_wrap: if depth % 5 == 0 {
                FlexWrap::Wrap
            } else {
                FlexWrap::NoWrap
            },
            flex_shrink: 1.0,
            padding: Rect {
                left: LengthPercentage::length(2.0),
                right: LengthPercentage::length(2.0),
                top: LengthPercentage::length(1.0),
                bottom: LengthPercentage::length(1.0),
            },
            ..Default::default()
        };
        child = tree.new_with_children(style, &[child, sibling]);
    }

    let root = tree.new_with_children(
        Style {
            display: Display::Block,
            size: Size {
                width: Dimension::length(1280.0),
                height: Dimension::length(900.0),
            },
            ..Default::default()
        },
        &[child],
    );

    let t0 = Instant::now();
    tree.compute_layout(
        root,
        Size {
            width: AvailableSpace::Definite(1280.0),
            height: AvailableSpace::Definite(900.0),
        },
    );
    let elapsed = t0.elapsed();

    let limit = if cfg!(debug_assertions) {
        Duration::from_millis(1_500)
    } else {
        Duration::from_millis(100)
    };
    assert!(
        elapsed < limit,
        "30-level nested flex tree took {elapsed:?} (limit {limit:?}, steps={})",
        tree.layout_steps()
    );
    assert!(
        !tree.budget_exceeded(),
        "associative cache should keep 30-level nested flex well within step budget (steps={})",
        tree.layout_steps()
    );
    let leaf_layout = tree.layout(leaf).expect("leaf layout");
    assert!(leaf_layout.size.width > 0.0 && leaf_layout.size.height > 0.0);
    let outer_layout = tree.layout(child).expect("outer flex layout");
    assert!(outer_layout.size.width > 0.0 && outer_layout.size.height > 0.0);
}

#[test]
fn hard_step_budget_bounds_adversarial_layout_cleanly() {
    let mut tree = BudgetedLayoutTree::new();
    let mut child = tree.new_leaf(Style {
        size: Size {
            width: Dimension::length(80.0),
            height: Dimension::length(20.0),
        },
        ..Default::default()
    });
    for depth in 0..40 {
        child = tree.new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: if depth % 2 == 0 {
                    FlexDirection::Column
                } else {
                    FlexDirection::Row
                },
                ..Default::default()
            },
            &[child],
        );
    }

    // Enforce a tight 15-step budget to verify immediate bounded termination.
    tree.compute_layout_with_budget(
        child,
        Size {
            width: AvailableSpace::Definite(800.0),
            height: AvailableSpace::Definite(600.0),
        },
        15,
        Duration::from_secs(1),
    );

    assert!(tree.budget_exceeded(), "expected tight step budget to trip");
    assert!(tree.layout_steps() <= 16);
    let root_layout = tree.layout(child).expect("root layout");
    assert!(root_layout.size.width.is_finite() && root_layout.size.height.is_finite());
}

#[test]
fn matches_taffy_tree_pixel_for_pixel_on_mixed_layout() {
    let styles = [
        Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Row,
            gap: Size {
                width: LengthPercentage::length(12.0),
                height: LengthPercentage::length(8.0),
            },
            padding: Rect {
                left: LengthPercentage::length(10.0),
                right: LengthPercentage::length(10.0),
                top: LengthPercentage::length(6.0),
                bottom: LengthPercentage::length(6.0),
            },
            size: Size {
                width: Dimension::length(600.0),
                height: Dimension::auto(),
            },
            ..Default::default()
        },
        Style {
            flex_grow: 1.0,
            size: Size {
                width: Dimension::auto(),
                height: Dimension::length(40.0),
            },
            ..Default::default()
        },
        Style {
            size: Size {
                width: Dimension::length(150.0),
                height: Dimension::length(60.0),
            },
            ..Default::default()
        },
    ];

    let mut budgeted = BudgetedLayoutTree::new();
    let bc1 = budgeted.new_leaf(styles[1].clone());
    let bc2 = budgeted.new_leaf(styles[2].clone());
    let broot = budgeted.new_with_children(styles[0].clone(), &[bc1, bc2]);
    let avail = Size {
        width: AvailableSpace::Definite(800.0),
        height: AvailableSpace::Definite(600.0),
    };
    budgeted.compute_layout(broot, avail);

    let mut raw: TaffyTree<()> = TaffyTree::new();
    let rc1 = raw.new_leaf(styles[1].clone()).unwrap();
    let rc2 = raw.new_leaf(styles[2].clone()).unwrap();
    let rroot = raw
        .new_with_children(styles[0].clone(), &[rc1, rc2])
        .unwrap();
    raw.compute_layout(rroot, avail).unwrap();

    for (bid, rid) in [(broot, rroot), (bc1, rc1), (bc2, rc2)] {
        let bl = budgeted.layout(bid).unwrap();
        let rl = raw.layout(rid).unwrap();
        assert_eq!(bl.location, rl.location);
        assert_eq!(bl.size, rl.size);
    }
}

#[test]
fn incremental_layout_shifts_cached_downstream_siblings_and_recycles_slots() {
    let mut tree = BudgetedLayoutTree::new();
    let avail = Size {
        width: AvailableSpace::Definite(800.0),
        height: AvailableSpace::Definite(600.0),
    };

    // Build 80 stacked cards, each containing 5 nested children (480+ nodes total).
    let mut cards = Vec::new();
    let mut grandchildren = Vec::new();
    for _ in 0..80 {
        let inner: Vec<NodeId> = (0..5)
            .map(|_| {
                tree.new_leaf(Style {
                    display: Display::Block,
                    size: Size {
                        width: Dimension::length(100.0),
                        height: Dimension::length(10.0),
                    },
                    ..Default::default()
                })
            })
            .collect();
        grandchildren.push(inner[2]);
        let card = tree.new_with_children(
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                size: Size {
                    width: Dimension::length(400.0),
                    height: Dimension::auto(),
                },
                ..Default::default()
            },
            &inner,
        );
        cards.push(card);
    }
    let root = tree.new_with_children(
        Style {
            display: Display::Block,
            size: Size {
                width: Dimension::length(800.0),
                height: Dimension::length(600.0),
            },
            ..Default::default()
        },
        &cards,
    );

    tree.compute_layout(root, avail);
    let full_steps = tree.layout_steps();
    assert!(full_steps >= 400);

    let y_before: Vec<f32> = cards
        .iter()
        .map(|&c| tree.layout(c).unwrap().location.y)
        .collect();
    let gc_abs_y_before: Vec<f32> = grandchildren
        .iter()
        .enumerate()
        .map(|(i, &gc)| {
            tree.layout(cards[i]).unwrap().location.y + tree.layout(gc).unwrap().location.y
        })
        .collect();

    // Grow card[0]'s first child by +50px using set_style + compute_layout_incremental.
    let target = tree.get_child_id(cards[0], 0);
    let mut grown = Style {
        display: Display::Block,
        size: Size {
            width: Dimension::length(100.0),
            height: Dimension::length(60.0),
        },
        ..Default::default()
    };
    assert!(tree.set_style(target, grown.clone()));
    assert!(
        !tree.set_style(target, grown.clone()),
        "no-op set_style must return false"
    );
    grown.size.height = Dimension::length(60.0);
    let _ = grown;

    tree.compute_layout_incremental(root, avail);
    let inc_steps = tree.layout_steps();
    assert!(
        inc_steps < 25,
        "incremental pass should only recompute dirty chain, got {inc_steps} vs full {full_steps}"
    );

    // Every downstream card (1..80) AND its cached grandchildren must shift by exact +50px!
    assert_eq!(tree.layout(cards[0]).unwrap().size.height, 100.0);
    for i in 1..80 {
        let dy = tree.layout(cards[i]).unwrap().location.y - y_before[i];
        assert!(
            (dy - 50.0).abs() < 0.01,
            "card[{i}] shifted by {dy} (expected +50.0)"
        );
        let gc_y = tree.layout(cards[i]).unwrap().location.y
            + tree.layout(grandchildren[i]).unwrap().location.y;
        assert!(
            (gc_y - (gc_abs_y_before[i] + 50.0)).abs() < 0.01,
            "cached grandchild[{i}] shifted by {}",
            gc_y - gc_abs_y_before[i]
        );
    }

    // Slot recycling: removing a card subtree frees all 6 slots, and rebuilding reuses them.
    let nodes_before = tree.nodes.len();
    let removed = cards.pop().unwrap();
    tree.set_children(root, &cards);
    tree.remove_subtree_slots(removed);
    assert_eq!(tree.free_slots.len(), 6);
    for _ in 0..6 {
        let _ = tree.new_leaf(Style::default());
    }
    assert_eq!(tree.free_slots.len(), 0);
    assert_eq!(
        tree.nodes.len(),
        nodes_before,
        "recycled slots must prevent unbounded arena growth"
    );
}
