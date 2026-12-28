//! Python bindings for browser_oxide (PyO3).
//!
//! Idiomatic Python surface over [`browser_oxide_host`]: `Browser`, `Page`,
//! `Profile`. The engine is `!Send` (per-thread V8); `browser_oxide_host` runs
//! it on a dedicated thread, so the `Browser`/`Page` objects are ordinary
//! GIL-friendly Python objects and the GIL is released during navigation.

use std::sync::Arc;

use browser_oxide::host::{stealth::presets, EngineHandle, PageSnapshot, StealthProfile};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;

fn to_pyerr<E: std::fmt::Display>(e: E) -> PyErr {
    PyRuntimeError::new_err(e.to_string())
}

/// A browser identity (TLS + headers + navigator + GPU + fingerprint seeds).
#[pyclass(module = "browser_oxide._native", from_py_object)]
#[derive(Clone)]
struct Profile {
    inner: StealthProfile,
}

#[pymethods]
impl Profile {
    /// Chrome 160 on macOS (the default).
    #[staticmethod]
    fn chrome() -> Self {
        Self {
            inner: presets::chrome_160_macos(),
        }
    }
    /// Chrome 160 on macOS.
    #[staticmethod]
    fn chrome_160_macos() -> Self {
        Self {
            inner: presets::chrome_160_macos(),
        }
    }
    /// Chrome 160 on Windows.
    #[staticmethod]
    fn chrome_160_windows() -> Self {
        Self {
            inner: presets::chrome_160_windows(),
        }
    }
    /// Chrome 160 on Linux.
    #[staticmethod]
    fn chrome_160_linux() -> Self {
        Self {
            inner: presets::chrome_160_linux(),
        }
    }
    /// Chrome 160 with Russian locale.
    #[staticmethod]
    fn chrome_160_ru() -> Self {
        Self {
            inner: presets::chrome_160_ru(),
        }
    }
    /// Chrome 160 with Chinese locale.
    #[staticmethod]
    fn chrome_160_cn() -> Self {
        Self {
            inner: presets::chrome_160_cn(),
        }
    }
    /// Chrome 160 with German locale.
    #[staticmethod]
    fn chrome_160_de() -> Self {
        Self {
            inner: presets::chrome_160_de(),
        }
    }
    /// Chrome 160 with Japanese locale.
    #[staticmethod]
    fn chrome_160_jp() -> Self {
        Self {
            inner: presets::chrome_160_jp(),
        }
    }
    /// Firefox 135 on macOS (real NSS ClientHello).
    #[staticmethod]
    fn firefox() -> Self {
        Self {
            inner: presets::firefox_135_macos(),
        }
    }
    /// Safari 18 on iPhone 15 Pro.
    #[staticmethod]
    fn iphone() -> Self {
        Self {
            inner: presets::iphone_15_pro_safari_18(),
        }
    }
    /// Chrome 160 on Pixel 9 Pro (Android).
    #[staticmethod]
    fn pixel() -> Self {
        Self {
            inner: presets::pixel_9_pro_chrome_160(),
        }
    }
    /// Chrome 160 on Pixel 9 Pro (Android).
    #[staticmethod]
    fn pixel_9_pro_chrome_160() -> Self {
        Self {
            inner: presets::pixel_9_pro_chrome_160(),
        }
    }
    /// Legacy Chrome 148 on macOS (backwards-compatible alias).
    #[staticmethod]
    fn chrome_148_macos() -> Self {
        Self {
            inner: presets::chrome_148_macos(),
        }
    }
    /// Legacy Chrome 148 on Windows (backwards-compatible alias).
    #[staticmethod]
    fn chrome_148_windows() -> Self {
        Self {
            inner: presets::chrome_148_windows(),
        }
    }
    /// Legacy Chrome 148 on Linux (backwards-compatible alias).
    #[staticmethod]
    fn chrome_148_linux() -> Self {
        Self {
            inner: presets::chrome_148_linux(),
        }
    }
    /// Legacy Chrome 148 with Russian locale (backwards-compatible alias).
    #[staticmethod]
    fn chrome_148_ru() -> Self {
        Self {
            inner: presets::chrome_148_ru(),
        }
    }
    /// Legacy Chrome 148 with Chinese locale (backwards-compatible alias).
    #[staticmethod]
    fn chrome_148_cn() -> Self {
        Self {
            inner: presets::chrome_148_cn(),
        }
    }
    /// Legacy Chrome 148 with German locale (backwards-compatible alias).
    #[staticmethod]
    fn chrome_148_de() -> Self {
        Self {
            inner: presets::chrome_148_de(),
        }
    }
    /// Legacy Chrome 148 with Japanese locale (backwards-compatible alias).
    #[staticmethod]
    fn chrome_148_jp() -> Self {
        Self {
            inner: presets::chrome_148_jp(),
        }
    }
    /// Legacy Chrome 148 on Pixel 9 Pro (backwards-compatible alias).
    #[staticmethod]
    fn pixel_9_pro_chrome_148() -> Self {
        Self {
            inner: presets::pixel_9_pro_chrome_148(),
        }
    }
    /// Resolve a built-in preset by name (primary Chrome 160 presets, short aliases,
    /// and backwards-compatible `chrome_148_*` aliases).
    #[staticmethod]
    fn from_preset(name: &str) -> PyResult<Self> {
        let normalized = name.trim().to_ascii_lowercase().replace('-', "_");
        let inner = match normalized.as_str() {
            "chrome_160_windows" | "chrome_windows" | "windows" | "win" => {
                presets::chrome_160_windows()
            }
            "chrome_160_macos" | "chrome_macos" | "macos" | "mac" | "chrome" | "default" => {
                presets::chrome_160_macos()
            }
            "chrome_160_linux" | "chrome_linux" | "linux" => presets::chrome_160_linux(),
            "chrome_160_ru" | "ru" => presets::chrome_160_ru(),
            "chrome_160_cn" | "cn" => presets::chrome_160_cn(),
            "chrome_160_de" | "de" => presets::chrome_160_de(),
            "chrome_160_jp" | "jp" => presets::chrome_160_jp(),
            "pixel_9_pro_chrome_160" | "pixel_9_pro" | "pixel" | "android" | "chrome_android" => {
                presets::pixel_9_pro_chrome_160()
            }
            "firefox_135_macos" | "firefox_macos" | "firefox" => presets::firefox_135_macos(),
            "firefox_135_windows" | "firefox_windows" => presets::firefox_135_windows(),
            "firefox_135_linux" | "firefox_linux" => presets::firefox_135_linux(),
            "iphone_15_pro_safari_18" | "iphone" | "ios" | "safari_ios" => {
                presets::iphone_15_pro_safari_18()
            }
            "chrome_148_windows" => presets::chrome_148_windows(),
            "chrome_148_macos" => presets::chrome_148_macos(),
            "chrome_148_linux" => presets::chrome_148_linux(),
            "chrome_148_ru" => presets::chrome_148_ru(),
            "chrome_148_cn" => presets::chrome_148_cn(),
            "chrome_148_de" => presets::chrome_148_de(),
            "chrome_148_jp" => presets::chrome_148_jp(),
            "pixel_9_pro_chrome_148" => presets::pixel_9_pro_chrome_148(),
            _ => {
                return Err(PyValueError::new_err(format!(
                    "unknown browser_oxide preset: {name:?}"
                )));
            }
        };
        Ok(Self { inner })
    }
    /// Load a custom profile from a YAML or JSON file.
    #[staticmethod]
    fn from_file(path: &str) -> PyResult<Self> {
        StealthProfile::load_from_file(path)
            .map(|inner| Self { inner })
            .map_err(to_pyerr)
    }

    fn __repr__(&self) -> String {
        format!("Profile(user_agent={:?})", self.inner.user_agent)
    }
}

/// A stealth headless browser. Spawns the engine thread on construction; the
/// thread is shut down when the object (and any pages from it) are dropped.
#[pyclass(module = "browser_oxide._native")]
struct Browser {
    engine: Arc<EngineHandle>,
    profile: StealthProfile,
}

#[pymethods]
impl Browser {
    #[new]
    #[pyo3(signature = (profile=None))]
    fn new(profile: Option<Profile>) -> Self {
        Browser {
            engine: Arc::new(EngineHandle::spawn()),
            profile: profile
                .map(|p| p.inner)
                .unwrap_or_else(presets::chrome_160_macos),
        }
    }

    /// Navigate to `url` and return a `Page`. Releases the GIL while the engine
    /// thread does the work.
    #[pyo3(signature = (url, max_iterations=5))]
    fn navigate(&self, py: Python<'_>, url: &str, max_iterations: u8) -> PyResult<Page> {
        let engine = Arc::clone(&self.engine);
        let profile = self.profile.clone();
        let url = url.to_string();
        let snap = py
            .detach(move || engine.navigate(&url, profile, max_iterations))
            .map_err(to_pyerr)?;
        Ok(Page {
            engine: Arc::clone(&self.engine),
            snap,
        })
    }

    /// Evaluate JS against the most recently navigated page.
    fn evaluate(&self, py: Python<'_>, js: &str) -> PyResult<String> {
        let engine = Arc::clone(&self.engine);
        let js = js.to_string();
        py.detach(move || engine.evaluate(&js)).map_err(to_pyerr)
    }

    /// `querySelector(selector).textContent` against the current page.
    fn query_text(&self, py: Python<'_>, selector: &str) -> PyResult<Option<String>> {
        let engine = Arc::clone(&self.engine);
        let selector = selector.to_string();
        py.detach(move || engine.query_text(&selector))
            .map_err(to_pyerr)
    }

    /// Idempotent; the engine thread is also stopped on drop.
    fn close(&self) {}

    fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    #[pyo3(signature = (_exc_type=None, _exc_value=None, _traceback=None))]
    fn __exit__(
        &self,
        _exc_type: Option<Py<pyo3::PyAny>>,
        _exc_value: Option<Py<pyo3::PyAny>>,
        _traceback: Option<Py<pyo3::PyAny>>,
    ) -> bool {
        false
    }
}

/// A rendered page. Accessors are properties; `evaluate`/`query_text` run
/// against the engine's current page.
#[pyclass(module = "browser_oxide._native")]
struct Page {
    engine: Arc<EngineHandle>,
    snap: PageSnapshot,
}

#[pymethods]
impl Page {
    #[getter]
    fn url(&self) -> &str {
        &self.snap.url
    }
    #[getter]
    fn title(&self) -> &str {
        &self.snap.title
    }
    #[getter]
    fn html(&self) -> &str {
        &self.snap.html
    }
    #[getter]
    fn text(&self) -> &str {
        &self.snap.text
    }
    /// One of: pass / thin-shell / render-incomplete / edge-block / sensor-fail
    /// / challenge-incomplete (compares equal to the Python `Verdict` enum).
    #[getter]
    fn verdict(&self) -> &str {
        &self.snap.verdict
    }
    #[getter]
    fn is_challenge(&self) -> bool {
        self.snap.is_challenge
    }

    fn evaluate(&self, py: Python<'_>, js: &str) -> PyResult<String> {
        let engine = Arc::clone(&self.engine);
        let js = js.to_string();
        py.detach(move || engine.evaluate(&js)).map_err(to_pyerr)
    }

    fn query_text(&self, py: Python<'_>, selector: &str) -> PyResult<Option<String>> {
        let engine = Arc::clone(&self.engine);
        let selector = selector.to_string();
        py.detach(move || engine.query_text(&selector))
            .map_err(to_pyerr)
    }

    fn __repr__(&self) -> String {
        format!(
            "Page(url={:?}, verdict={:?}, bytes={})",
            self.snap.url,
            self.snap.verdict,
            self.snap.html.len()
        )
    }
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Browser>()?;
    m.add_class::<Page>()?;
    m.add_class::<Profile>()?;
    Ok(())
}
