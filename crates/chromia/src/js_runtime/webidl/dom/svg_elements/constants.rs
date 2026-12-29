//! Chrome-148-exact SVG enum constant tables and reflected attribute tables
//! used by [`super::table`].

use crate::js_runtime::webidl::builder::ReflectAttr;

pub(super) const SVG_A_REFLECTS: &[ReflectAttr] = &[
    ReflectAttr::str("rel"),
    ReflectAttr::token_list("relList", "rel"),
    ReflectAttr::str("download"),
    ReflectAttr::str("ping"),
    ReflectAttr::str("hreflang"),
    ReflectAttr::str("type"),
    ReflectAttr::str_attr("referrerPolicy", "referrerpolicy"),
];

pub(super) const SVG_IMAGE_REFLECTS: &[ReflectAttr] = &[
    ReflectAttr::nullable_str("crossOrigin", "crossorigin"),
    ReflectAttr::str_default("decoding", "decoding", "auto"),
];

pub(super) const SVG_SCRIPT_REFLECTS: &[ReflectAttr] =
    &[ReflectAttr::str("type"), ReflectAttr::bool("async")];

pub(super) const SVG_STYLE_REFLECTS: &[ReflectAttr] = &[
    ReflectAttr::str("type"),
    ReflectAttr::str("media"),
    ReflectAttr::str("title"),
];

pub(super) const TEXTPATH_CONSTS: &[(&str, u32)] = &[
    ("TEXTPATH_METHODTYPE_UNKNOWN", 0),
    ("TEXTPATH_METHODTYPE_ALIGN", 1),
    ("TEXTPATH_METHODTYPE_STRETCH", 2),
    ("TEXTPATH_SPACINGTYPE_UNKNOWN", 0),
    ("TEXTPATH_SPACINGTYPE_AUTO", 1),
    ("TEXTPATH_SPACINGTYPE_EXACT", 2),
];

pub(super) const SPREAD_CONSTS: &[(&str, u32)] = &[
    ("SVG_SPREADMETHOD_UNKNOWN", 0),
    ("SVG_SPREADMETHOD_PAD", 1),
    ("SVG_SPREADMETHOD_REFLECT", 2),
    ("SVG_SPREADMETHOD_REPEAT", 3),
];

pub(super) const COMP_TRANSFER_CONSTS: &[(&str, u32)] = &[
    ("SVG_FECOMPONENTTRANSFER_TYPE_UNKNOWN", 0),
    ("SVG_FECOMPONENTTRANSFER_TYPE_IDENTITY", 1),
    ("SVG_FECOMPONENTTRANSFER_TYPE_TABLE", 2),
    ("SVG_FECOMPONENTTRANSFER_TYPE_DISCRETE", 3),
    ("SVG_FECOMPONENTTRANSFER_TYPE_LINEAR", 4),
    ("SVG_FECOMPONENTTRANSFER_TYPE_GAMMA", 5),
];

pub(super) const MARKER_CONSTS: &[(&str, u32)] = &[
    ("SVG_MARKERUNITS_UNKNOWN", 0),
    ("SVG_MARKERUNITS_USERSPACEONUSE", 1),
    ("SVG_MARKERUNITS_STROKEWIDTH", 2),
    ("SVG_MARKER_ORIENT_UNKNOWN", 0),
    ("SVG_MARKER_ORIENT_AUTO", 1),
    ("SVG_MARKER_ORIENT_ANGLE", 2),
];

pub(super) const ZOOM_CONSTS: &[(&str, u32)] = &[
    ("SVG_ZOOMANDPAN_UNKNOWN", 0),
    ("SVG_ZOOMANDPAN_DISABLE", 1),
    ("SVG_ZOOMANDPAN_MAGNIFY", 2),
];

pub(super) const FEBLEND_CONSTS: &[(&str, u32)] = &[
    ("SVG_FEBLEND_MODE_UNKNOWN", 0),
    ("SVG_FEBLEND_MODE_NORMAL", 1),
    ("SVG_FEBLEND_MODE_MULTIPLY", 2),
    ("SVG_FEBLEND_MODE_SCREEN", 3),
    ("SVG_FEBLEND_MODE_DARKEN", 4),
    ("SVG_FEBLEND_MODE_LIGHTEN", 5),
    ("SVG_FEBLEND_MODE_OVERLAY", 6),
    ("SVG_FEBLEND_MODE_COLOR_DODGE", 7),
    ("SVG_FEBLEND_MODE_COLOR_BURN", 8),
    ("SVG_FEBLEND_MODE_HARD_LIGHT", 9),
    ("SVG_FEBLEND_MODE_SOFT_LIGHT", 10),
    ("SVG_FEBLEND_MODE_DIFFERENCE", 11),
    ("SVG_FEBLEND_MODE_EXCLUSION", 12),
    ("SVG_FEBLEND_MODE_HUE", 13),
    ("SVG_FEBLEND_MODE_SATURATION", 14),
    ("SVG_FEBLEND_MODE_COLOR", 15),
    ("SVG_FEBLEND_MODE_LUMINOSITY", 16),
];

pub(super) const FECOLORMATRIX_CONSTS: &[(&str, u32)] = &[
    ("SVG_FECOLORMATRIX_TYPE_UNKNOWN", 0),
    ("SVG_FECOLORMATRIX_TYPE_MATRIX", 1),
    ("SVG_FECOLORMATRIX_TYPE_SATURATE", 2),
    ("SVG_FECOLORMATRIX_TYPE_HUEROTATE", 3),
    ("SVG_FECOLORMATRIX_TYPE_LUMINANCETOALPHA", 4),
];

pub(super) const FECOMPOSITE_CONSTS: &[(&str, u32)] = &[
    ("SVG_FECOMPOSITE_OPERATOR_UNKNOWN", 0),
    ("SVG_FECOMPOSITE_OPERATOR_OVER", 1),
    ("SVG_FECOMPOSITE_OPERATOR_IN", 2),
    ("SVG_FECOMPOSITE_OPERATOR_OUT", 3),
    ("SVG_FECOMPOSITE_OPERATOR_ATOP", 4),
    ("SVG_FECOMPOSITE_OPERATOR_XOR", 5),
    ("SVG_FECOMPOSITE_OPERATOR_ARITHMETIC", 6),
];

pub(super) const FECONVOLVE_CONSTS: &[(&str, u32)] = &[
    ("SVG_EDGEMODE_UNKNOWN", 0),
    ("SVG_EDGEMODE_DUPLICATE", 1),
    ("SVG_EDGEMODE_WRAP", 2),
    ("SVG_EDGEMODE_NONE", 3),
];

pub(super) const FEDISPLACEMENT_CONSTS: &[(&str, u32)] = &[
    ("SVG_CHANNEL_UNKNOWN", 0),
    ("SVG_CHANNEL_R", 1),
    ("SVG_CHANNEL_G", 2),
    ("SVG_CHANNEL_B", 3),
    ("SVG_CHANNEL_A", 4),
];

pub(super) const FEMORPH_CONSTS: &[(&str, u32)] = &[
    ("SVG_MORPHOLOGY_OPERATOR_UNKNOWN", 0),
    ("SVG_MORPHOLOGY_OPERATOR_ERODE", 1),
    ("SVG_MORPHOLOGY_OPERATOR_DILATE", 2),
];

pub(super) const FETURBULENCE_CONSTS: &[(&str, u32)] = &[
    ("SVG_TURBULENCE_TYPE_UNKNOWN", 0),
    ("SVG_TURBULENCE_TYPE_FRACTALNOISE", 1),
    ("SVG_TURBULENCE_TYPE_TURBULENCE", 2),
    ("SVG_STITCHTYPE_UNKNOWN", 0),
    ("SVG_STITCHTYPE_STITCH", 1),
    ("SVG_STITCHTYPE_NOSTITCH", 2),
];
