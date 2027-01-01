//! Fast Blink computed-style property enumeration (`length`, indexed lookup,
//! and `[Symbol.iterator]`) for `window.getComputedStyle(el)`.
//!
//! Built-in Blink properties (`0..456`) resolve in O(1) directly against
//! [`super::blink_props`], while active and registered `--*` custom properties
//! are appended in sorted order.

use super::adopted::collect_adopted_sheets_for_doc;
use super::blink_props::{
    BLINK_COMPUTED_COUNT, BLINK_STANDARD_PROPS, BLINK_WEBKIT_PROPS, blink_computed_prop_at,
};
use super::css_namespace::{list_registered_property_names, lookup_registered_property};
use super::style_engine::{ComputedPseudo, DeclList, read_element_context};
use crate::dom::NodeId;
use crate::js_runtime::state::DomState;
use deno_core::{JsRuntime, v8};
use std::collections::BTreeSet;

fn element_exists(scope: &mut v8::PinScope, node_id: i32) -> bool {
    if node_id < 0 {
        return false;
    }
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    op_state.try_borrow::<DomState>().is_some_and(|ds| {
        ds.dom
            .get(NodeId::from_raw(node_id as u32))
            .and_then(|n| n.as_element())
            .is_some()
    })
}

fn collect_active_custom_props(
    scope: &mut v8::PinScope,
    node_id: i32,
    pseudo: &ComputedPseudo,
) -> Option<Vec<String>> {
    let target_pseudo = match pseudo {
        ComputedPseudo::Invalid => return None,
        ComputedPseudo::None => None,
        ComputedPseudo::Valid(name) => Some(name.as_str()),
    };
    let (root_doc, _connected, _ctx, media_env) = read_element_context(scope, node_id)?;
    let adopted = collect_adopted_sheets_for_doc(scope, root_doc, &media_env);
    let reg_names = list_registered_property_names(scope);

    let mut custom = BTreeSet::new();
    for name in reg_names {
        if let Some(def) = lookup_registered_property(scope, &name)
            && def.initial_value.is_some()
        {
            custom.insert(name);
        }
    }

    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    let ds = op_state.try_borrow_mut::<DomState>()?;

    let id = NodeId::from_raw(node_id as u32);
    if let Some((cssom_idx, at_props)) =
        ds.ensure_cssom_index_with_adopted(root_doc, &media_env, &adopted.sheets, adopted.sig)
    {
        for def in at_props.iter() {
            if def.initial_value.is_some() {
                custom.insert(def.name.to_string());
            }
        }
        cssom_idx.collect_matching_custom_props(&ds.dom, id, target_pseudo, &mut custom);
    }

    if target_pseudo.is_none()
        && let Some(el) = ds.dom.get(id).and_then(|n| n.as_element())
        && let Some(style) = el
            .attrs
            .iter()
            .find(|a| a.name.local.eq_ignore_ascii_case("style"))
    {
        for d in DeclList::parse(&style.value).decls {
            if d.name.starts_with("--") {
                custom.insert(d.name);
            }
        }
    }

    Some(custom.into_iter().collect())
}

/// Return `getComputedStyle(el).length` (456 Blink properties + active/registered
/// `--*` custom properties, or `0` for invalid pseudo-elements / non-elements).
pub(super) fn computed_style_length(
    scope: &mut v8::PinScope,
    node_id: i32,
    pseudo: &ComputedPseudo,
) -> usize {
    match collect_active_custom_props(scope, node_id, pseudo) {
        Some(custom) => BLINK_COMPUTED_COUNT + custom.len(),
        None => 0,
    }
}

/// O(1) indexed property name lookup for Blink's 456 built-in computed
/// properties, falling back to active custom `--*` properties for trailing
/// indices.
pub(super) fn computed_style_name_at(
    scope: &mut v8::PinScope,
    node_id: i32,
    pseudo: &ComputedPseudo,
    index: usize,
) -> Option<String> {
    if matches!(pseudo, ComputedPseudo::Invalid) {
        return None;
    }
    if index < BLINK_COMPUTED_COUNT {
        if !element_exists(scope, node_id) {
            return None;
        }
        return blink_computed_prop_at(index).map(str::to_string);
    }
    let custom = collect_active_custom_props(scope, node_id, pseudo)?;
    custom.into_iter().nth(index - BLINK_COMPUTED_COUNT)
}

/// Full ordered property name list for `getComputedStyle(el)` iteration
/// (`[...cs]`, `Array.from(cs)`).
pub(super) fn computed_style_names(
    scope: &mut v8::PinScope,
    node_id: i32,
    pseudo: &ComputedPseudo,
) -> Vec<String> {
    let Some(custom) = collect_active_custom_props(scope, node_id, pseudo) else {
        return Vec::new();
    };
    let mut names = Vec::with_capacity(BLINK_COMPUTED_COUNT + custom.len());
    names.extend(BLINK_STANDARD_PROPS.iter().map(|s| (*s).to_string()));
    names.extend(BLINK_WEBKIT_PROPS.iter().map(|s| (*s).to_string()));
    names.extend(custom);
    names
}
