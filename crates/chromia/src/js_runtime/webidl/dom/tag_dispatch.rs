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

/// Returns `true` if `tag_lower` is a valid WHATWG potential custom element
/// name (contains `'-'`, starts with ASCII lowercase, and is not one of the
/// reserved names in HTML §4.13.3).
pub fn is_potential_custom_element_name(tag_lower: &str) -> bool {
    let mut bytes = tag_lower.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() || !tag_lower.contains('-') {
        return false;
    }
    if matches!(
        tag_lower,
        "annotation-xml"
            | "color-profile"
            | "font-face"
            | "font-face-src"
            | "font-face-uri"
            | "font-face-format"
            | "font-face-name"
            | "missing-glyph"
    ) {
        return false;
    }
    tag_lower.chars().all(|c| {
        c.is_ascii_lowercase()
            || c.is_ascii_digit()
            || matches!(c, '-' | '.' | '_')
            || c >= '\u{00B7}'
    })
}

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

/// Returns `true` iff `tag_lower` is an unambiguous SVG element local name
/// (used when `QualName.ns` is `None`; excludes HTML-shared tags like `a`,
/// `script`, `style`, `title` which require explicit `SVG_NS`).
pub fn is_svg_tag_complete(tag_lower: &str) -> bool {
    matches!(
        tag_lower,
        "svg"
            | "path"
            | "circle"
            | "rect"
            | "line"
            | "polygon"
            | "polyline"
            | "ellipse"
            | "g"
            | "text"
            | "tspan"
            | "textpath"
            | "defs"
            | "use"
            | "symbol"
            | "lineargradient"
            | "radialgradient"
            | "stop"
            | "clippath"
            | "mask"
            | "pattern"
            | "filter"
            | "image"
            | "foreignobject"
            | "marker"
            | "desc"
            | "metadata"
            | "switch"
            | "view"
            | "mpath"
            | "animate"
            | "animatemotion"
            | "animatetransform"
            | "set"
            | "feblend"
            | "fecolormatrix"
            | "fecomponenttransfer"
            | "fecomposite"
            | "feconvolvematrix"
            | "fediffuselighting"
            | "fedisplacementmap"
            | "fedistantlight"
            | "fedropshadow"
            | "feflood"
            | "fefunca"
            | "fefuncb"
            | "fefuncg"
            | "fefuncr"
            | "fegaussianblur"
            | "feimage"
            | "femerge"
            | "femergenode"
            | "femorphology"
            | "feoffset"
            | "fepointlight"
            | "fespecularlighting"
            | "fespotlight"
            | "fetile"
            | "feturbulence"
    )
}

/// Map an SVG tag name (preserving exact camelCase when created via
/// `createElementNS`, with lowercase fallback for HTML-parsed inline `<svg>`)
/// to its exact Chrome 148 [`InterfaceId`].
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
        "foreignObject" | "foreignobject" => InterfaceId::SvgForeignObjectElement,
        "g" => InterfaceId::SvgGElement,
        "image" => InterfaceId::SvgImageElement,
        "svg" => InterfaceId::SvgSvgElement,
        "switch" => InterfaceId::SvgSwitchElement,
        "symbol" => InterfaceId::SvgSymbolElement,
        "use" => InterfaceId::SvgUseElement,
        "textPath" | "textpath" => InterfaceId::SvgTextPathElement,
        "text" => InterfaceId::SvgTextElement,
        "tspan" => InterfaceId::SvgTSpanElement,
        "linearGradient" | "lineargradient" => InterfaceId::SvgLinearGradientElement,
        "radialGradient" | "radialgradient" => InterfaceId::SvgRadialGradientElement,
        "animate" => InterfaceId::SvgAnimateElement,
        "animateMotion" | "animatemotion" => InterfaceId::SvgAnimateMotionElement,
        "animateTransform" | "animatetransform" => InterfaceId::SvgAnimateTransformElement,
        "set" => InterfaceId::SvgSetElement,
        "feFuncA" | "fefunca" => InterfaceId::SvgFEFuncAElement,
        "feFuncB" | "fefuncb" => InterfaceId::SvgFEFuncBElement,
        "feFuncG" | "fefuncg" => InterfaceId::SvgFEFuncGElement,
        "feFuncR" | "fefuncr" => InterfaceId::SvgFEFuncRElement,
        "clipPath" | "clippath" => InterfaceId::SvgClipPathElement,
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
        "feBlend" | "feblend" => InterfaceId::SvgFEBlendElement,
        "feColorMatrix" | "fecolormatrix" => InterfaceId::SvgFEColorMatrixElement,
        "feComponentTransfer" | "fecomponenttransfer" => InterfaceId::SvgFEComponentTransferElement,
        "feComposite" | "fecomposite" => InterfaceId::SvgFECompositeElement,
        "feConvolveMatrix" | "feconvolvematrix" => InterfaceId::SvgFEConvolveMatrixElement,
        "feDiffuseLighting" | "fediffuselighting" => InterfaceId::SvgFEDiffuseLightingElement,
        "feDisplacementMap" | "fedisplacementmap" => InterfaceId::SvgFEDisplacementMapElement,
        "feDistantLight" | "fedistantlight" => InterfaceId::SvgFEDistantLightElement,
        "feDropShadow" | "fedropshadow" => InterfaceId::SvgFEDropShadowElement,
        "feFlood" | "feflood" => InterfaceId::SvgFEFloodElement,
        "feGaussianBlur" | "fegaussianblur" => InterfaceId::SvgFEGaussianBlurElement,
        "feImage" | "feimage" => InterfaceId::SvgFEImageElement,
        "feMerge" | "femerge" => InterfaceId::SvgFEMergeElement,
        "feMergeNode" | "femergenode" => InterfaceId::SvgFEMergeNodeElement,
        "feMorphology" | "femorphology" => InterfaceId::SvgFEMorphologyElement,
        "feOffset" | "feoffset" => InterfaceId::SvgFEOffsetElement,
        "fePointLight" | "fepointlight" => InterfaceId::SvgFEPointLightElement,
        "feSpecularLighting" | "fespecularlighting" => InterfaceId::SvgFESpecularLightingElement,
        "feSpotLight" | "fespotlight" => InterfaceId::SvgFESpotLightElement,
        "feTile" | "fetile" => InterfaceId::SvgFETileElement,
        "feTurbulence" | "feturbulence" => InterfaceId::SvgFETurbulenceElement,
        _ => InterfaceId::SvgElement,
    }
}

/// Resolve an element's `(namespace, local_name)` to its exact Chrome 148 [`InterfaceId`].
pub fn element_interface_id(ns: Option<&str>, local: &str) -> InterfaceId {
    match ns {
        Some(SVG_NS) => svg_tag_to_interface_id(local),
        Some(MATHML_NS) => InterfaceId::MathMlElement,
        Some(HTML_NS) => html_tag_to_interface_id(&local.to_ascii_lowercase()),
        None => {
            let lower = local.to_ascii_lowercase();
            if is_svg_tag_complete(&lower) {
                svg_tag_to_interface_id(local)
            } else {
                html_tag_to_interface_id(&lower)
            }
        }
        Some(_) => InterfaceId::Element,
    }
}
