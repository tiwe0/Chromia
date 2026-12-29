//! Native V8 Wave 3B Core DOM Tree interfaces (all 17 `[Exposed=Window]` only):
//! - `Node`, `Attr`, `NamedNodeMap`, `DOMStringMap`
//! - `CharacterData`, `Text`, `Comment`
//! - `DocumentType`, `DocumentFragment`, `ShadowRoot`
//! - `Element`, `HTMLElement`, `SVGElement`, `HTMLTemplateElement`, `HTMLIFrameElement`
//! - `Document`, `HTMLDocument`
//!
//! Backed by a unified per-isolate weak [`DomWrapperCache`] (zero `v8::Global`
//! cycles), direct `DomState` arena operations, and direct Rust
//! `MutationObserver` dispatch.

pub(crate) mod arena_ops;
pub(crate) mod attr;
pub(crate) mod character_data;
pub(crate) mod dataset;
pub(crate) mod document;
pub(crate) mod element;
pub(crate) mod element_attrs;
pub(crate) mod element_layout;
pub(crate) mod element_manip;
pub(crate) mod fragment_shadow;
pub(crate) mod html_element;
pub(crate) mod named_node_map;
pub(crate) mod node;
pub(crate) mod node_mutations;
pub(crate) mod node_queries;
pub(crate) mod svg_element;
pub(crate) mod template_iframe;
pub(crate) mod wrapper;

pub use wrapper::{
    get_or_create_document, reset_for_reuse, try_node_id, try_node_id_i32, wrap_node, DomNodeState,
    DomWrapperCache, PRIV_DOM_HOOKS, PRIV_SHADOW_HOST, PRIV_TEMPLATE_CONTENT, PRIV_WIN_DOCUMENT,
};

use deno_core::v8;

/// Install all 17 Wave 3B native Core DOM interfaces in strict WebIDL
/// inheritance order on Window realms (completely skipped in Worker realms).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    DomWrapperCache::ensure(scope);

    // 1. Base Node + Attr / NamedNodeMap / DOMStringMap
    node::install(scope);
    attr::install_attr(scope);
    named_node_map::install_named_node_map(scope);
    dataset::install_dataset(scope);

    // 2. CharacterData -> Text / Comment
    character_data::install(scope);

    // 3. DocumentType / DocumentFragment -> ShadowRoot
    fragment_shadow::install(scope);

    // 4. Element -> HTMLElement / SVGElement -> HTMLTemplateElement / HTMLIFrameElement
    element::install_element(scope);
    html_element::install(scope);
    svg_element::install(scope);
    template_iframe::install(scope);

    // 5. Document -> HTMLDocument (+ canonical window.document)
    document::install(scope);

    // 6. Main-window one-shot JS ecosystem hook binder (never in child realms)
    wrapper::install_dom_hooks_binder(scope);
}
