//! Pure Rust CSS declaration parsing, serialization, property-name mapping,
//! inline `DomState` synchronization, and computed-style cascade resolution.

use super::adopted::collect_adopted_sheets_for_doc;
use super::compiled_index::{CompiledCssomIndex, ComputedCacheEpoch};
use super::computed_value::{finish, used_margin};
use super::css_namespace::lookup_registered_property;
use super::layout_invalidation::inline_layout_decls_changed;
use super::media_query::MediaEnv;
use crate::css_selectors::completely;
use crate::css_values::types::length::CalcContext;
use crate::dom::node::{NodeId, QualName};
use crate::js_runtime::extensions::layout_ext::css_default;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::state::{DomState, root_document_id};
use crate::js_runtime::webidl::dom::arena_ops::{set_attr, with_dom_mut};
use crate::js_runtime::webidl::dom::element_attrs::report_attribute_change;
use crate::js_runtime::webidl::dom::style_epoch::Place;
use crate::js_runtime::webidl::dom::wrapper::wrap_node;
use crate::layout::fast_hash::FastMap;
use deno_core::{JsRuntime, v8};
use std::sync::Arc;

/// Parsed `pseudoElt` target for `window.getComputedStyle(el, pseudoElt)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ComputedPseudo {
    /// Normal element computed style (omitted, `null`, `undefined`, or `""`).
    None,
    /// Valid normalized pseudo-element name without leading colons (e.g.
    /// `"before"`, `"after"`, `"-webkit-datetime-edit"`).
    Valid(String),
    /// Non-empty invalid `pseudoElt` string (matches no rules and never leaks
    /// element styles).
    Invalid,
}

/// A single CSS property declaration inside a `CSSStyleDeclaration`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CssDecl {
    pub name: String,
    pub value: String,
    pub important: bool,
}

/// Ordered list of CSS declarations preserving insertion order and `!important`
/// priorities.
#[derive(Debug, Clone, Default)]
pub(super) struct DeclList {
    pub decls: Vec<CssDecl>,
}

impl DeclList {
    /// Parse a CSS declaration block (e.g. `color: red; font-size: 14px !important;`)
    /// respecting quotes and parentheses (such as `url(data:image/png;base64,...)`).
    pub fn parse(raw: &str) -> Self {
        let mut out = Self::default();
        for chunk in split_top_level(raw, ';') {
            let trimmed = chunk.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some(colon) = trimmed.find(':') else {
                continue;
            };
            let raw_name = trimmed[..colon].trim();
            if raw_name.is_empty() {
                continue;
            }
            let name = normalize_css_name(raw_name);
            let rhs = trimmed[colon + 1..].trim();
            let (val, important) = strip_important_suffix(rhs);
            let is_outranked =
                !important && out.decls.iter().any(|d| d.important && d.name == name);
            if val.is_empty() || is_outranked {
                continue;
            }
            out.upsert(name, val.to_string(), important);
        }
        out
    }

    /// Serialize declarations into canonical Chrome `cssText` format.
    pub fn serialize(&self) -> String {
        if self.decls.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        for (i, d) in self.decls.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(&d.name);
            out.push_str(": ");
            out.push_str(&d.value);
            if d.important {
                out.push_str(" !important");
            }
            out.push(';');
        }
        out
    }

    pub fn len(&self) -> usize {
        self.decls.len()
    }

    pub fn get_value(&self, prop: &str) -> &str {
        let key = normalize_css_name(prop);
        self.decls
            .iter()
            .find(|d| d.name == key)
            .map(|d| d.value.as_str())
            .unwrap_or("")
    }

    pub fn get_priority(&self, prop: &str) -> &str {
        let key = normalize_css_name(prop);
        self.decls
            .iter()
            .find(|d| d.name == key && d.important)
            .map(|_| "important")
            .unwrap_or("")
    }

    /// Set or remove a declaration per CSSOM §6.7.2 (`setProperty`).
    /// Returns `true` if modified.
    pub fn set_property(&mut self, prop: &str, raw_value: &str, priority: &str) -> bool {
        let name = normalize_css_name(prop.trim());
        if name.is_empty() {
            return false;
        }
        let prio_trimmed = priority.trim();
        let important = if prio_trimmed.is_empty() {
            false
        } else if prio_trimmed.eq_ignore_ascii_case("important") {
            true
        } else {
            // CSSOM: invalid priority argument is silently ignored.
            return false;
        };
        let val = raw_value.trim();
        if val.is_empty() {
            return !self.remove_property(&name).is_empty();
        }
        let (clean_val, has_inline_imp) = strip_important_suffix(val);
        if clean_val.is_empty() {
            return !self.remove_property(&name).is_empty();
        }
        self.upsert(name, clean_val.to_string(), important || has_inline_imp)
    }

    /// Remove a declaration and return its previous value (or `""`).
    pub fn remove_property(&mut self, prop: &str) -> String {
        let key = normalize_css_name(prop.trim());
        if let Some(pos) = self.decls.iter().position(|d| d.name == key) {
            self.decls.remove(pos).value
        } else {
            String::new()
        }
    }

    /// Returns `true` if modified.
    fn upsert(&mut self, name: String, value: String, important: bool) -> bool {
        let decl = CssDecl {
            name,
            value,
            important,
        };
        match self.decls.iter_mut().find(|d| d.name == decl.name) {
            Some(existing) if *existing == decl => false,
            Some(existing) => {
                *existing = decl;
                true
            }
            None => {
                self.decls.push(decl);
                true
            }
        }
    }
}

/// Split `input` by `delim` only outside single/double quotes and parentheses.
pub(super) fn split_top_level(input: &str, delim: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut paren_depth = 0u32;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quote.is_some() {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '(' => paren_depth = paren_depth.saturating_add(1),
            ')' => paren_depth = paren_depth.saturating_sub(1),
            c if c == delim && paren_depth == 0 => {
                parts.push(&input[start..idx]);
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&input[start..]);
    parts
}

fn strip_important_suffix(rhs: &str) -> (&str, bool) {
    let trimmed = rhs.trim();
    if let Some(bang) = trimmed.rfind('!') {
        let after = trimmed[bang + 1..].trim();
        if after.eq_ignore_ascii_case("important") {
            return (trimmed[..bang].trim_end(), true);
        }
    }
    (trimmed, false)
}

pub(super) fn normalize_css_name(raw: &str) -> String {
    if raw.starts_with("--") {
        raw.to_string()
    } else {
        raw.to_ascii_lowercase()
    }
}

/// Convert a JS `CSSStyleDeclaration` property key (camelCase or kebab-case)
/// into its canonical kebab-case CSS property name, returning `None` if it is
/// not a recognized CSS property (so `style.then`, `style.notAProp`, and
/// `style["--custom"]` stay `undefined` as in Chrome 148).
pub(super) fn js_prop_to_css_name(prop: &str) -> Option<String> {
    if prop.is_empty() || prop.starts_with("--") || prop.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if prop == "cssFloat" || prop == "float" {
        return Some("float".to_string());
    }
    if !prop.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }

    let mut kebab = String::with_capacity(prop.len() + 4);
    let starts_vendor = prop.starts_with("webkit")
        || prop.starts_with("Webkit")
        || prop.starts_with("moz")
        || prop.starts_with("Moz")
        || prop.starts_with("ms")
        || prop.starts_with("Ms");
    if starts_vendor && !prop.starts_with('-') {
        let first_upper = prop.bytes().skip(1).any(|b| b.is_ascii_uppercase());
        if first_upper {
            kebab.push('-');
        }
    }
    for (idx, b) in prop.bytes().enumerate() {
        if b.is_ascii_uppercase() {
            if idx > 0 && !kebab.ends_with('-') {
                kebab.push('-');
            }
            kebab.push((b + 32) as char);
        } else {
            kebab.push(b as char);
        }
    }
    if super::css_props::is_known_css_property(&kebab) {
        Some(kebab)
    } else {
        None
    }
}

/// Read an element's inline `style` attribute from `DomState` as a [`DeclList`].
pub(super) fn read_inline_decls(scope: &mut v8::PinScope, node_id: i32) -> DeclList {
    if node_id < 0 {
        return DeclList::default();
    }
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    let Some(ds) = op_state.try_borrow::<DomState>() else {
        return DeclList::default();
    };
    let id = NodeId::from_raw(node_id as u32);
    let raw = ds
        .dom
        .get(id)
        .and_then(|n| n.as_element())
        .and_then(|e| {
            e.attrs
                .iter()
                .find(|a| a.name.local.eq_ignore_ascii_case("style"))
                .map(|a| a.value.as_str())
        })
        .unwrap_or("");
    DeclList::parse(raw)
}

/// Write `decls` as the `style` attribute of an element, and report that.
/// Layout is only invalidated if a layout-affecting declaration (or `--*`
/// custom property, or a CSS `[style]` selector) changed on an element with a
/// [`Place`].
pub(super) fn write_inline_decls(scope: &mut v8::PinScope, node_id: i32, decls: &DeclList) {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::WriteInlineDecls);
    let Ok(id) = u32::try_from(node_id) else {
        return;
    };
    let (style, new) = (QualName::new("style"), decls.serialize());
    let old = with_dom_mut(scope, |dom| set_attr(dom, id, style.clone(), new.clone()));
    let Some(old) = old.flatten() else {
        return;
    };
    let layout_changed = inline_layout_decls_changed(old.as_deref(), decls);
    if let Some(ds) = JsRuntime::op_state_from(scope)
        .borrow_mut()
        .try_borrow_mut::<DomState>()
        && let Some(place) = Place::of(ds, NodeId::from_raw(id))
        && (layout_changed || ds.attr_affects_layout(place.document, "style"))
    {
        let (id, values) = (NodeId::from_raw(id), [old.as_deref(), Some(&new)]);
        (ds.layout_engine).attribute_changed(&ds.dom, id, "style", values, true);
    }
    if let Some(el) = wrap_node(scope, id) {
        report_attribute_change(scope, el, id, &style, old.as_deref(), Some(&new));
    }
}

fn build_calc_context(op_state: &deno_core::OpState) -> CalcContext {
    let mut ctx = CalcContext::default();
    let profile = op_state
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .or_else(|| {
            op_state
                .try_borrow::<DomState>()
                .and_then(|d| d.stealth_profile.as_ref())
        });
    if let Some(p) = profile {
        ctx.viewport_w = p.inner_width as f64;
        ctx.viewport_h = p.inner_height as f64;
        ctx.container_w = p.inner_width as f64;
        ctx.container_h = p.inner_height as f64;
        ctx.root_font_size_px = 16.0;
        ctx.font_size_px = 16.0;
    }
    ctx
}

/// Inherited CSS properties walked up the ancestor chain in computed style.
const INHERITED_PROPS: &[&str] = &[
    "color",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "font-variant",
    "line-height",
    "letter-spacing",
    "word-spacing",
    "text-align",
    "text-indent",
    "text-transform",
    "white-space",
    "direction",
    "visibility",
    "cursor",
    "list-style-type",
    "list-style-position",
    "list-style-image",
    "list-style",
    "border-collapse",
    "border-spacing",
    "caption-side",
    "empty-cells",
    "quotes",
    "orphans",
    "widows",
    "text-decoration-color",
];

pub(super) fn read_element_context(
    scope: &mut v8::PinScope,
    node_id: i32,
) -> Option<(NodeId, bool, CalcContext, MediaEnv)> {
    if node_id < 0 {
        return None;
    }
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    let ds = op_state.try_borrow::<DomState>()?;
    let id = NodeId::from_raw(node_id as u32);
    ds.dom.get(id)?.as_element()?;
    let maybe_root = root_document_id(&ds.dom, id);
    let is_connected = maybe_root.is_some();
    let root_doc = maybe_root.unwrap_or(NodeId::DOCUMENT);
    let ctx = build_calc_context(&op_state);
    let media_env = MediaEnv::from_op_state(&op_state);
    Some((root_doc, is_connected, ctx, media_env))
}

fn pseudo_css_default(property: &str) -> String {
    match property {
        "display" => "inline".into(),
        "content" => "none".into(),
        _ => css_default(property),
    }
}

fn get_or_resolve_node_decls(
    ds: &mut DomState,
    env: &PropResolveCtx<'_>,
    node_id: NodeId,
    pseudo: Option<&str>,
) -> Arc<FastMap<Box<str>, Box<str>>> {
    let root_raw = env.root_doc.to_raw();
    let node_raw = node_id.to_raw();
    if env.use_cache
        && let Some(hit) = ds
            .computed_style_cache
            .get_node_decls(root_raw, node_raw, pseudo)
    {
        return hit;
    }
    let anc_mask = if pseudo.is_none() {
        if env.use_cache {
            ds.computed_style_cache
                .ancestor_mask_for(&ds.dom, root_raw, node_id, env.cssom_index)
        } else {
            env.cssom_index
                .compute_ancestor_mask_uncached(&ds.dom, node_id)
        }
    } else {
        crate::layout::bloom::AncestorMask::EMPTY
    };
    let (resolved, is_complete) = completely(|| {
        env.cssom_index
            .resolve_node_own_decls(&ds.dom, node_id, pseudo, anc_mask)
    });
    let resolved = Arc::new(resolved);
    if env.use_cache && is_complete {
        ds.computed_style_cache.insert_node_decls(
            root_raw,
            node_raw,
            pseudo,
            Arc::clone(&resolved),
        );
    }
    resolved
}

fn serialize_box_shorthand(t: &str, r: &str, b: &str, l: &str) -> String {
    if t == r && r == b && b == l {
        t.to_string()
    } else if t == b && r == l {
        format!("{t} {r}")
    } else if r == l {
        format!("{t} {r} {b}")
    } else {
        format!("{t} {r} {b} {l}")
    }
}

struct PropResolveCtx<'a> {
    cssom_index: &'a CompiledCssomIndex,
    root_doc: NodeId,
    use_cache: bool,
    ctx: &'a CalcContext,
}

struct PropQuery<'a> {
    id: NodeId,
    target_pseudo: Option<&'a str>,
    property: &'a str,
    is_custom: bool,
    should_inherit: bool,
    custom_initial: Option<&'a str>,
}

fn resolve_single_prop(ds: &mut DomState, env: &PropResolveCtx<'_>, q: &PropQuery<'_>) -> String {
    let default_val = |pseudo: Option<&str>| {
        if q.is_custom {
            q.custom_initial.unwrap_or("").to_string()
        } else if pseudo.is_some() {
            pseudo_css_default(q.property)
        } else {
            css_default(q.property)
        }
    };

    let mut cur_pseudo = q.target_pseudo;
    let mut cur_id = Some(q.id);

    while let Some(nid) = cur_id {
        let own = get_or_resolve_node_decls(ds, env, nid, cur_pseudo);
        if let Some(raw) = own.get(q.property) {
            let trimmed = raw.trim();
            if trimmed.eq_ignore_ascii_case("initial") {
                return default_val(cur_pseudo);
            }
            if !trimmed.eq_ignore_ascii_case("inherit") {
                if trimmed.eq_ignore_ascii_case("unset")
                    || trimmed.eq_ignore_ascii_case("revert")
                    || trimmed.eq_ignore_ascii_case("revert-layer")
                {
                    if !q.should_inherit {
                        return default_val(cur_pseudo);
                    }
                } else {
                    return finish(q.property, trimmed, env.ctx);
                }
            }
        } else if !q.should_inherit {
            return default_val(cur_pseudo);
        }

        if cur_pseudo.is_some() {
            // Pseudo-elements inherit first from their originating element.
            cur_pseudo = None;
        } else {
            cur_id = ds.dom.get(nid).and_then(|n| n.parent);
        }
    }

    default_val(cur_pseudo)
}

/// Compute the live resolved value of a single CSS property for `node_id`
/// (and optional pseudo-element) using the compiled bucketed CSSOM index and
/// epoch-validated per-node cache:
/// - Element (`ComputedPseudo::None`): inline -> indexed stylesheet + adopted
///   rules (CSS Cascade Level 5 `!important` + `@layer` + specificity + source
///   order + shorthand expansion) -> inherited ancestors (respecting
///   `@property`/`CSS.registerProperty` `inherits`) -> registered
///   `initial-value` / `css_default`.
/// - Valid pseudo-element (`ComputedPseudo::Valid`): matching pseudo-element
///   rules -> inherited from originating element & ancestors -> registered
///   `initial-value` / `pseudo_css_default`.
/// - Invalid pseudo-element (`ComputedPseudo::Invalid`): `""`.
///
/// Margins are those that the layout uses.
pub(super) fn compute_single_style(
    scope: &mut v8::PinScope,
    node_id: i32,
    raw_property: &str,
    pseudo: &ComputedPseudo,
) -> String {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::GetComputedStyle);
    let target_pseudo = match pseudo {
        ComputedPseudo::Invalid => return String::new(),
        ComputedPseudo::None => None,
        ComputedPseudo::Valid(name) => Some(name.as_str()),
    };
    let property = normalize_css_name(raw_property.trim());
    if property.is_empty() {
        return String::new();
    }
    if target_pseudo.is_some() || !property.starts_with("margin") {
        return computed_style(scope, node_id, &property, target_pseudo);
    }
    let mut margin = |side: &str| {
        let value = computed_style(scope, node_id, side, None);
        let id = u32::try_from(node_id).ok();
        id.and_then(|id| used_margin(scope, id, side, &value))
            .unwrap_or(value)
    };
    if property != "margin" {
        return margin(&property);
    }
    let [top, right, bottom, left] =
        ["margin-top", "margin-right", "margin-bottom", "margin-left"].map(&mut margin);
    serialize_box_shorthand(&top, &right, &bottom, &left)
}

/// The value of a property as the cascade gives it.
fn computed_style(
    scope: &mut v8::PinScope,
    node_id: i32,
    property: &str,
    target_pseudo: Option<&str>,
) -> String {
    let default_for = |prop: &str| {
        if target_pseudo.is_some() {
            pseudo_css_default(prop)
        } else {
            css_default(prop)
        }
    };

    let is_custom = property.starts_with("--");
    let js_reg = if is_custom {
        lookup_registered_property(scope, property)
    } else {
        None
    };

    let Some((root_doc, is_connected, ctx, media_env)) = read_element_context(scope, node_id)
    else {
        if is_custom {
            return js_reg.and_then(|r| r.initial_value).unwrap_or_default();
        }
        return default_for(property);
    };

    let adopted = collect_adopted_sheets_for_doc(scope, root_doc, &media_env);

    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    let Some(ds) = op_state.try_borrow_mut::<DomState>() else {
        return default_for(property);
    };

    let Some((cssom_index, at_properties)) =
        ds.ensure_cssom_index_with_adopted(root_doc, &media_env, &adopted.sheets, adopted.sig)
    else {
        return default_for(property);
    };
    let cache_epoch = ComputedCacheEpoch {
        style_epoch: ds.style_epoch(),
        computed_style_epoch: ds.computed_style_epoch(),
        dom_version: ds.dom.version(),
        media_sig: media_env.cache_key(),
        adopted_sig: adopted.sig,
    };
    ds.computed_style_cache.ensure_epoch(cache_epoch);

    let env = PropResolveCtx {
        cssom_index: &cssom_index,
        root_doc,
        use_cache: is_connected,
        ctx: &ctx,
    };

    let (custom_inherits, custom_initial) = if is_custom {
        if let Some(reg) = js_reg {
            (reg.inherits, reg.initial_value)
        } else {
            at_properties
                .iter()
                .rfind(|d| d.name == property)
                .map_or((true, None), |d| (d.inherits, d.initial_value.clone()))
        }
    } else {
        (false, None)
    };

    let id = NodeId::from_raw(node_id as u32);

    // Synthesize `margin`/`padding` shorthands from resolved side longhands so
    // longhand overrides (`margin: 10px; margin-top: 20px;`) reflect cleanly.
    if matches!(property, "margin" | "padding") {
        let sides = if property == "margin" {
            ["margin-top", "margin-right", "margin-bottom", "margin-left"]
        } else {
            [
                "padding-top",
                "padding-right",
                "padding-bottom",
                "padding-left",
            ]
        };
        let own = get_or_resolve_node_decls(ds, &env, id, target_pseudo);
        if sides.iter().any(|s| own.contains_key(*s)) {
            let vals: Vec<String> = sides
                .iter()
                .map(|s| {
                    resolve_single_prop(
                        ds,
                        &env,
                        &PropQuery {
                            id,
                            target_pseudo,
                            property: s,
                            is_custom: false,
                            should_inherit: false,
                            custom_initial: None,
                        },
                    )
                })
                .collect();
            return serialize_box_shorthand(&vals[0], &vals[1], &vals[2], &vals[3]);
        }
    }

    let should_inherit = if is_custom {
        custom_inherits
    } else {
        INHERITED_PROPS.contains(&property)
    };
    resolve_single_prop(
        ds,
        &env,
        &PropQuery {
            id,
            target_pseudo,
            property,
            is_custom,
            should_inherit,
            custom_initial: custom_initial.as_deref(),
        },
    )
}
