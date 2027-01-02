//! Wave 8 Slice A: Native V8 HTML Elements (`HTMLHtmlElement`..`HTMLTableCellElement`,
//! excluding form controls in `forms/` and Wave 3B's `HTMLTemplateElement`/
//! `HTMLIFrameElement`), native `HTMLCanvasElement`, and named constructors
//! `Image` and `Audio`.

mod hyperlink_image;
mod image_load;
mod image_size;
mod media;
mod script_link_dialog;
mod simple;
mod table_rows;
mod tables;
mod video_audio;

use super::arena_ops::{HTML_NS, child_node_ids, has_attr, with_dom};
use crate::dom::NodeId;
use crate::js_runtime::webidl::canvas;
use deno_core::v8;

pub(crate) fn notify_media_src_changed(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
) {
    media::notify_media_src_changed(scope, el, node_id);
    image_load::notify_image_src_changed(scope, el, node_id);
}
pub(crate) use script_link_dialog::{
    clear_script_force_async, is_script_async, mark_script_force_async,
};

/// Mark any cloned HTML `<script>` elements in `root_id`'s subtree that lack an
/// `async` content attribute as `"force async"` per WHATWG HTML §4.12.1.1.
pub(crate) fn mark_cloned_scripts_force_async(scope: &mut v8::PinScope, root_id: u32) {
    let ids = with_dom(scope, |dom| {
        let mut out = Vec::new();
        let mut stack = vec![root_id];
        while let Some(cur) = stack.pop() {
            if let Some(el) = dom.get(NodeId::from_raw(cur)).and_then(|n| n.as_element())
                && matches!(el.name.ns.as_deref(), None | Some(HTML_NS))
                && el.name.local.eq_ignore_ascii_case("script")
                && !has_attr(dom, cur, "async")
            {
                out.push(cur);
            }
            for cid in child_node_ids(dom, cur) {
                stack.push(cid);
            }
        }
        out
    })
    .unwrap_or_default();
    for id in ids {
        mark_script_force_async(scope, id);
    }
}

/// Install all Wave 8 Slice A native HTML element interfaces and named
/// constructors (`Image`, `Audio`) in strict WebIDL inheritance order.
pub(crate) fn install(scope: &mut v8::PinScope) {
    simple::install(scope);
    hyperlink_image::install(scope);
    canvas::install_html_canvas_element(scope);
    media::install(scope);
    video_audio::install(scope);
    script_link_dialog::install(scope);
    tables::install(scope);
    table_rows::install(scope);
}

/// Clear transient per-document media playback, rVFC, and dialog state on warm reuse.
pub(crate) fn reset_for_reuse(scope: &mut v8::PinScope) {
    media::reset_for_reuse(scope);
    script_link_dialog::reset_for_reuse(scope);
}
