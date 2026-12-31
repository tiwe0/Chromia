//! Pure Rust CSS declaration parsing, serialization, property-name mapping,
//! inline `DomState` synchronization, and computed-style cascade resolution.

use super::adopted::collect_adopted_rules_for_doc;
use super::at_rules::{AtPropertyDef, extract_at_property_rules};
use super::blink_props::{is_color_property, resolve_system_color};
use super::css_namespace::lookup_registered_property;
use super::layout_invalidation::inline_layout_decls_changed;
use super::media_query::MediaEnv;
use crate::css_values::calc::resolve_computed_value;
use crate::css_values::types::length::CalcContext;
use crate::dom::node::{Attribute, NodeId, QualName};
use crate::dom::{Dom, DomElement};
use crate::js_runtime::extensions::layout_ext::css_default;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::state::{CachedRule, DomState, root_document_id};
use deno_core::{JsRuntime, v8};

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
            if val.is_empty() {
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
        self.upsert(name, clean_val.to_string(), important || has_inline_imp);
        true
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

    fn upsert(&mut self, name: String, value: String, important: bool) {
        if let Some(existing) = self.decls.iter_mut().find(|d| d.name == name) {
            existing.value = value;
            existing.important = important;
        } else {
            self.decls.push(CssDecl {
                name,
                value,
                important,
            });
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

/// Write a [`DeclList`] back to an element's `style` attribute in `DomState`
/// and invalidate layout ONLY if a layout-affecting declaration (or `--*`
/// custom property, or a CSS `[style]` selector) actually changed on a
/// connected element.
pub(super) fn write_inline_decls(scope: &mut v8::PinScope, node_id: i32, decls: &DeclList) {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::WriteInlineDecls);
    if node_id < 0 {
        return;
    }
    let css_text = decls.serialize();
    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    let Some(ds) = op_state.try_borrow_mut::<DomState>() else {
        return;
    };
    let id = NodeId::from_raw(node_id as u32);
    let Some(old_raw) = ds.dom.get(id).and_then(|n| n.as_element()).map(|e| {
        e.attrs
            .iter()
            .find(|a| a.name.local.eq_ignore_ascii_case("style"))
            .map(|a| a.value.clone())
    }) else {
        return;
    };
    let unchanged = match old_raw.as_deref() {
        None => css_text.is_empty(),
        Some(prev) => !css_text.is_empty() && prev == css_text,
    };
    if unchanged {
        return;
    }
    let layout_changed = inline_layout_decls_changed(old_raw.as_deref(), decls);
    if let Some(elem) = ds.dom.get_mut(id).and_then(|n| n.as_element_mut()) {
        if css_text.is_empty() {
            elem.attrs
                .retain(|a| !a.name.local.eq_ignore_ascii_case("style"));
        } else if let Some(attr) = elem
            .attrs
            .iter_mut()
            .find(|a| a.name.local.eq_ignore_ascii_case("style"))
        {
            attr.value = css_text;
        } else {
            elem.attrs.push(Attribute {
                name: QualName::new("style"),
                value: css_text,
            });
        }
    }
    if let Some(root_doc) = root_document_id(&ds.dom, id)
        && (layout_changed || ds.attr_affects_layout(root_doc, "style"))
    {
        ds.layout_engine.mark_node_style_dirty(id);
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

fn inline_value_for_node(dom: &crate::dom::Dom, id: NodeId, property: &str) -> Option<String> {
    let style_attr = dom.get(id).and_then(|n| n.as_element()).and_then(|e| {
        e.attrs
            .iter()
            .find(|a| a.name.local.eq_ignore_ascii_case("style"))
            .map(|a| a.value.as_str())
    })?;
    let decls = DeclList::parse(style_attr);
    let val = decls.get_value(property);
    if val.is_empty() {
        None
    } else {
        Some(val.to_string())
    }
}

pub(super) fn selector_matches_target(
    dom_el: &DomElement<'_>,
    sel: &crate::css_selectors::Selector,
    pseudo: Option<&str>,
) -> bool {
    match pseudo {
        None => crate::css_selectors::matches_selector(dom_el, sel),
        Some(target) => crate::css_selectors::matches_pseudo_selector(dom_el, sel, target),
    }
}

fn stylesheet_value_for_node(
    dom: &Dom,
    doc_rules: &[CachedRule],
    adopted_rules: &[CachedRule],
    id: NodeId,
    property: &str,
    pseudo: Option<&str>,
) -> Option<String> {
    let dom_el = DomElement::new(dom, id)?;
    let mut best: Option<(u32, &str)> = None;
    for rule in doc_rules.iter().chain(adopted_rules.iter()) {
        let Some(val) = rule.declarations.get(property) else {
            continue;
        };
        let mut best_spec: Option<u32> = None;
        for sel in &rule.selectors {
            let s = crate::css_selectors::compute_specificity(sel);
            let spec = s.a * 10000 + s.b * 100 + s.c;
            // Rules are iterated in ascending source order, so an equal
            // specificity beats `best`, while a strictly lower specificity
            // (or a selector no stronger than an already-matched selector in
            // this rule) can never win.
            if best_spec.is_some_and(|bs| spec <= bs) || best.is_some_and(|(ps, _)| spec < ps) {
                continue;
            }
            if selector_matches_target(&dom_el, sel, pseudo) {
                best_spec = Some(spec);
            }
        }
        if let Some(spec) = best_spec {
            best = Some((spec, val.as_str()));
        }
    }
    best.map(|(_, v)| v.to_string())
}

fn finalize_computed_value(property: &str, raw: &str, ctx: &CalcContext) -> String {
    if property.starts_with("--") {
        return raw.trim().to_string();
    }
    let resolved = resolve_computed_value(raw, ctx);
    if is_color_property(property)
        && let Some(sys) = resolve_system_color(&resolved)
    {
        return sys.to_string();
    }
    resolved
}

pub(super) fn collect_doc_at_properties(ds: &DomState, root_doc: NodeId) -> Vec<AtPropertyDef> {
    let mut defs = Vec::new();
    if root_doc == NodeId::DOCUMENT {
        for css in &ds.stylesheets {
            extract_at_property_rules(css, &mut defs);
        }
    }
    for (_, _, css) in ds.dynamic_doc_style_elements(root_doc) {
        extract_at_property_rules(&css, &mut defs);
    }
    defs
}

pub(super) fn read_element_context(
    scope: &mut v8::PinScope,
    node_id: i32,
) -> Option<(NodeId, CalcContext, MediaEnv)> {
    if node_id < 0 {
        return None;
    }
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    let ds = op_state.try_borrow::<DomState>()?;
    let id = NodeId::from_raw(node_id as u32);
    ds.dom.get(id)?.as_element()?;
    let root_doc = root_document_id(&ds.dom, id).unwrap_or(NodeId::DOCUMENT);
    let ctx = build_calc_context(&op_state);
    let media_env = MediaEnv::from_op_state(&op_state);
    Some((root_doc, ctx, media_env))
}

fn pseudo_css_default(property: &str) -> String {
    match property {
        "display" => "inline".into(),
        "content" => "none".into(),
        _ => css_default(property),
    }
}

/// Compute the live resolved value of a single CSS property for `node_id`
/// (and optional pseudo-element):
/// - Element (`ComputedPseudo::None`): inline -> stylesheet + adopted rules ->
///   inherited ancestors (respecting `@property`/`CSS.registerProperty`
///   `inherits`) -> registered `initial-value` / `css_default`.
/// - Valid pseudo-element (`ComputedPseudo::Valid`): matching pseudo-element
///   stylesheet + adopted rules -> inherited from originating element &
///   ancestors -> registered `initial-value` / `pseudo_css_default`.
/// - Invalid pseudo-element (`ComputedPseudo::Invalid`): `""`.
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
    let default_for = |prop: &str| {
        if target_pseudo.is_some() {
            pseudo_css_default(prop)
        } else {
            css_default(prop)
        }
    };

    let is_custom = property.starts_with("--");
    let js_reg = if is_custom {
        lookup_registered_property(scope, &property)
    } else {
        None
    };

    let Some((root_doc, ctx, media_env)) = read_element_context(scope, node_id) else {
        if is_custom {
            return js_reg.and_then(|r| r.initial_value).unwrap_or_default();
        }
        return default_for(&property);
    };

    let (adopted_rules, adopted_at_props) =
        collect_adopted_rules_for_doc(scope, root_doc, &media_env);

    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    let Some(ds) = op_state.try_borrow_mut::<DomState>() else {
        return default_for(&property);
    };

    let (custom_inherits, custom_initial) = if is_custom {
        if let Some(reg) = js_reg {
            (reg.inherits, reg.initial_value)
        } else {
            let doc_defs = collect_doc_at_properties(ds, root_doc);
            doc_defs
                .into_iter()
                .chain(adopted_at_props)
                .rfind(|d| d.name == property)
                .map_or((true, None), |d| (d.inherits, d.initial_value))
        }
    } else {
        (false, None)
    };

    let should_inherit = if is_custom {
        custom_inherits
    } else {
        INHERITED_PROPS.contains(&property.as_str())
    };
    let resolve_val = |raw: &str| {
        if is_custom && raw.trim().eq_ignore_ascii_case("initial") {
            return custom_initial.clone().unwrap_or_default();
        }
        finalize_computed_value(&property, raw, &ctx)
    };

    let id = NodeId::from_raw(node_id as u32);
    ds.ensure_doc_rules(root_doc, &media_env);
    let doc_rules = ds
        .doc_rules_cache
        .get(&root_doc.to_raw())
        .map(|entry| entry.2.as_slice())
        .unwrap_or(&[]);

    if let Some(pseudo_name) = target_pseudo {
        if let Some(val) = stylesheet_value_for_node(
            &ds.dom,
            doc_rules,
            &adopted_rules,
            id,
            &property,
            Some(pseudo_name),
        ) {
            return resolve_val(&val);
        }
        if should_inherit {
            let mut cur = Some(id);
            while let Some(cur_id) = cur {
                if let Some(val) = inline_value_for_node(&ds.dom, cur_id, &property) {
                    return resolve_val(&val);
                }
                if let Some(val) = stylesheet_value_for_node(
                    &ds.dom,
                    doc_rules,
                    &adopted_rules,
                    cur_id,
                    &property,
                    None,
                ) {
                    return resolve_val(&val);
                }
                cur = ds.dom.get(cur_id).and_then(|n| n.parent);
            }
        }
        return if is_custom {
            custom_initial.unwrap_or_default()
        } else {
            pseudo_css_default(&property)
        };
    }

    if let Some(val) = inline_value_for_node(&ds.dom, id, &property) {
        return resolve_val(&val);
    }
    if let Some(val) =
        stylesheet_value_for_node(&ds.dom, doc_rules, &adopted_rules, id, &property, None)
    {
        return resolve_val(&val);
    }
    if should_inherit {
        let mut cur = id;
        while let Some(parent_id) = ds.dom.get(cur).and_then(|n| n.parent) {
            if let Some(val) = inline_value_for_node(&ds.dom, parent_id, &property) {
                return resolve_val(&val);
            }
            if let Some(val) = stylesheet_value_for_node(
                &ds.dom,
                doc_rules,
                &adopted_rules,
                parent_id,
                &property,
                None,
            ) {
                return resolve_val(&val);
            }
            cur = parent_id;
        }
    }
    if is_custom {
        custom_initial.unwrap_or_default()
    } else {
        css_default(&property)
    }
}
