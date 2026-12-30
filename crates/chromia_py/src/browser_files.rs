//! Wave III file upload (`set_input_files`) and download stream capture
//! (`downloads`, `wait_for_download`) runners for Python `Browser`, `Tab`, and
//! `Page`.
//!
//! All blocking disk reads (`InputFilePayload::from_path`), V8 file injection,
//! and async download waits execute strictly inside `py.detach(...)` with
//! pure-Rust error returns so `PyErr` construction only occurs after the GIL
//! is re-acquired.

use std::sync::Arc;

use chromia::host::{
    DownloadQuery, HostError, SetInputFilesOptions, SetInputFilesResult, WaitForDownloadOptions,
};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;

use crate::convert::{
    parse_input_files, parse_timeout_ms, parse_url_pattern, resolve_input_files, serialize_to_py,
};
use crate::errors::host_err_to_py;
use crate::runtime::{BrowserSession, tokio_rt};

/// Pure-Rust error returned from `py.detach(...)` during `set_input_files`
/// so `PyErr` construction strictly happens after the GIL is re-acquired.
pub(crate) enum SetFilesDetachError {
    InvalidInput(String),
    Host(HostError),
}

impl SetFilesDetachError {
    pub(crate) fn into_py_err(self) -> PyErr {
        match self {
            Self::InvalidInput(msg) => PyValueError::new_err(msg),
            Self::Host(err) => host_err_to_py(err),
        }
    }
}

/// Active-tab `set_input_files` runner for [`crate::browser::Browser`].
pub(crate) fn exec_active_set_input_files(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    selector: &str,
    files: &Bound<'_, PyAny>,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let _ = parse_timeout_ms(timeout_ms, "set_input_files")?;
    let specs = parse_input_files(files)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let selector = selector.to_string();
    let res: SetInputFilesResult = py
        .detach(move || {
            let payloads = resolve_input_files(specs).map_err(SetFilesDetachError::InvalidInput)?;
            let opts = SetInputFilesOptions {
                selector,
                files: payloads,
                timeout_ms,
            };
            rt.block_on(handle.set_input_files(opts))
                .map_err(SetFilesDetachError::Host)
        })
        .map_err(SetFilesDetachError::into_py_err)?;
    serialize_to_py(py, &res)
}

/// Tab-targeted `set_input_files` runner shared by [`crate::tab::Tab`] and
/// [`crate::page::Page`].
pub(crate) fn exec_tab_set_input_files(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: &str,
    selector: &str,
    files: &Bound<'_, PyAny>,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let _ = parse_timeout_ms(timeout_ms, "set_input_files")?;
    let specs = parse_input_files(files)?;
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let tid = tab_id.to_string();
    let selector = selector.to_string();
    let res: SetInputFilesResult = py
        .detach(move || {
            let payloads = resolve_input_files(specs).map_err(SetFilesDetachError::InvalidInput)?;
            let opts = SetInputFilesOptions {
                selector,
                files: payloads,
                timeout_ms,
            };
            rt.block_on(handle.tab_set_input_files(&tid, opts))
                .map_err(SetFilesDetachError::Host)
        })
        .map_err(SetFilesDetachError::into_py_err)?;
    serialize_to_py(py, &res)
}

/// Query (and optionally drain) captured downloads for a browser instance.
pub(crate) fn exec_downloads(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: Option<String>,
    since_seq: Option<u64>,
    filename_pattern: Option<&Bound<'_, PyAny>>,
    drain: bool,
    limit: Option<usize>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let parsed_name = match filename_pattern {
        Some(obj) => Some(parse_url_pattern(obj)?),
        None => None,
    };
    let query = DownloadQuery {
        tab_id,
        since_seq,
        filename_pattern: parsed_name,
        drain,
        limit,
    };
    let handle = Arc::clone(&session.handle);
    let items = py
        .detach(move || handle.get_downloads(&query))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &items)
}

/// Await the next captured download matching the given filter options.
pub(crate) fn exec_wait_for_download(
    py: Python<'_>,
    session: &Arc<BrowserSession>,
    tab_id: Option<String>,
    since_seq: Option<u64>,
    filename_pattern: Option<&Bound<'_, PyAny>>,
    url_pattern: Option<&Bound<'_, PyAny>>,
    timeout_ms: Option<u64>,
) -> PyResult<Py<PyAny>> {
    session.ensure_open()?;
    let _ = parse_timeout_ms(timeout_ms, "wait_for_download")?;
    let parsed_name = match filename_pattern {
        Some(obj) => Some(parse_url_pattern(obj)?),
        None => None,
    };
    let parsed_url = match url_pattern {
        Some(obj) => Some(parse_url_pattern(obj)?),
        None => None,
    };
    let opts = WaitForDownloadOptions {
        tab_id,
        since_seq,
        filename_pattern: parsed_name,
        url_pattern: parsed_url,
        timeout_ms,
    };
    let rt = tokio_rt()?;
    let handle = Arc::clone(&session.handle);
    let dl = py
        .detach(move || rt.block_on(handle.wait_for_download(opts)))
        .map_err(host_err_to_py)?;
    serialize_to_py(py, &dl)
}
