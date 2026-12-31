//! N-API method registrations for native V8 `evaluateJson`, zero-eval batch
//! `extract`, and all 19 `locator*` / `handle*` methods on `NativeBrowser`,
//! `NativeTab`, `NativePage`, and `NativeFrame`.
//!
//! Keeps `browser.rs`, `tab.rs`, `page.rs`, and `frame.rs` strictly below the
//! 800-line ceiling by registering secondary `#[napi] impl` blocks merged by
//! `napi-rs` class `TypeId`.

use std::sync::Arc;

use napi::Result;
use napi_derive::napi;
use serde_json::Value;

use crate::browser::NativeBrowser;
use crate::convert::{ClickOpts, EvaluateOptions, HoverOpts, SelectOptionOpts, TypeOpts};
use crate::frame::NativeFrame;
use crate::locator_exec::{
    exec_evaluate_json, exec_extract, exec_handle_click, exec_handle_hover, exec_handle_inspect,
    exec_handle_is_valid, exec_handle_scroll_into_view, exec_locator_bounding_box,
    exec_locator_click, exec_locator_count, exec_locator_get_attribute, exec_locator_hover,
    exec_locator_inspect, exec_locator_is_visible, exec_locator_press, exec_locator_resolve_handle,
    exec_locator_scroll_into_view, exec_locator_select_option, exec_locator_text,
    exec_locator_type, exec_locator_wait_for,
};
use crate::locator_types::{LocatorPressOpts, LocatorWaitOpts};
use crate::page::NativePage;
use crate::tab::NativeTab;

macro_rules! impl_napi_locator_surface {
    ($ty:ty, |$self:ident| ($session:expr, $tab:expr, $frame:expr)) => {
        #[napi]
        impl $ty {
            /// Evaluate JS natively in V8 C++ (`v8::json::stringify`) and return the JSON value.
            #[napi]
            pub async fn evaluate_json(
                &$self,
                js: String,
                options: Option<EvaluateOptions>,
            ) -> Result<Value> {
                exec_evaluate_json($session, $tab, $frame, js, options).await
            }

            /// Execute a native, zero-eval batch structured DOM extraction.
            #[napi]
            pub async fn extract(&$self, spec: Value) -> Result<Value> {
                exec_extract($session, $tab, $frame, spec).await
            }

            /// Count elements matching `query`.
            #[napi]
            pub async fn locator_count(&$self, query: Value) -> Result<u32> {
                exec_locator_count($session, $tab, $frame, query).await
            }

            /// Inspect full DOM, CSSOM, form-control, and layout metadata for `query`.
            #[napi]
            pub async fn locator_inspect(&$self, query: Value) -> Result<Value> {
                exec_locator_inspect($session, $tab, $frame, query).await
            }

            /// Read clean visible text of the element matching `query`.
            #[napi]
            pub async fn locator_text(&$self, query: Value) -> Result<String> {
                exec_locator_text($session, $tab, $frame, query).await
            }

            /// Read HTML attribute `name` on the element matching `query`.
            #[napi]
            pub async fn locator_get_attribute(
                &$self,
                query: Value,
                name: String,
            ) -> Result<Option<String>> {
                exec_locator_get_attribute($session, $tab, $frame, query, name).await
            }

            /// Read viewport-space bounding box of the element matching `query`.
            #[napi]
            pub async fn locator_bounding_box(&$self, query: Value) -> Result<Option<Value>> {
                exec_locator_bounding_box($session, $tab, $frame, query).await
            }

            /// Return whether the element matching `query` is connected and visible.
            #[napi]
            pub async fn locator_is_visible(&$self, query: Value) -> Result<bool> {
                exec_locator_is_visible($session, $tab, $frame, query).await
            }

            /// Scroll the element matching `query` into the viewport if off-screen.
            #[napi]
            pub async fn locator_scroll_into_view(&$self, query: Value) -> Result<Value> {
                exec_locator_scroll_into_view($session, $tab, $frame, query).await
            }

            /// Click the element matching `query` via the native Σ-Λ driver.
            #[napi]
            pub async fn locator_click(
                &$self,
                query: Value,
                options: Option<ClickOpts>,
            ) -> Result<Value> {
                exec_locator_click($session, $tab, $frame, query, options).await
            }

            /// Hover over the element matching `query` via the native Σ-Λ driver.
            #[napi]
            pub async fn locator_hover(
                &$self,
                query: Value,
                options: Option<HoverOpts>,
            ) -> Result<Value> {
                exec_locator_hover($session, $tab, $frame, query, options).await
            }

            /// Type text into the editable element matching `query`.
            #[napi]
            pub async fn locator_type(
                &$self,
                query: Value,
                text: String,
                options: Option<TypeOpts>,
            ) -> Result<Value> {
                exec_locator_type($session, $tab, $frame, query, text, options).await
            }

            /// Press a key or shortcut chord targeting the element matching `query`.
            #[napi]
            pub async fn locator_press(
                &$self,
                query: Value,
                key: String,
                options: Option<LocatorPressOpts>,
            ) -> Result<Value> {
                exec_locator_press($session, $tab, $frame, query, key, options).await
            }

            /// Select `<option>`(s) inside the `<select>` matching `query`.
            #[napi]
            pub async fn locator_select_option(
                &$self,
                query: Value,
                options: SelectOptionOpts,
            ) -> Result<Value> {
                exec_locator_select_option($session, $tab, $frame, query, options).await
            }

            /// Wait until `query` reaches `options.state`.
            #[napi]
            pub async fn locator_wait_for(
                &$self,
                query: Value,
                options: Option<LocatorWaitOpts>,
            ) -> Result<Value> {
                exec_locator_wait_for($session, $tab, $frame, query, options).await
            }

            /// Resolve `query` to a short-lived ABA-proof `ElementHandle`.
            #[napi]
            pub async fn locator_resolve_handle(&$self, query: Value) -> Result<Value> {
                exec_locator_resolve_handle($session, $tab, $frame, query).await
            }

            /// Return whether `handle` still satisfies all liveness invariants.
            #[napi]
            pub async fn handle_is_valid(&$self, handle: Value) -> Result<bool> {
                exec_handle_is_valid($session, $tab, $frame, handle).await
            }

            /// Inspect full DOM/CSSOM/layout metadata of a live `ElementHandle`.
            #[napi]
            pub async fn handle_inspect(&$self, handle: Value) -> Result<Value> {
                exec_handle_inspect($session, $tab, $frame, handle).await
            }

            /// Scroll a live `ElementHandle` into the viewport if off-screen.
            #[napi]
            pub async fn handle_scroll_into_view(&$self, handle: Value) -> Result<Value> {
                exec_handle_scroll_into_view($session, $tab, $frame, handle).await
            }

            /// Click a validated live `ElementHandle` via the native Σ-Λ driver.
            #[napi]
            pub async fn handle_click(
                &$self,
                handle: Value,
                options: Option<ClickOpts>,
            ) -> Result<Value> {
                exec_handle_click($session, $tab, $frame, handle, options).await
            }

            /// Hover over a validated live `ElementHandle` via the native Σ-Λ driver.
            #[napi]
            pub async fn handle_hover(
                &$self,
                handle: Value,
                options: Option<HoverOpts>,
            ) -> Result<Value> {
                exec_handle_hover($session, $tab, $frame, handle, options).await
            }
        }
    };
}

impl_napi_locator_surface!(NativeBrowser, |self| (
    Arc::clone(&self.session),
    None,
    None
));
impl_napi_locator_surface!(NativeTab, |self| (
    Arc::clone(&self.session),
    Some(self.tab_id.clone()),
    None
));
impl_napi_locator_surface!(NativePage, |self| (
    Arc::clone(&self.session),
    Some(self.tab_id.clone()),
    None
));
impl_napi_locator_surface!(NativeFrame, |self| (
    Arc::clone(&self.session),
    self.tab_id.clone(),
    Some(self.target.clone())
));
