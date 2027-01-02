//! Chrome-148-exact `(Namespace, tagName) -> InterfaceId` dispatch table for
//! all 74 HTML, 71 SVG, and MathML elements.
//!
//! Used by `wrapper::wrap_node` so every DOM element is instantiated directly
//! with its exact native `v8::FunctionTemplate` (`InterfaceId`) with zero JS
//! prototype retargeting.

use super::arena_ops::{HTML_NS, SVG_NS};
use crate::js_runtime::webidl::store::InterfaceId;

/// MathML namespace URI (W3C MathML / WHATWG Infra).
pub const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";

pub use crate::dom::is_custom_element_name as is_potential_custom_element_name;

/// Map a lowercase HTML tag name to its exact Chrome 148 [`InterfaceId`].
pub fn html_tag_to_interface_id(tag_lower: &str) -> InterfaceId {
    match tag_lower {
        "html" => InterfaceId::HtmlHtmlElement,
        "head" => InterfaceId::HtmlHeadElement,
        "title" => InterfaceId::HtmlTitleElement,
        "base" => InterfaceId::HtmlBaseElement,
        "body" => InterfaceId::HtmlBodyElement,
        "div" => InterfaceId::HtmlDivElement,
        "span" => InterfaceId::HtmlSpanElement,
        "p" => InterfaceId::HtmlParagraphElement,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => InterfaceId::HtmlHeadingElement,
        "br" => InterfaceId::HtmlBrElement,
        "hr" => InterfaceId::HtmlHrElement,
        "pre" | "xmp" | "listing" => InterfaceId::HtmlPreElement,
        "blockquote" | "q" => InterfaceId::HtmlQuoteElement,
        "ol" => InterfaceId::HtmlOListElement,
        "ul" => InterfaceId::HtmlUListElement,
        "dl" => InterfaceId::HtmlDListElement,
        "li" => InterfaceId::HtmlLiElement,
        "menu" => InterfaceId::HtmlMenuElement,
        "dir" => InterfaceId::HtmlDirectoryElement,
        "data" => InterfaceId::HtmlDataElement,
        "time" => InterfaceId::HtmlTimeElement,
        "ins" | "del" => InterfaceId::HtmlModElement,
        "picture" => InterfaceId::HtmlPictureElement,
        "source" => InterfaceId::HtmlSourceElement,
        "track" => InterfaceId::HtmlTrackElement,
        "map" => InterfaceId::HtmlMapElement,
        "area" => InterfaceId::HtmlAreaElement,
        "embed" => InterfaceId::HtmlEmbedElement,
        "object" => InterfaceId::HtmlObjectElement,
        "param" => InterfaceId::HtmlParamElement,
        "font" => InterfaceId::HtmlFontElement,
        "marquee" => InterfaceId::HtmlMarqueeElement,
        "frame" => InterfaceId::HtmlFrameElement,
        "frameset" => InterfaceId::HtmlFrameSetElement,
        "fencedframe" => InterfaceId::HtmlFencedFrameElement,
        "geolocation" => InterfaceId::HtmlGeolocationElement,
        "selectedcontent" => InterfaceId::HtmlSelectedContentElement,
        "meta" => InterfaceId::HtmlMetaElement,
        "link" => InterfaceId::HtmlLinkElement,
        "style" => InterfaceId::HtmlStyleElement,
        "script" => InterfaceId::HtmlScriptElement,
        "details" => InterfaceId::HtmlDetailsElement,
        "dialog" => InterfaceId::HtmlDialogElement,
        "template" => InterfaceId::HtmlTemplateElement,
        "iframe" => InterfaceId::HtmlIFrameElement,
        "a" => InterfaceId::HtmlAnchorElement,
        "img" => InterfaceId::HtmlImageElement,
        "canvas" => InterfaceId::HtmlCanvasElement,
        "video" => InterfaceId::HtmlVideoElement,
        "audio" => InterfaceId::HtmlAudioElement,
        "slot" => InterfaceId::HtmlSlotElement,
        "form" => InterfaceId::HtmlFormElement,
        "input" => InterfaceId::HtmlInputElement,
        "button" => InterfaceId::HtmlButtonElement,
        "select" => InterfaceId::HtmlSelectElement,
        "option" => InterfaceId::HtmlOptionElement,
        "optgroup" => InterfaceId::HtmlOptGroupElement,
        "textarea" => InterfaceId::HtmlTextAreaElement,
        "label" => InterfaceId::HtmlLabelElement,
        "fieldset" => InterfaceId::HtmlFieldSetElement,
        "legend" => InterfaceId::HtmlLegendElement,
        "datalist" => InterfaceId::HtmlDataListElement,
        "meter" => InterfaceId::HtmlMeterElement,
        "progress" => InterfaceId::HtmlProgressElement,
        "output" => InterfaceId::HtmlOutputElement,
        "table" => InterfaceId::HtmlTableElement,
        "caption" => InterfaceId::HtmlTableCaptionElement,
        "col" | "colgroup" => InterfaceId::HtmlTableColElement,
        "thead" | "tbody" | "tfoot" => InterfaceId::HtmlTableSectionElement,
        "tr" => InterfaceId::HtmlTableRowElement,
        "td" | "th" => InterfaceId::HtmlTableCellElement,
        // Standard HTML elements whose exact interface is `HTMLElement` in Chrome 148.
        "abbr" | "acronym" | "address" | "article" | "aside" | "b" | "basefont" | "bdi" | "bdo"
        | "big" | "center" | "cite" | "code" | "dd" | "dfn" | "dt" | "em" | "figcaption"
        | "figure" | "footer" | "header" | "hgroup" | "i" | "kbd" | "main" | "mark" | "nav"
        | "nobr" | "noembed" | "noframes" | "noscript" | "plaintext" | "rb" | "rp" | "rt"
        | "rtc" | "ruby" | "s" | "samp" | "search" | "section" | "small" | "strike" | "strong"
        | "sub" | "summary" | "sup" | "tt" | "u" | "var" | "wbr" => InterfaceId::HtmlElement,
        _ if is_potential_custom_element_name(tag_lower) => InterfaceId::HtmlElement,
        _ => InterfaceId::HtmlUnknownElement,
    }
}

/// Map an SVG tag name to its exact Chrome 148 [`InterfaceId`]. The HTML parser
/// restores the capitals in names such as `clipPath`.
pub fn svg_tag_to_interface_id(tag: &str) -> InterfaceId {
    match tag {
        "circle" => InterfaceId::SvgCircleElement,
        "ellipse" => InterfaceId::SvgEllipseElement,
        "line" => InterfaceId::SvgLineElement,
        "path" => InterfaceId::SvgPathElement,
        "polygon" => InterfaceId::SvgPolygonElement,
        "polyline" => InterfaceId::SvgPolylineElement,
        "rect" => InterfaceId::SvgRectElement,
        "a" => InterfaceId::SvgAElement,
        "defs" => InterfaceId::SvgDefsElement,
        "foreignObject" => InterfaceId::SvgForeignObjectElement,
        "g" => InterfaceId::SvgGElement,
        "image" => InterfaceId::SvgImageElement,
        "svg" => InterfaceId::SvgSvgElement,
        "switch" => InterfaceId::SvgSwitchElement,
        "symbol" => InterfaceId::SvgSymbolElement,
        "use" => InterfaceId::SvgUseElement,
        "textPath" => InterfaceId::SvgTextPathElement,
        "text" => InterfaceId::SvgTextElement,
        "tspan" => InterfaceId::SvgTSpanElement,
        "linearGradient" => InterfaceId::SvgLinearGradientElement,
        "radialGradient" => InterfaceId::SvgRadialGradientElement,
        "animate" => InterfaceId::SvgAnimateElement,
        "animateMotion" => InterfaceId::SvgAnimateMotionElement,
        "animateTransform" => InterfaceId::SvgAnimateTransformElement,
        "set" => InterfaceId::SvgSetElement,
        "feFuncA" => InterfaceId::SvgFEFuncAElement,
        "feFuncB" => InterfaceId::SvgFEFuncBElement,
        "feFuncG" => InterfaceId::SvgFEFuncGElement,
        "feFuncR" => InterfaceId::SvgFEFuncRElement,
        "clipPath" => InterfaceId::SvgClipPathElement,
        "desc" => InterfaceId::SvgDescElement,
        "filter" => InterfaceId::SvgFilterElement,
        "mpath" => InterfaceId::SvgMPathElement,
        "marker" => InterfaceId::SvgMarkerElement,
        "mask" => InterfaceId::SvgMaskElement,
        "metadata" => InterfaceId::SvgMetadataElement,
        "pattern" => InterfaceId::SvgPatternElement,
        "script" => InterfaceId::SvgScriptElement,
        "stop" => InterfaceId::SvgStopElement,
        "style" => InterfaceId::SvgStyleElement,
        "title" => InterfaceId::SvgTitleElement,
        "view" => InterfaceId::SvgViewElement,
        "feBlend" => InterfaceId::SvgFEBlendElement,
        "feColorMatrix" => InterfaceId::SvgFEColorMatrixElement,
        "feComponentTransfer" => InterfaceId::SvgFEComponentTransferElement,
        "feComposite" => InterfaceId::SvgFECompositeElement,
        "feConvolveMatrix" => InterfaceId::SvgFEConvolveMatrixElement,
        "feDiffuseLighting" => InterfaceId::SvgFEDiffuseLightingElement,
        "feDisplacementMap" => InterfaceId::SvgFEDisplacementMapElement,
        "feDistantLight" => InterfaceId::SvgFEDistantLightElement,
        "feDropShadow" => InterfaceId::SvgFEDropShadowElement,
        "feFlood" => InterfaceId::SvgFEFloodElement,
        "feGaussianBlur" => InterfaceId::SvgFEGaussianBlurElement,
        "feImage" => InterfaceId::SvgFEImageElement,
        "feMerge" => InterfaceId::SvgFEMergeElement,
        "feMergeNode" => InterfaceId::SvgFEMergeNodeElement,
        "feMorphology" => InterfaceId::SvgFEMorphologyElement,
        "feOffset" => InterfaceId::SvgFEOffsetElement,
        "fePointLight" => InterfaceId::SvgFEPointLightElement,
        "feSpecularLighting" => InterfaceId::SvgFESpecularLightingElement,
        "feSpotLight" => InterfaceId::SvgFESpotLightElement,
        "feTile" => InterfaceId::SvgFETileElement,
        "feTurbulence" => InterfaceId::SvgFETurbulenceElement,
        _ => InterfaceId::SvgElement,
    }
}

/// Resolve an element's `(namespace, local_name)` to its exact Chrome 148 [`InterfaceId`].
pub fn element_interface_id(ns: Option<&str>, local: &str) -> InterfaceId {
    match ns {
        Some(SVG_NS) => svg_tag_to_interface_id(local),
        Some(MATHML_NS) => InterfaceId::MathMlElement,
        Some(HTML_NS) | None => html_tag_to_interface_id(local),
        Some(_) => InterfaceId::Element,
    }
}
