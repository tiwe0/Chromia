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
pub(crate) mod custom_elements;
pub(crate) mod dataset;
pub(crate) mod document;
pub(crate) mod element;
pub(crate) mod element_attrs;
pub(crate) mod element_layout;
pub(crate) mod element_layout_svg;
pub(crate) mod element_manip;
pub(crate) mod forms;
pub(crate) mod fragment_shadow;
pub(crate) mod html_element;
pub(crate) mod html_elements;
pub(crate) mod iframe_realm;
pub(crate) mod mathml_xml;
pub(crate) mod named_node_map;
pub(crate) mod node;
pub(crate) mod node_mutations;
pub(crate) mod node_queries;
pub(crate) mod spa_loader;
pub(crate) mod style_epoch;
pub(crate) mod svg_element;
pub(crate) mod svg_elements;
pub mod tag_dispatch;
pub(crate) mod template_iframe;
pub(crate) mod wrapper;

pub use wrapper::{
    DomNodeState, DomWrapperCache, PRIV_SHADOW_HOST, PRIV_TEMPLATE_CONTENT, PRIV_WIN_DOCUMENT,
    get_or_create_document, reset_for_reuse, try_node_id, try_node_id_i32, wrap_node,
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
}

/// Install all Wave 8 native DOM interfaces (`272..=424`, all `[Exposed=Window]`
/// only) in strict inheritance order: HTML elements, Forms + ValidityState,
/// CustomElements, SVG hierarchy, MathML/XML/Parsers, and SPA loader.
pub fn install_wave8(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }
    html_elements::install(scope);
    forms::install(scope);
    custom_elements::install(scope);
    svg_elements::install(scope);
    mathml_xml::install(scope);
    spa_loader::install(scope);
}

/// Install only the eager core Wave 8 DOM interfaces (`html_elements`,
/// `custom_elements`, `spa_loader`) when `Forms`, `SvgElements`, and
/// `MathMlXml` are registered lazily via `webidl::lazy`.
pub(crate) fn install_wave8_core_only(scope: &mut v8::PinScope) {
    html_elements::install(scope);
    custom_elements::install(scope);
    spa_loader::install(scope);
}

/// Materialize deferred Wave 8 Forms templates on demand.
pub(crate) fn install_forms_lazy(scope: &mut v8::PinScope) {
    forms::install(scope);
}

/// Materialize deferred Wave 8 SVG element templates on demand.
pub(crate) fn install_svg_lazy(scope: &mut v8::PinScope) {
    svg_elements::install(scope);
}

/// Materialize deferred Wave 8 MathML/XML/DOMParser/XMLSerializer templates on demand.
pub(crate) fn install_mathml_xml_lazy(scope: &mut v8::PinScope) {
    mathml_xml::install(scope);
}

/// Clear transient Wave 8 per-document state on warm reuse (`Page::reset_for_reuse`).
pub fn reset_wave8_for_reuse(scope: &mut v8::PinScope) {
    html_elements::reset_for_reuse(scope);
    forms::reset_for_reuse(scope);
    custom_elements::reset_for_reuse(scope);
    iframe_realm::reset_for_reuse(scope);
    spa_loader::reset_for_reuse(scope);
}
