//! Wave 8 Slice C: Native V8 Window-only `MathMLElement` (`343`), `DOMParser`
//! (`349`), `XMLSerializer` (`350`), `XMLDocument` (`351`), `CDATASection`
//! (`352`), and `ProcessingInstruction` (`353`).
//!
//! - `DOMParser.parseFromString(str, type)` validates Chrome 148's 5 supported
//!   MIME types, parses HTML into a genuine arena-backed detached `Document`, and
//!   XML/XHTML/SVG with `Dom::parse_xml_into` into a genuine `XMLDocument`.
//! - `XMLSerializer.serializeToString(root)` serializes any native `Node`
//!   subtree with proper XML escaping and bounded traversal.

use deno_core::v8;

use super::arena_ops::{get_attr, with_dom, with_dom_mut};
use super::document::iframe_doc::alloc_detached_document_node;
use super::html_element::{
    blur_element_common, focus_element_common, get_or_create_inline_style, set_inline_style_val,
    set_reflected_attr,
};
use super::wrapper::{register_xml_doc, try_node_id, wrap_node};
use crate::dom::NodeId;
use crate::dom::node::NodeData;
use crate::html_parser::{Allowed, parse_html_into};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, ReflectAttr, require_construct_call, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;

struct DomParserState;
struct XmlSerializerState;

// ---------------------------------------------------------------------------
// `MathMLElement` (`343`, parent `Element`, illegal ctor)
// ---------------------------------------------------------------------------

fn require_mathml_id(scope: &mut v8::PinScope, this: v8::Local<v8::Object>) -> Option<u32> {
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::MathMlElement) {
        throw_type_error(scope, "Illegal invocation");
        return None;
    }
    try_node_id(scope, this.into())
}

fn mathml_get_dataset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_mathml_id(scope, this).is_none() {
        return;
    }
    if let Some(ds) = super::dataset::get_or_create_dataset(scope, this) {
        rv.set(ds.into());
    }
}

fn mathml_get_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_mathml_id(scope, this) else {
        return;
    };
    if let Some(st) = get_or_create_inline_style(scope, this, id) {
        rv.set(st.into());
    }
}

fn mathml_set_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_mathml_id(scope, this) else {
        return;
    };
    set_inline_style_val(scope, this, id, args.get(0));
}

fn mathml_get_tab_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_mathml_id(scope, args.this()) else {
        return;
    };
    let n = with_dom(scope, |dom| {
        get_attr(dom, id, "tabindex")
            .and_then(|raw| raw.trim().parse::<i32>().ok())
            .unwrap_or(-1)
    })
    .unwrap_or(-1);
    rv.set_int32(n);
}

fn mathml_set_tab_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_mathml_id(scope, this) else {
        return;
    };
    let Some(n) = args.get(0).int32_value(scope) else {
        return;
    };
    set_reflected_attr(scope, this, id, "tabindex", n.to_string());
}

fn mathml_focus<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_mathml_id(scope, this) else {
        return;
    };
    focus_element_common(scope, this, id);
}

fn mathml_blur<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_mathml_id(scope, this) else {
        return;
    };
    blur_element_common(scope, this, id);
}

// ---------------------------------------------------------------------------
// `ProcessingInstruction` (`353`, parent `CharacterData`)
// ---------------------------------------------------------------------------

fn pi_get_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let target = with_dom(scope, |dom| match dom.get(NodeId::from_raw(id)) {
        Some(n) => match &n.data {
            NodeData::ProcessingInstruction { target, .. } => target.clone(),
            _ => String::new(),
        },
        None => String::new(),
    })
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &target) {
        rv.set(s.into());
    }
}

fn pi_get_sheet<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

// ---------------------------------------------------------------------------
// `DOMParser` (`349`, ctor len 0) & `XMLSerializer` (`350`, ctor len 0)
// ---------------------------------------------------------------------------

fn dom_parser_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "DOMParser") {
        return;
    }
    WebIdlStore::wrap(scope, args.this(), InterfaceId::DomParser, DomParserState);
}

fn dom_parser_parse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'parseFromString' on 'DOMParser': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(input) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(mime) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    if input.len() > MAX_INPUT_BYTES {
        throw_type_error(
            scope,
            "Failed to execute 'parseFromString' on 'DOMParser': input exceeds size limit.",
        );
        return;
    }
    let xml_type = match mime.as_str() {
        "text/html" => None,
        "text/xml" => Some("text/xml"),
        "application/xml" => Some("application/xml"),
        "application/xhtml+xml" => Some("application/xhtml+xml"),
        "image/svg+xml" => Some("image/svg+xml"),
        other => {
            throw_type_error(
                scope,
                &format!(
                    "Failed to execute 'parseFromString' on 'DOMParser': The provided value '{other}' is not a valid enum value of type SupportedType."
                ),
            );
            return;
        }
    };
    let Some(doc_id) = with_dom_mut(scope, |dom| {
        let id = alloc_detached_document_node(dom);
        match xml_type {
            Some(_) => dom.parse_xml_into(id, &input),
            None => parse_html_into(dom, id, &input, Allowed::default()),
        }
        id.to_raw()
    }) else {
        return;
    };
    if let Some(content_type) = xml_type {
        register_xml_doc(scope, doc_id, content_type);
    }
    if let Some(doc) = wrap_node(scope, doc_id) {
        rv.set(doc.into());
    }
}

fn xml_serializer_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "XMLSerializer") {
        return;
    }
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::XmlSerializer,
        XmlSerializerState,
    );
}

fn xml_serializer_serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'serializeToString' on 'XMLSerializer': 1 argument required, but only 0 present.",
        );
        return;
    }
    let arg = args.get(0);
    if !WebIdlStore::is_instance(scope, arg, InterfaceId::Node) {
        throw_type_error(
            scope,
            "Failed to execute 'serializeToString' on 'XMLSerializer': parameter 1 is not of type 'Node'.",
        );
        return;
    }
    let Some(id) = try_node_id(scope, arg) else {
        return;
    };
    let serialized =
        with_dom(scope, |dom| dom.serialize_xml(NodeId::from_raw(id))).unwrap_or_default();
    if let Some(s) = v8_str(scope, &serialized) {
        rv.set(s.into());
    }
}

const MATHML_REFLECTS: &[ReflectAttr] =
    &[ReflectAttr::str("nonce"), ReflectAttr::bool("autofocus")];

/// Install native `MathMLElement` (`343`), `DOMParser` (`349`), `XMLSerializer`
/// (`350`), `XMLDocument` (`351`), `CDATASection` (`352`), and
/// `ProcessingInstruction` (`353`).
pub(crate) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MathMlElement)
        .inherit(InterfaceId::Element)
        .getter("dataset", mathml_get_dataset)
        .getter_setter("style", mathml_get_style, mathml_set_style)
        .getter_setter("tabIndex", mathml_get_tab_index, mathml_set_tab_index)
        .reflect_attrs(MATHML_REFLECTS)
        .method("focus", mathml_focus, 0)
        .method("blur", mathml_blur, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::DomParser, dom_parser_ctor, 0)
        .method("parseFromString", dom_parser_parse, 2)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::XmlSerializer, xml_serializer_ctor, 0)
        .method("serializeToString", xml_serializer_serialize, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::XmlDocument)
        .inherit(InterfaceId::Document)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CdataSection)
        .inherit(InterfaceId::Text)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ProcessingInstruction)
        .inherit(InterfaceId::CharacterData)
        .getter("target", pi_get_target)
        .getter("sheet", pi_get_sheet)
        .finish();
}
