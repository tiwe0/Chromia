//! Markup that scripts read from nodes and write into them: `innerHTML`,
//! `outerHTML`, `insertAdjacentHTML()`, `getHTML()`, `setHTMLUnsafe()` and
//! `createContextualFragment()`.

use std::collections::HashSet;

use deno_core::v8;

use super::arena_ops::{with_dom, with_dom_mut};
use super::custom_elements::lifecycle::upgrade_all;
use super::custom_elements::reactions::with_reactions;
use super::document::iframe_doc::{node_document_id, tree_root_info};
use super::document::stream::body_of;
use super::element_manip::parse_adjacent_pos;
use super::node::legacy_null_to_empty_string;
use super::node_mutations::{Place, Way, exchange};
use super::text_runs::merge_ends;
use super::wrapper::{
    get_or_create_template_content_id, is_iframe_doc, set_owner_doc, try_node_id, wrap_node,
    xml_content_type,
};
use crate::dom::node::{Node, NodeData};
use crate::dom::{HtmlWriter, NodeId};
use crate::html_parser::{Allowed, NewScripts, parse_fragment};
use crate::js_runtime::webidl::builder::{
    collect_iterable, throw_dom_exception, throw_type_error, to_rust_string, try_get_opt_bool,
    try_get_prop, v8_str,
};
use crate::perf_profile::{self, OpKind};

/// What markup means in a document.
#[derive(Clone, Copy)]
pub(crate) struct Language {
    is_xml: bool,
    /// Whether scripts run there.
    pub(crate) scripting: bool,
}

impl Language {
    /// The language of the document of `id`.
    pub(crate) fn of(scope: &v8::PinScope, id: u32) -> Self {
        let root = with_dom(scope, |dom| {
            let mut root = tree_root_info(dom, id).0;
            let mut in_template = false;
            while let Some(template) = dom.template_of(NodeId::from_raw(root)) {
                root = tree_root_info(dom, template.to_raw()).0;
                in_template = true;
            }
            (root, in_template)
        });
        let (root, in_template) = root.unwrap_or((id, false));
        let document = node_document_id(scope, root).unwrap_or(root);
        let is_page = document == NodeId::DOCUMENT.to_raw() || is_iframe_doc(scope, document);
        Self {
            is_xml: xml_content_type(scope, document).is_some(),
            scripting: is_page && !in_template,
        }
    }
}

/// Parse `markup` as the content of the element `context`, or of a `<body>`
/// without one. Returns the new nodes, which have no parent yet, or `None` if
/// it is no XML where it has to be.
pub(super) fn parse(
    scope: &v8::PinScope,
    context: Option<u32>,
    language: Language,
    markup: &str,
    allowed: Allowed,
) -> Option<Vec<u32>> {
    let _hp = perf_profile::scope(OpKind::DomInnerHtml);
    perf_profile::record_op_bytes(OpKind::DomInnerHtml, markup.len() as u64);
    let context = context.map(NodeId::from_raw);
    let nodes = with_dom_mut(scope, |dom| match language {
        Language { is_xml: true, .. } => dom.parse_xml_fragment(context, markup),
        Language { scripting, .. } => {
            let allowed = Allowed {
                scripting,
                ..allowed
            };
            Some(parse_fragment(dom, context, markup, allowed))
        }
    });
    let nodes = nodes.flatten()?.into_iter();
    Some(nodes.map(NodeId::to_raw).collect())
}

/// Parse `markup` for `place`, and put it there instead of `old`.
struct Change<'a> {
    context: Option<u32>,
    language: Language,
    place: Place,
    old: &'a [u32],
    /// Begins the message of an exception.
    caller: &'a str,
}

impl Change<'_> {
    fn make(self, scope: &mut v8::PinScope, markup: &str, shadow_roots: bool) {
        let allowed = Allowed {
            shadow_roots,
            ..Allowed::default()
        };
        match parse(scope, self.context, self.language, markup, allowed) {
            Some(new) => with_reactions(scope, |scope| {
                if self.language.scripting {
                    upgrade_all(scope, &new);
                }
                exchange(scope, self.place, self.old, &new, Way::Method);
            }),
            None => throw_invalid_xml(scope, self.caller),
        }
    }
}

/// Make `markup` the content of the page, which gets a `<body>` for it if it has
/// none. Scripts in there do not run.
pub(crate) fn show_in_body(scope: &mut v8::PinScope, markup: &str) {
    let document = NodeId::DOCUMENT.to_raw();
    let Some(body) = with_dom_mut(scope, |dom| body_of(dom, document)) else {
        return;
    };
    let change = Change {
        context: Some(body),
        language: Language::of(scope, body),
        place: Place::inside(body),
        old: &child_ids(scope, body),
        caller: "Failed to restore the page",
    };
    change.make(scope, markup, true);
}

fn throw_invalid_xml(scope: &mut v8::PinScope, caller: &str) {
    let message = format!(
        "{caller}: The provided markup is invalid XML, and therefore cannot be inserted into an XML document."
    );
    throw_dom_exception(scope, &message, "SyntaxError");
}

fn child_ids(scope: &v8::PinScope, id: u32) -> Vec<u32> {
    let children = with_dom(scope, |dom| dom.children(NodeId::from_raw(id)));
    let children = children.unwrap_or_default().into_iter();
    children.map(NodeId::to_raw).collect()
}

/// The markup of the node `id`, or only of what is in it.
fn read(scope: &v8::PinScope, id: u32, with_node: bool) -> String {
    let language = Language::of(scope, id);
    let id = NodeId::from_raw(id);
    with_dom(scope, |dom| {
        let writer = HtmlWriter {
            scripting: language.scripting,
            ..HtmlWriter::new(dom)
        };
        match (language.is_xml, with_node) {
            (true, true) => dom.serialize_xml(id),
            (true, false) => dom.serialize_inner_xml(id),
            (false, true) => writer.outer(id),
            (false, false) => writer.inner(id),
        }
    })
    .unwrap_or_default()
}

/// An `Element` or `ShadowRoot` that a script writes into.
struct Target {
    id: u32,
    /// The element that decides what the markup means.
    context: u32,
    interface: &'static str,
}

impl Target {
    fn of(scope: &v8::PinScope, this: v8::Local<v8::Object>) -> Option<Self> {
        let id = try_node_id(scope, this.into())?;
        let host = with_dom(scope, |dom| dom.host_of(NodeId::from_raw(id))).flatten();
        Some(Self {
            id,
            context: host.map_or(id, NodeId::to_raw),
            interface: match host {
                Some(_) => "ShadowRoot",
                None => "Element",
            },
        })
    }

    /// Replace everything that is in the target.
    fn fill(
        &self,
        scope: &mut v8::PinScope,
        markup: &str,
        mut language: Language,
        shadow_roots: bool,
        caller: &str,
    ) {
        let is_template = |node: &Node| node.as_element().is_some_and(|el| el.is_template());
        let mut parent = self.id;
        if is_a(scope, parent, is_template) {
            let Some(content) = get_or_create_template_content_id(scope, self.id) else {
                return;
            };
            language.scripting = false;
            parent = content;
        }
        let change = Change {
            context: Some(self.context),
            language,
            place: Place::inside(parent),
            old: &child_ids(scope, parent),
            caller,
        };
        change.make(scope, markup, shadow_roots);
    }
}

// ---------------------------------------------------------------------------
// `innerHTML`, `outerHTML`, `insertAdjacentHTML()`
// ---------------------------------------------------------------------------

pub(super) fn get_inner_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let markup = read(scope, id, false);
    if let Some(markup) = v8_str(scope, &markup) {
        rv.set(markup.into());
    }
}

pub(super) fn set_inner_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(markup) = legacy_null_to_empty_string(scope, args.get(0)) else {
        return;
    };
    let Some(target) = Target::of(scope, args.this()) else {
        return;
    };
    let interface = target.interface;
    let caller = format!("Failed to set the 'innerHTML' property on '{interface}'");
    let language = Language::of(scope, target.id);
    target.fill(scope, &markup, language, false, &caller);
}

pub(super) fn el_get_outer_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let markup = read(scope, id, true);
    if let Some(markup) = v8_str(scope, &markup) {
        rv.set(markup.into());
    }
}

/// Whether `is_it` holds for the node `id`.
fn is_a(scope: &v8::PinScope, id: u32, is_it: impl Fn(&Node) -> bool) -> bool {
    let answer = with_dom(scope, |dom| dom.get(NodeId::from_raw(id)).map(is_it));
    answer.flatten().unwrap_or_default()
}

fn is_document(node: &Node) -> bool {
    matches!(node.data, NodeData::Document)
}

pub(super) fn el_set_outer_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to set the 'outerHTML' property on 'Element'";
    let Some(markup) = legacy_null_to_empty_string(scope, args.get(0)) else {
        return;
    };
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(place) = with_dom(scope, |dom| Place::of(dom, id)).flatten() else {
        return;
    };
    if is_a(scope, place.parent, is_document) {
        let message =
            format!("{caller}: This element's parent is a Document, which may not be modified.");
        throw_dom_exception(scope, &message, "NoModificationAllowedError");
        return;
    }
    let change = Change {
        context: Some(place.parent).filter(|&id| is_a(scope, id, Node::is_element)),
        language: Language::of(scope, id),
        place,
        old: &[id],
        caller,
    };
    change.make(scope, &markup, false);
    merge_ends(scope, place.previous, place.next);
}

pub(super) fn el_insert_adjacent_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'insertAdjacentHTML' on 'Element'";
    if args.length() < 2 {
        let message = format!(
            "{caller}: 2 arguments required, but only {} present.",
            args.length()
        );
        throw_type_error(scope, &message);
        return;
    }
    let Some(position) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(markup) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let Some(position) = parse_adjacent_pos(scope, &position, "insertAdjacentHTML") else {
        return;
    };
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let place = with_dom(scope, |dom| position.place(dom, id)).flatten();
    let place = place.filter(|place| !is_a(scope, place.parent, is_document));
    let Some(place) = place else {
        let message = format!("{caller}: The element has no parent.");
        throw_dom_exception(scope, &message, "NoModificationAllowedError");
        return;
    };
    let language = Language::of(scope, id);
    let is_context = |node: &Node| node.is_element() && (language.is_xml || !is_root_element(node));
    let change = Change {
        context: Some(place.parent).filter(|&id| is_a(scope, id, is_context)),
        language,
        place,
        old: &[],
        caller,
    };
    change.make(scope, &markup, false);
}

/// Whether `node` is an `<html>` element, whose markup is parsed as that of a
/// `<body>` in some cases.
fn is_root_element(node: &Node) -> bool {
    let element = node.as_element();
    element.is_some_and(|el| el.name.is_html() && el.name.local == "html")
}

// ---------------------------------------------------------------------------
// `getHTML()`, `setHTMLUnsafe()`
// ---------------------------------------------------------------------------

pub(super) fn set_html_unsafe<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(target) = Target::of(scope, args.this()) else {
        return;
    };
    let interface = target.interface;
    let caller = format!("Failed to execute 'setHTMLUnsafe' on '{interface}'");
    if args.length() < 1 {
        let message = format!("{caller}: 1 argument required, but only 0 present.");
        throw_type_error(scope, &message);
        return;
    }
    if let Some(markup) = to_rust_string(scope, args.get(0)) {
        let language = Language {
            is_xml: false,
            ..Language::of(scope, target.id)
        };
        target.fill(scope, &markup, language, true, &caller);
    }
}

/// The shadow roots that a script wants to see.
#[derive(Default)]
struct HtmlOptions {
    serializable: bool,
    shadow_roots: HashSet<NodeId>,
}

impl HtmlOptions {
    /// `None` if reading them threw.
    fn read(scope: &mut v8::PinScope, options: v8::Local<v8::Value>, caller: &str) -> Option<Self> {
        if options.is_null_or_undefined() {
            return Some(Self::default());
        }
        let Ok(options) = v8::Local::<v8::Object>::try_from(options) else {
            let message = format!("{caller}: The provided value is not of type 'GetHTMLOptions'.");
            throw_type_error(scope, &message);
            return None;
        };
        let serializable = try_get_opt_bool(scope, options, "serializableShadowRoots");
        let serializable = serializable.ok()?.unwrap_or_default();
        let roots = try_get_prop(scope, options, "shadowRoots").ok()?;
        let mut shadow_roots = HashSet::new();
        if !roots.is_undefined() {
            let caller = format!(
                "{caller}: Failed to read the 'shadowRoots' property from 'GetHTMLOptions'"
            );
            for root in sequence(scope, roots, &caller)? {
                let id = try_node_id(scope, root).map(NodeId::from_raw);
                let is_root =
                    |id: &NodeId| with_dom(scope, |dom| dom.host_of(*id).is_some()) == Some(true);
                let Some(id) = id.filter(is_root) else {
                    let message = format!("{caller}: Failed to convert value to 'ShadowRoot'.");
                    throw_type_error(scope, &message);
                    return None;
                };
                shadow_roots.insert(id);
            }
        }
        Some(Self {
            serializable,
            shadow_roots,
        })
    }
}

/// The items of a `sequence<>`. `None` if the value is none, which throws.
fn sequence<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    caller: &str,
) -> Option<Vec<v8::Local<'s, v8::Value>>> {
    if let Ok(list) = v8::Local::<v8::Object>::try_from(value) {
        let key = v8::Symbol::get_iterator(scope);
        let iterate = list.get(scope, key.into())?;
        if let Ok(iterate) = v8::Local::<v8::Function>::try_from(iterate) {
            return collect_iterable(scope, list, iterate);
        }
    }
    let message = format!("{caller}: The provided value cannot be converted to a sequence.");
    throw_type_error(scope, &message);
    None
}

pub(super) fn get_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(target) = Target::of(scope, args.this()) else {
        return;
    };
    let caller = format!("Failed to execute 'getHTML' on '{}'", target.interface);
    let Some(options) = HtmlOptions::read(scope, args.get(0), &caller) else {
        return;
    };
    let language = Language::of(scope, target.id);
    let id = NodeId::from_raw(target.id);
    let markup = with_dom(scope, |dom| {
        let writer = HtmlWriter {
            dom,
            scripting: language.scripting,
            serializable_roots: options.serializable,
            shadow_roots: options.shadow_roots,
        };
        match language.is_xml {
            true => dom.serialize_inner_xml(id),
            false => writer.inner(id),
        }
    });
    if let Some(markup) = v8_str(scope, &markup.unwrap_or_default()) {
        rv.set(markup.into());
    }
}

// ---------------------------------------------------------------------------
// `Range.createContextualFragment()`
// ---------------------------------------------------------------------------

/// The root element of the document of `id` if that is an SVG image, where it
/// takes the place of the `<body>`.
fn svg_root(scope: &v8::PinScope, id: u32) -> Option<u32> {
    let document = node_document_id(scope, id)?;
    let is_image = xml_content_type(scope, document) == Some("image/svg+xml");
    let root = with_dom(scope, |dom| {
        let children = dom.child_elements(NodeId::from_raw(document));
        children.first().map(|root| root.to_raw())
    });
    root.flatten().filter(|_| is_image)
}

/// A fragment with the nodes of `markup` for the place of `start`, the node
/// that a range starts in. Its scripts run as soon as they are in a page.
pub(crate) fn contextual_fragment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    start: u32,
    markup: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = with_dom(scope, |dom| {
        let node = dom.get(NodeId::from_raw(start))?;
        let element = match node.is_element() {
            true => node,
            false => dom.get(node.parent?)?,
        };
        let is_context = element.is_element() && !is_root_element(element);
        is_context.then(|| element.id.to_raw())
    });
    let context = context.flatten().or_else(|| svg_root(scope, start));
    let language = Language::of(scope, start);
    let allowed = Allowed {
        new_scripts: NewScripts::Html,
        ..Allowed::default()
    };
    let Some(nodes) = parse(scope, context, language, markup, allowed) else {
        throw_invalid_xml(
            scope,
            "Failed to execute 'createContextualFragment' on 'Range'",
        );
        return None;
    };
    let fragment = with_dom_mut(scope, |dom| {
        let fragment = dom.create_document_fragment();
        for id in nodes {
            dom.append_child(fragment, NodeId::from_raw(id));
        }
        fragment.to_raw()
    })?;
    if let Some(document) = node_document_id(scope, start) {
        set_owner_doc(scope, fragment, document);
    }
    if language.scripting {
        upgrade_all(scope, &[fragment]);
    }
    wrap_node(scope, fragment)
}
