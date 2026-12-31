//! Active-tab and tab-scoped (`tab_*`) native `evaluate_json`, `extract`,
//! `locator_*`, and `handle_*` delegation methods on [`InstanceHandle`] and
//! [`InstanceManager`], keeping `handle.rs` and `manager/mod.rs` strictly
//! below 800 lines.

use std::time::Duration;

use crate::host::HostError;
use crate::host::manager::{InstanceHandle, InstanceManager};
use crate::page_extract::{ExtractResult, ExtractSpec};
use crate::page_frames::FrameTarget;
use crate::page_interact::{
    ClickResult, HoverResult, PressResult, SelectOptionResult, TypeResult, WaitForResult,
};
use crate::page_locator::{
    BoundingBox, ElementHandle, ElementInfo, LocatorClickOptions, LocatorHoverOptions,
    LocatorPressOptions, LocatorQuery, LocatorSelectOptions, LocatorTypeOptions,
    LocatorWaitOptions, ScrollIntoViewResult,
};

macro_rules! delegate_instance_active_and_tab {
    ($(
        $(#[$doc:meta])*
        $name:ident / $tab_name:ident ( $($arg:ident : $ty:ty),* ) -> $ret:ty
    );* $(;)?) => {
        impl InstanceHandle {
            $(
                $(#[$doc])*
                pub async fn $name(&self, $($arg: $ty),*) -> Result<$ret, HostError> {
                    let tab = self.active_tab().ok_or(HostError::NoPage)?;
                    tab.$name($($arg),*).await
                }

                $(#[$doc])*
                pub async fn $tab_name(
                    &self,
                    tab_id: &str,
                    $($arg: $ty),*
                ) -> Result<$ret, HostError> {
                    self.require_tab(tab_id)?.$name($($arg),*).await
                }
            )*
        }

        impl InstanceManager {
            $(
                $(#[$doc])*
                pub async fn $name(
                    &self,
                    instance_id: &str,
                    $($arg: $ty),*
                ) -> Result<$ret, HostError> {
                    self.require_instance(instance_id)?.$name($($arg),*).await
                }

                $(#[$doc])*
                pub async fn $tab_name(
                    &self,
                    instance_id: &str,
                    tab_id: &str,
                    $($arg: $ty),*
                ) -> Result<$ret, HostError> {
                    self.require_instance(instance_id)?
                        .$tab_name(tab_id, $($arg),*)
                        .await
                }
            )*
        }
    };
}

delegate_instance_active_and_tab! {
    /// Evaluate JS and serialize the result natively in V8 C++ (`v8::json::stringify`).
    evaluate_json / tab_evaluate_json(js: &str) -> serde_json::Value;

    /// Evaluate JS with Promise awaiting and timeout, serializing natively via `v8::json::stringify`.
    evaluate_json_with_options / tab_evaluate_json_with_options(
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>
    ) -> serde_json::Value;

    /// Evaluate JS inside a targeted iframe, serializing natively via `v8::json::stringify`.
    evaluate_json_in_frame / tab_evaluate_json_in_frame(
        target: FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>
    ) -> serde_json::Value;

    /// Execute a native, zero-eval batch structured DOM extraction.
    extract / tab_extract(spec: ExtractSpec) -> ExtractResult;

    /// Count elements matching `query`.
    locator_count / tab_locator_count(query: LocatorQuery) -> usize;

    /// Inspect full DOM, CSSOM, form-control, and layout metadata for `query`.
    locator_inspect / tab_locator_inspect(query: LocatorQuery) -> ElementInfo;

    /// Read clean visible text of the element matching `query`.
    locator_text / tab_locator_text(query: LocatorQuery) -> String;

    /// Read HTML attribute `name` on the element matching `query`.
    locator_get_attribute / tab_locator_get_attribute(
        query: LocatorQuery,
        name: &str
    ) -> Option<String>;

    /// Read the viewport-space bounding box of the element matching `query`.
    locator_bounding_box / tab_locator_bounding_box(query: LocatorQuery) -> Option<BoundingBox>;

    /// Return whether the element matching `query` is connected and visible.
    locator_is_visible / tab_locator_is_visible(query: LocatorQuery) -> bool;

    /// Scroll the element matching `query` into the viewport if off-screen.
    locator_scroll_into_view / tab_locator_scroll_into_view(
        query: LocatorQuery
    ) -> ScrollIntoViewResult;

    /// Click the element matching `query` via the native Σ-Λ driver.
    locator_click / tab_locator_click(
        query: LocatorQuery,
        opts: LocatorClickOptions
    ) -> ClickResult;

    /// Hover over the element matching `query` via the native Σ-Λ driver.
    locator_hover / tab_locator_hover(
        query: LocatorQuery,
        opts: LocatorHoverOptions
    ) -> HoverResult;

    /// Type text into the editable element matching `query`.
    locator_type / tab_locator_type(
        query: LocatorQuery,
        opts: LocatorTypeOptions
    ) -> TypeResult;

    /// Press a key or shortcut chord targeting the element matching `query`.
    locator_press / tab_locator_press(
        query: LocatorQuery,
        opts: LocatorPressOptions
    ) -> PressResult;

    /// Select `<option>`(s) inside the `<select>` matching `query`.
    locator_select_option / tab_locator_select_option(
        query: LocatorQuery,
        opts: LocatorSelectOptions
    ) -> SelectOptionResult;

    /// Wait until `query` reaches `opts.state`.
    locator_wait_for / tab_locator_wait_for(
        query: LocatorQuery,
        opts: LocatorWaitOptions
    ) -> WaitForResult;

    /// Resolve `query` to a short-lived ABA-proof [`ElementHandle`].
    locator_resolve_handle / tab_locator_resolve_handle(query: LocatorQuery) -> ElementHandle;

    /// Return whether `handle` still satisfies all liveness invariants.
    handle_is_valid / tab_handle_is_valid(handle: ElementHandle) -> bool;

    /// Inspect full metadata of a live [`ElementHandle`].
    handle_inspect / tab_handle_inspect(handle: ElementHandle) -> ElementInfo;

    /// Scroll a live [`ElementHandle`] into the viewport if off-screen.
    handle_scroll_into_view / tab_handle_scroll_into_view(
        handle: ElementHandle
    ) -> ScrollIntoViewResult;

    /// Click a validated live [`ElementHandle`] via the native Σ-Λ driver.
    handle_click / tab_handle_click(
        handle: ElementHandle,
        opts: LocatorClickOptions
    ) -> ClickResult;

    /// Hover over a validated live [`ElementHandle`] via the native Σ-Λ driver.
    handle_hover / tab_handle_hover(
        handle: ElementHandle,
        opts: LocatorHoverOptions
    ) -> HoverResult;
}
