//! Python `Profile` wrapper over [`chromia::host::StealthProfile`].

use chromia::host::{StealthProfile, stealth::presets};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;

use crate::errors::display_to_chromia_err;

/// A browser identity (TLS + headers + navigator + GPU + fingerprint seeds).
#[pyclass(module = "chromia._native", from_py_object)]
#[derive(Clone)]
pub(crate) struct Profile {
    pub(crate) inner: StealthProfile,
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
                    "unknown chromia preset: {name:?}"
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
            .map_err(display_to_chromia_err)
    }

    fn __repr__(&self) -> String {
        format!("Profile(user_agent={:?})", self.inner.user_agent)
    }
}
