//! Wave 8 Slice A: Native V8 HTML Elements (`HTMLHtmlElement`..`HTMLTableCellElement`,
//! excluding form controls in `forms/` and Wave 3B's `HTMLTemplateElement`/
//! `HTMLIFrameElement`), native `HTMLCanvasElement`, and named constructors
//! `Image` and `Audio`.

mod hyperlink_image;
mod media;
mod script_link_dialog;
mod simple;
mod table_rows;
mod tables;
mod video_audio;

use crate::js_runtime::webidl::canvas;
use deno_core::v8;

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
