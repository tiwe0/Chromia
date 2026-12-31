//! Arena-allocated DOM tree with Shadow DOM support.
//!
//! MIT/Apache-2.0 licensed. Part of the chromia project.
//!
//! # Features
//! - Arena allocation: O(1) node access, no Rc<RefCell<>>
//! - NodeId is Copy — lightweight handles
//! - Implements `crate::css_selectors::Element` trait for selector matching
//! - Tree mutation: appendChild, insertBefore, detach, remove, reparentChildren
//! - Traversal ([`walk`]), HTML and XML serialization without per-node allocation

pub mod arena;
pub mod element;
pub mod node;
mod serialize;
mod serialize_xml;
pub mod walk;

pub use arena::Dom;
pub use element::DomElement;
pub use node::*;
pub use serialize::ShadowTemplates;
