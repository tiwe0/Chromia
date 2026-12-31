//! Compact, zero-allocation CSS property name recognizer for
//! `CSSStyleDeclaration` named property interception.
//!
//! Ensures standard W3C / CSS4 / SVG / `-webkit-*` properties resolve cleanly
//! (`""` when unset, `prop in el.style === true`) while ordinary JS properties
//! (`then`, `toJSON`, unknown expandos, custom `--*` variables) return
//! `v8::Intercepted::kNo` (yielding `undefined`, matching Chrome 148).

/// Returns `true` iff `kebab` is a recognized lowercase kebab-case CSS property
/// name (including vendor-prefixed aliases like `-webkit-transform`).
pub(super) fn is_known_css_property(kebab: &str) -> bool {
    if super::blink_props::is_blink_computed_property(kebab) {
        return true;
    }
    if let Some(rest) = kebab
        .strip_prefix("-webkit-")
        .or_else(|| kebab.strip_prefix("-moz-"))
        .or_else(|| kebab.strip_prefix("-ms-"))
        .or_else(|| kebab.strip_prefix("-o-"))
    {
        return is_standard_css_property(rest) || is_vendor_only_suffix(rest);
    }
    is_standard_css_property(kebab)
}

fn is_vendor_only_suffix(suffix: &str) -> bool {
    matches!(
        suffix,
        "line-clamp"
            | "text-fill-color"
            | "text-stroke"
            | "text-stroke-width"
            | "text-stroke-color"
            | "text-size-adjust"
            | "text-security"
            | "font-smoothing"
            | "tap-highlight-color"
            | "overflow-scrolling"
            | "box-orient"
            | "box-pack"
            | "box-align"
            | "box-flex"
            | "box-lines"
            | "box-direction"
            | "box-ordinal-group"
            | "user-drag"
            | "app-region"
            | "mask-composite"
            | "mask-box-image"
            | "border-horizontal-spacing"
            | "border-vertical-spacing"
    )
}

fn is_standard_css_property(name: &str) -> bool {
    if matches!(
        name,
        "all"
            | "appearance"
            | "aspect-ratio"
            | "accent-color"
            | "backface-visibility"
            | "background"
            | "border"
            | "bottom"
            | "box-shadow"
            | "box-sizing"
            | "box-decoration-break"
            | "caption-side"
            | "caret-color"
            | "clear"
            | "clip"
            | "clip-path"
            | "clip-rule"
            | "color"
            | "color-interpolation"
            | "color-interpolation-filters"
            | "color-scheme"
            | "columns"
            | "contain"
            | "container"
            | "content"
            | "content-visibility"
            | "cursor"
            | "cx"
            | "cy"
            | "d"
            | "direction"
            | "display"
            | "dominant-baseline"
            | "empty-cells"
            | "field-sizing"
            | "fill"
            | "fill-opacity"
            | "fill-rule"
            | "filter"
            | "flex"
            | "float"
            | "flood-color"
            | "flood-opacity"
            | "font"
            | "forced-color-adjust"
            | "gap"
            | "grid"
            | "height"
            | "hyphens"
            | "image-orientation"
            | "image-rendering"
            | "inline-size"
            | "inset"
            | "interpolate-size"
            | "isolation"
            | "left"
            | "letter-spacing"
            | "lighting-color"
            | "line-break"
            | "line-height"
            | "list-style"
            | "margin"
            | "mask"
            | "math-depth"
            | "math-shift"
            | "math-style"
            | "mix-blend-mode"
            | "object-fit"
            | "object-position"
            | "offset"
            | "opacity"
            | "order"
            | "orphans"
            | "outline"
            | "overflow"
            | "overlay"
            | "padding"
            | "page"
            | "paint-order"
            | "perspective"
            | "perspective-origin"
            | "pointer-events"
            | "position"
            | "print-color-adjust"
            | "quotes"
            | "r"
            | "resize"
            | "right"
            | "rotate"
            | "row-gap"
            | "ruby-align"
            | "ruby-position"
            | "rx"
            | "ry"
            | "scale"
            | "shape-outside"
            | "shape-margin"
            | "shape-image-threshold"
            | "shape-rendering"
            | "stop-color"
            | "stop-opacity"
            | "stroke"
            | "tab-size"
            | "table-layout"
            | "text-anchor"
            | "text-indent"
            | "text-overflow"
            | "text-rendering"
            | "text-shadow"
            | "text-transform"
            | "text-wrap"
            | "timeline-scope"
            | "top"
            | "touch-action"
            | "transform"
            | "transition"
            | "translate"
            | "unicode-bidi"
            | "user-select"
            | "vector-effect"
            | "vertical-align"
            | "visibility"
            | "white-space"
            | "white-space-collapse"
            | "widows"
            | "width"
            | "will-change"
            | "word-break"
            | "word-spacing"
            | "word-wrap"
            | "writing-mode"
            | "x"
            | "y"
            | "z-index"
            | "zoom"
            | "animation"
            | "backdrop-filter"
            | "block-size"
            | "anchor-name"
            | "anchor-scope"
            | "position-anchor"
            | "position-area"
            | "position-try"
            | "position-visibility"
    ) {
        return true;
    }

    const PREFIXES: &[&str] = &[
        "align-",
        "alignment-",
        "animation-",
        "background-",
        "border-",
        "break-",
        "column-",
        "contain-intrinsic-",
        "container-",
        "counter-",
        "flex-",
        "font-",
        "grid-",
        "inset-",
        "justify-",
        "list-style-",
        "margin-",
        "marker-",
        "mask-",
        "max-",
        "min-",
        "offset-",
        "outline-",
        "overflow-",
        "overscroll-behavior",
        "padding-",
        "page-break-",
        "place-",
        "position-try-",
        "scroll-",
        "scrollbar-",
        "stroke-",
        "text-align",
        "text-combine-",
        "text-decoration",
        "text-emphasis",
        "text-orientation",
        "text-size-adjust",
        "text-underline-",
        "text-wrap-",
        "transform-",
        "transition-",
        "view-timeline",
        "view-transition-",
    ];
    PREFIXES.iter().any(|p| name.starts_with(p))
}
