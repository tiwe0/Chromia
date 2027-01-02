//! Layout engine for chromia.
//!
//! Uses taffy for CSS Block, Flexbox, and Grid layout computation.
//! Provides getBoundingClientRect(), offsetWidth, getComputedStyle, etc.

pub(crate) mod bloom;
mod borders;
mod budget_tree;
mod changes;
mod concerned;
pub(crate) mod dependencies;
pub(crate) mod direct_style;
pub mod engine;
mod engine_incremental;
mod engine_subtree;
pub(crate) mod fast_hash;
pub(crate) mod invalidation;
pub mod layout_unit;
pub mod query;
pub mod resolve;
mod restyles;
pub mod rule_index;
pub mod rules;
mod selector_buckets;
pub mod style_map;
pub mod viewport;

pub use concerned::Gap;
pub use engine::LayoutEngine;
pub use layout_unit::LayoutUnit;
pub use query::DOMRect;
pub use rule_index::CompiledLayoutRuleIndex;
pub use rules::LayoutRule;
pub use viewport::Viewport;
