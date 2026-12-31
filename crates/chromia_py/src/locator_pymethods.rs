//! Declarative macro attaching native `evaluate_json`, `extract`, `locator_*`,
//! and `handle_*` PyO3 methods onto any `#[pyclass]` implementing
//! `fn locator_ctx(&self) -> crate::locator::LocatorCtx<'_>`.

/// Expand a single `#[pymethods]` block containing all class-specific methods
/// plus the 21 shared native `evaluate_json`, `extract`, `locator_*`, and
/// `handle_*` methods (avoiding PyO3 `multiple-pymethods` and duplication across
/// `Browser`, `Tab`, `Page`, and `Frame`).
macro_rules! impl_pymethods_with_locator {
    ($ty:ident { $($body:tt)* }) => {
        #[pyo3::pymethods]
        impl $ty {
            $($body)*

            /// Evaluate JavaScript natively via V8 `v8::json::stringify`.
            #[pyo3(signature = (js, *, await_promise=false, timeout_ms=None))]
            fn evaluate_json(
                &self,
                py: pyo3::Python<'_>,
                js: &str,
                await_promise: bool,
                timeout_ms: Option<u64>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_evaluate_json(
                    py,
                    self.locator_ctx(),
                    js,
                    await_promise,
                    timeout_ms,
                )
            }

            /// Execute a native zero-eval batch DOM extraction.
            fn extract(
                &self,
                py: pyo3::Python<'_>,
                spec: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_extract(py, self.locator_ctx(), spec)
            }

            /// Count elements matching a locator query.
            fn locator_count(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<usize> {
                crate::locator::exec_locator_count(py, self.locator_ctx(), query)
            }

            /// Inspect full DOM, CSSOM, form-control, and layout metadata.
            fn locator_inspect(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_locator_inspect(py, self.locator_ctx(), query)
            }

            /// Read visible text of the element matching `query`.
            fn locator_text(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<String> {
                crate::locator::exec_locator_text(py, self.locator_ctx(), query)
            }

            /// Read HTML attribute `name` on the element matching `query`.
            fn locator_get_attribute(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
                name: &str,
            ) -> pyo3::PyResult<Option<String>> {
                crate::locator::exec_locator_get_attribute(py, self.locator_ctx(), query, name)
            }

            /// Read viewport-space bounding box of the element matching `query`.
            fn locator_bounding_box(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_locator_bounding_box(py, self.locator_ctx(), query)
            }

            /// Return whether the element matching `query` is connected and visible.
            fn locator_is_visible(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<bool> {
                crate::locator::exec_locator_is_visible(py, self.locator_ctx(), query)
            }

            /// Scroll the element matching `query` into the viewport if off-screen.
            fn locator_scroll_into_view(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_locator_scroll_into_view(py, self.locator_ctx(), query)
            }

            /// Click the element matching `query` via the native Σ-Λ driver.
            #[pyo3(signature = (query, opts=None))]
            fn locator_click(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
                opts: Option<&pyo3::Bound<'_, pyo3::PyAny>>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_locator_click(py, self.locator_ctx(), query, opts)
            }

            /// Hover over the element matching `query` via the native Σ-Λ driver.
            #[pyo3(signature = (query, opts=None))]
            fn locator_hover(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
                opts: Option<&pyo3::Bound<'_, pyo3::PyAny>>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_locator_hover(py, self.locator_ctx(), query, opts)
            }

            /// Type text into the editable element matching `query`.
            fn locator_type(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
                opts: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_locator_type(py, self.locator_ctx(), query, opts)
            }

            /// Press a key or shortcut chord targeting the element matching `query`.
            fn locator_press(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
                opts: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_locator_press(py, self.locator_ctx(), query, opts)
            }

            /// Select `<option>`(s) inside the `<select>` matching `query`.
            fn locator_select_option(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
                opts: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_locator_select_option(py, self.locator_ctx(), query, opts)
            }

            /// Wait until `query` reaches the requested lifecycle/visibility state.
            #[pyo3(signature = (query, opts=None))]
            fn locator_wait_for(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
                opts: Option<&pyo3::Bound<'_, pyo3::PyAny>>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_locator_wait_for(py, self.locator_ctx(), query, opts)
            }

            /// Resolve `query` to a short-lived ABA-proof `ElementHandle` dict.
            fn locator_resolve_handle(
                &self,
                py: pyo3::Python<'_>,
                query: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_locator_resolve_handle(py, self.locator_ctx(), query)
            }

            /// Return whether an `ElementHandle` dict is still live and valid.
            fn handle_is_valid(
                &self,
                py: pyo3::Python<'_>,
                handle: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<bool> {
                crate::locator::exec_handle_is_valid(py, self.locator_ctx(), handle)
            }

            /// Inspect full DOM/CSSOM/layout metadata of a live `ElementHandle`.
            fn handle_inspect(
                &self,
                py: pyo3::Python<'_>,
                handle: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_handle_inspect(py, self.locator_ctx(), handle)
            }

            /// Scroll a live `ElementHandle` into the viewport if off-screen.
            fn handle_scroll_into_view(
                &self,
                py: pyo3::Python<'_>,
                handle: &pyo3::Bound<'_, pyo3::PyAny>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_handle_scroll_into_view(py, self.locator_ctx(), handle)
            }

            /// Click a validated live `ElementHandle` via the native Σ-Λ driver.
            #[pyo3(signature = (handle, opts=None))]
            fn handle_click(
                &self,
                py: pyo3::Python<'_>,
                handle: &pyo3::Bound<'_, pyo3::PyAny>,
                opts: Option<&pyo3::Bound<'_, pyo3::PyAny>>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_handle_click(py, self.locator_ctx(), handle, opts)
            }

            /// Hover over a validated live `ElementHandle` via the native Σ-Λ driver.
            #[pyo3(signature = (handle, opts=None))]
            fn handle_hover(
                &self,
                py: pyo3::Python<'_>,
                handle: &pyo3::Bound<'_, pyo3::PyAny>,
                opts: Option<&pyo3::Bound<'_, pyo3::PyAny>>,
            ) -> pyo3::PyResult<pyo3::Py<pyo3::PyAny>> {
                crate::locator::exec_handle_hover(py, self.locator_ctx(), handle, opts)
            }
        }
    };
}

pub(crate) use impl_pymethods_with_locator;
