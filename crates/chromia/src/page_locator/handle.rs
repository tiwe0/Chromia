//! ABA-proof and navigation-proof short-lived [`ElementHandle`] minting and
//! 4-invariant validation backed by private V8 slots (`v8::Private` + bounded
//! `v8::Map`, zero `v8::Global`, zero JS-visible globals).

use std::sync::atomic::{AtomicU64, Ordering};

use deno_core::v8;

use crate::dom::node::NodeId;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::with_dom;
use crate::js_runtime::webidl::dom::wrapper::{get_cached_wrapper, try_node_id};
use crate::page_frames::FrameTarget;
use crate::page_locator::resolve::{current_document, is_element_connected, safe_get_prop};
use crate::page_locator::{ElementHandle, LocatorError};

/// Constant `v8::Private` slot on `document` holding the monotonic document epoch.
const PRIV_DOC_EPOCH: &str = "chromia::doc_epoch";
/// Constant `v8::Private` slot on `document` pinning `documentElement` to
/// detect `replace_dom` / `reload_html` wrapper-cache resets cleanly.
const PRIV_DOC_EPOCH_ROOT: &str = "chromia::doc_epoch_root";
/// Constant `v8::Private` slot on `document` holding a bounded `v8::Map` of
/// `handle_id (BigInt) -> Element` preventing spurious V8 GC eviction of live
/// handle wrappers (automatically dropped when `doc_epoch` advances).
const PRIV_EL_HANDLE_TABLE: &str = "chromia::el_handle_table";
/// Constant `v8::Private` slot stamped directly on each handle-backed `Element`.
const PRIV_EL_HANDLE_ID: &str = "chromia::el_handle_id";
/// Constant `v8::Private` slot storing the element's mint-time tag name so raw
/// arena `free_list` recycling to another element type is caught immediately.
const PRIV_EL_HANDLE_TAG: &str = "chromia::el_handle_tag";
/// Maximum live handle wrappers retained per document before FIFO eviction.
const MAX_HANDLES_PER_DOC: usize = 256;

static NEXT_DOC_EPOCH: AtomicU64 = AtomicU64::new(1);
static NEXT_HANDLE_ID: AtomicU64 = AtomicU64::new(1);

fn read_private_u64(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Option<u64> {
    let val = get_private(scope, obj, key)?;
    if let Ok(bi) = v8::Local::<v8::BigInt>::try_from(val) {
        return Some(bi.u64_value().0);
    }
    val.number_value(scope)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| n as u64)
}

fn write_private_u64(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, key: &str, value: u64) {
    let bi = v8::BigInt::new_from_u64(scope, value);
    set_private(scope, obj, key, bi.into());
}

/// Return the current document's live epoch if already stamped AND still backed
/// by the same `DomWrapperCache` generation (detecting `reload_html` /
/// `replace_dom` / `reset_for_reuse`). Purges stale handle state if invalidated.
fn read_live_doc_epoch(scope: &mut v8::PinScope, doc: v8::Local<v8::Object>) -> Option<u64> {
    let epoch = read_private_u64(scope, doc, PRIV_DOC_EPOCH)?;
    if let Some(root_val) = get_private(scope, doc, PRIV_DOC_EPOCH_ROOT)
        && let Ok(cached_root) = v8::Local::<v8::Object>::try_from(root_val)
    {
        let root_still_cached = try_node_id(scope, cached_root.into())
            .and_then(|nid| get_cached_wrapper(scope, nid))
            .is_some_and(|live| live.strict_equals(cached_root.into()));
        if !root_still_cached {
            delete_private(scope, doc, PRIV_DOC_EPOCH);
            delete_private(scope, doc, PRIV_DOC_EPOCH_ROOT);
            delete_private(scope, doc, PRIV_EL_HANDLE_TABLE);
            return None;
        }
    }
    Some(epoch)
}

/// Read or mint the current document's monotonic epoch and ensure its bounded
/// private `v8::Map` handle table exists.
fn ensure_doc_epoch_and_table<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    doc: v8::Local<'s, v8::Object>,
) -> (u64, v8::Local<'s, v8::Map>) {
    if let Some(epoch) = read_live_doc_epoch(scope, doc)
        && let Some(tbl_val) = get_private(scope, doc, PRIV_EL_HANDLE_TABLE)
        && let Ok(tbl) = v8::Local::<v8::Map>::try_from(tbl_val)
    {
        return (epoch, tbl);
    }

    let epoch = NEXT_DOC_EPOCH.fetch_add(1, Ordering::Relaxed);
    write_private_u64(scope, doc, PRIV_DOC_EPOCH, epoch);
    if let Some(doc_el) = safe_get_prop(scope, doc, "documentElement")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        set_private(scope, doc, PRIV_DOC_EPOCH_ROOT, doc_el.into());
    } else {
        delete_private(scope, doc, PRIV_DOC_EPOCH_ROOT);
    }
    let tbl = v8::Map::new(scope);
    set_private(scope, doc, PRIV_EL_HANDLE_TABLE, tbl.into());
    (epoch, tbl)
}

/// Mint (or reuse for the exact same live element) an ABA-proof,
/// navigation-proof [`ElementHandle`] for `el`.
pub(crate) fn mint_element_handle(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    frame: Option<FrameTarget>,
) -> Result<ElementHandle, LocatorError> {
    if !is_element_connected(scope, el) {
        return Err(LocatorError::StaleElement(
            "cannot mint handle for detached element".to_string(),
        ));
    }
    let node_id = try_node_id(scope, el.into())
        .ok_or_else(|| LocatorError::Engine("element is missing native DOM node_id".to_string()))?;
    let doc = current_document(scope)?;
    let (doc_epoch, table) = ensure_doc_epoch_and_table(scope, doc);

    // Reuse an existing valid handle ID stamped on this exact live V8 object
    // so resolving the same element twice never invalidates earlier handles.
    if let Some(existing_id) = read_private_u64(scope, el, PRIV_EL_HANDLE_ID) {
        let key = v8::BigInt::new_from_u64(scope, existing_id);
        if table
            .get(scope, key.into())
            .is_some_and(|v| v.strict_equals(el.into()))
        {
            return Ok(ElementHandle {
                id: existing_id,
                node_id,
                doc_epoch,
                frame,
            });
        }
    }

    if table.size() >= MAX_HANDLES_PER_DOC {
        let entries = table.as_array(scope);
        if let Some(oldest_key) = entries.get_index(scope, 0) {
            if let Some(oldest_val) = entries.get_index(scope, 1)
                && let Ok(oldest_obj) = v8::Local::<v8::Object>::try_from(oldest_val)
            {
                delete_private(scope, oldest_obj, PRIV_EL_HANDLE_ID);
                delete_private(scope, oldest_obj, PRIV_EL_HANDLE_TAG);
            }
            let _ = table.delete(scope, oldest_key);
        }
    }

    let handle_id = NEXT_HANDLE_ID.fetch_add(1, Ordering::Relaxed);
    write_private_u64(scope, el, PRIV_EL_HANDLE_ID, handle_id);
    let mint_tag = with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(node_id))
            .and_then(|n| n.as_element())
            .map(|e| e.name.local.to_string())
    })
    .flatten()
    .unwrap_or_default();
    if let Some(tag_v8) = v8_str(scope, &mint_tag) {
        set_private(scope, el, PRIV_EL_HANDLE_TAG, tag_v8.into());
    }
    let key = v8::BigInt::new_from_u64(scope, handle_id);
    let _ = table.set(scope, key.into(), el.into());

    Ok(ElementHandle {
        id: handle_id,
        node_id,
        doc_epoch,
        frame,
    })
}

/// Validate all 4 invariants of `handle` and return its live V8 `Element`
/// object, or [`LocatorError::StaleElement`]:
/// 1. Current `document` epoch matches `handle.doc_epoch` (navigation/reload proof).
/// 2. Live element wrapper exists in `DomWrapperCache` for `handle.node_id`.
/// 3. Wrapper's `v8::Private` `chromia::el_handle_id == handle.id` and mint-time
///    tag match the live arena node (ABA proof).
/// 4. Element `isConnected == true` (detachment proof).
pub(crate) fn validate_element_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    handle: &ElementHandle,
) -> Result<v8::Local<'s, v8::Object>, LocatorError> {
    let doc = current_document(scope)?;
    let Some(live_epoch) = read_live_doc_epoch(scope, doc) else {
        return Err(LocatorError::StaleElement(
            "document navigated or reloaded since handle was created".to_string(),
        ));
    };
    if live_epoch != handle.doc_epoch {
        return Err(LocatorError::StaleElement(format!(
            "document epoch changed (expected {}, got {live_epoch})",
            handle.doc_epoch
        )));
    }

    let Some(wrapper) = get_cached_wrapper(scope, handle.node_id) else {
        return Err(LocatorError::StaleElement(format!(
            "no live element wrapper for node_id {}",
            handle.node_id
        )));
    };
    let stamped_id = read_private_u64(scope, wrapper, PRIV_EL_HANDLE_ID);
    if stamped_id != Some(handle.id) {
        return Err(LocatorError::StaleElement(format!(
            "element wrapper identity mismatch for node_id {} (ABA or replaced node)",
            handle.node_id
        )));
    }
    let mint_tag = get_private(scope, wrapper, PRIV_EL_HANDLE_TAG)
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let arena_tag_matches = with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(handle.node_id))
            .and_then(|n| n.as_element())
            .is_some_and(|e| e.name.local.eq_ignore_ascii_case(&mint_tag))
    })
    .unwrap_or(false);
    if !arena_tag_matches {
        return Err(LocatorError::StaleElement(format!(
            "arena node_id {} was replaced by a different element",
            handle.node_id
        )));
    }
    if !is_element_connected(scope, wrapper) {
        if let Some(tbl_val) = get_private(scope, doc, PRIV_EL_HANDLE_TABLE)
            && let Ok(tbl) = v8::Local::<v8::Map>::try_from(tbl_val)
        {
            let key = v8::BigInt::new_from_u64(scope, handle.id);
            let _ = tbl.delete(scope, key.into());
        }
        return Err(LocatorError::StaleElement(format!(
            "element node_id {} is detached from the document",
            handle.node_id
        )));
    }
    Ok(wrapper)
}
