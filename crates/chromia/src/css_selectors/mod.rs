//! CSS Selectors Level 4 parser and matching engine.
//!
//! MIT/Apache-2.0 licensed. Part of the chromia project.
//!
//! # Features
//! - Parses all Selectors Level 4 syntax including `:is()`, `:not()`, `:where()`, `:has()`
//! - Generic `Element` trait works with any DOM implementation
//! - Right-to-left matching that looks at each ancestor and sibling only once
//! - Specificity computation per §17
//!
//! # Example
//!
//! ```rust,ignore
//! use css_selectors::{parse_selector_list, matches_selector};
//!
//! let selectors = parse_selector_list("div.content > p:first-child").unwrap();
//! assert!(matches_selector(&some_element, &selectors[0]));
//! ```

pub mod ast;
mod attribute;
mod effort;
pub mod element;
pub mod error;
pub mod matching;
#[cfg(test)]
mod matching_tests;
mod nth;
pub mod parser;
mod pseudo;
#[cfg(test)]
mod random_tests;
mod relative;
pub mod specificity;

pub use ast::*;
pub(crate) use effort::completely;
pub use element::Element;
pub use error::SelectorParseError;
pub use matching::{
    matches_any, matches_pseudo_selector, matches_selector, normalize_pseudo_element_name,
    query_selector, query_selector_all, selector_has_pseudo_element,
};
pub(crate) use parser::{is_supported, read_selector_list};
pub use parser::{parse_selector_list, parse_selector_list_forgiving};
pub use specificity::compute_specificity;
