//! What elements look like before any rule of a page: the part of the style
//! sheet of Chrome that decides which elements show up, and as what box.

use crate::css_values::types::display::Display;
use crate::dom::node::{ElementData, QualName};

const SVG: &str = "http://www.w3.org/2000/svg";

pub(crate) fn is_svg(name: &QualName) -> bool {
    name.ns.as_deref() == Some(SVG)
}

/// `display` of an element that no rule of the page touches, as in Chrome 159.
pub(crate) fn default_display(el: &ElementData) -> Display {
    let tag = el.name.local.as_str();
    if is_svg(&el.name) {
        return match tag {
            "text" | "foreignObject" => Display::Block,
            _ => Display::Inline,
        };
    }
    if !el.name.is_html() {
        return Display::Inline;
    }
    if let Some(hidden) = el.attribute("hidden")
        && !hidden.eq_ignore_ascii_case("until-found")
        && tag != "embed"
    {
        return Display::None;
    }
    match tag {
        "area" | "base" | "basefont" | "datalist" | "head" | "link" | "meta" | "noembed"
        | "noframes" | "param" | "rp" | "script" | "style" | "template" | "title" => Display::None,
        "audio" if el.attribute("controls").is_none() => Display::None,
        "dialog" if el.attribute("open").is_none() => Display::None,
        "input"
            if el
                .attribute("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("hidden")) =>
        {
            Display::None
        }

        "address" | "article" | "aside" | "blockquote" | "body" | "center" | "dd" | "details"
        | "dialog" | "dir" | "div" | "dl" | "dt" | "fieldset" | "figcaption" | "figure"
        | "footer" | "form" | "frame" | "frameset" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
        | "header" | "hgroup" | "hr" | "html" | "legend" | "listing" | "main" | "menu" | "nav"
        | "ol" | "optgroup" | "option" | "p" | "plaintext" | "pre" | "search" | "section"
        | "summary" | "ul" | "xmp" => Display::Block,

        "button" | "input" | "marquee" | "meter" | "progress" | "select" | "textarea" => {
            Display::InlineBlock
        }
        "li" => Display::ListItem,
        "slot" => Display::Contents,
        "table" => Display::Table,
        "caption" => Display::TableCaption,
        "colgroup" => Display::TableColumnGroup,
        "col" => Display::TableColumn,
        "thead" => Display::TableHeaderGroup,
        "tbody" => Display::TableRowGroup,
        "tfoot" => Display::TableFooterGroup,
        "tr" => Display::TableRow,
        "td" | "th" => Display::TableCell,
        _ => Display::Inline,
    }
}

/// Whether the children of `el` show up on the page. Media, frames and form
/// fields draw something else in their place, and SVG keeps its definitions
/// and descriptions out of sight.
pub(crate) fn shows_children(el: &ElementData) -> bool {
    let tag = el.name.local.as_str();
    if is_svg(&el.name) {
        return !matches!(
            tag,
            "clipPath"
                | "defs"
                | "desc"
                | "filter"
                | "linearGradient"
                | "marker"
                | "mask"
                | "metadata"
                | "pattern"
                | "radialGradient"
                | "script"
                | "style"
                | "symbol"
                | "title"
        );
    }
    if !el.name.is_html() {
        return true;
    }
    !matches!(
        tag,
        "audio"
            | "canvas"
            | "embed"
            | "iframe"
            | "img"
            | "input"
            | "meter"
            | "noscript"
            | "object"
            | "progress"
            | "textarea"
            | "video"
    )
}

impl Display {
    /// The box an element becomes as a flex or grid item, as a float, or with
    /// an absolute position (CSS Display Level 3, "blockification").
    pub(crate) fn blockified(self) -> Self {
        match self {
            Self::InlineFlex => Self::Flex,
            Self::InlineGrid => Self::Grid,
            Self::InlineTable => Self::Table,
            Self::Inline
            | Self::InlineBlock
            | Self::TableRow
            | Self::TableCell
            | Self::TableColumn
            | Self::TableColumnGroup
            | Self::TableHeaderGroup
            | Self::TableFooterGroup
            | Self::TableRowGroup
            | Self::TableCaption => Self::Block,
            Self::None
            | Self::Block
            | Self::Flex
            | Self::Grid
            | Self::Table
            | Self::ListItem
            | Self::FlowRoot
            | Self::Contents => self,
        }
    }

    /// Whether the box starts on a line of its own and ends that line.
    pub(crate) fn is_block_level(self) -> bool {
        matches!(
            self,
            Self::Block | Self::Flex | Self::Grid | Self::Table | Self::ListItem | Self::FlowRoot
        )
    }

    /// Whether the box sits in a line of text as one piece.
    pub(crate) fn is_atomic_inline(self) -> bool {
        matches!(
            self,
            Self::InlineBlock | Self::InlineFlex | Self::InlineGrid | Self::InlineTable
        )
    }

    /// Whether the children become items of this box.
    pub(crate) fn blockifies_children(self) -> bool {
        matches!(
            self,
            Self::Flex | Self::InlineFlex | Self::Grid | Self::InlineGrid
        )
    }
}
