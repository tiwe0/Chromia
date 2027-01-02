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
mod base;
mod copy;
pub(crate) mod cursors;
pub mod element;
mod hosts;
pub mod index;
mod language;
mod name;
mod namespaces;
pub mod node;
mod parse_xml;
mod places;
mod script;
mod serialize;
mod serialize_xml;
pub mod walk;

pub use arena::Dom;
pub use element::DomElement;
pub use hosts::is_custom_element_name;
pub use name::Name;
pub use node::*;
pub(crate) use parse_xml::is_xml_name;
pub use script::ScriptKind;
pub(crate) use serialize::HtmlWriter;
