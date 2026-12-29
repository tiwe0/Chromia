//! Layout engine for chromia.
//!
//! Uses taffy for CSS Block, Flexbox, and Grid layout computation.
//! Provides getBoundingClientRect(), offsetWidth, getComputedStyle, etc.

mod budget_tree;
pub mod engine;
pub mod layout_unit;
pub mod query;
pub mod resolve;
pub mod rules;
pub mod style_map;
pub mod viewport;

pub use engine::LayoutEngine;
pub use layout_unit::LayoutUnit;
pub use query::DOMRect;
pub use rules::LayoutRule;
pub use viewport::Viewport;
