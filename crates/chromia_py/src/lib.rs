//! Python bindings for Chromia (PyO3, `abi3-py38`).
//!
//! Exposes `Profile`, `Browser`, `Tab`, `TabInfo`, `Page`, `Frame`, `FrameInfo`,
//! and typed Chromia exceptions (`ChromiaError`, `NavigationTimeoutError`,
//! `EvaluateTimeoutError`, `WaitTimeoutError`, `ElementNotFoundError`,
//! `TabNotFoundError`, `FrameNotFoundError`, `StrictModeError`,
//! `StaleElementError`) under `chromia._native`. Every blocking/async engine
//! call releases the Python GIL via `py.detach(...)`.

mod browser;
mod browser_files;
mod browser_interact;
mod browser_network;
mod convert;
mod errors;
mod frame;
mod locator;
mod locator_pymethods;
mod page;
mod profile;
mod runtime;
mod tab;

use pyo3::prelude::*;

use crate::browser::Browser;
use crate::errors::register_exceptions;
use crate::frame::{Frame, FrameInfo};
use crate::page::Page;
use crate::profile::Profile;
use crate::tab::{Tab, TabInfo};

#[pymodule]
fn _native(py: Python<'_>, m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Profile>()?;
    m.add_class::<Browser>()?;
    m.add_class::<Tab>()?;
    m.add_class::<TabInfo>()?;
    m.add_class::<Page>()?;
    m.add_class::<Frame>()?;
    m.add_class::<FrameInfo>()?;
    register_exceptions(py, m)?;
    Ok(())
}
