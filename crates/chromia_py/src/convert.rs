//! Pure PyO3 0.28 (`abi3-py38`-safe) Python <-> `serde_json::Value` and typed
//! option conversion helpers with bounded recursion depth.

use std::time::Duration;

use chromia::host::{
    ApiHeaderMode, MouseButton, ResourceType, SpaWaitOptions, UrlPattern, WsDirectionFilter,
};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Number, Value};

use crate::errors::display_to_chromia_err;

/// Hard nesting limit for Python <-> JSON conversion to stop cyclic Python
/// containers from overflowing the native stack.
const MAX_JSON_DEPTH: usize = 64;

/// Convert an arbitrary JSON-compatible Python object to a [`serde_json::Value`].
///
/// Checks `bool` strictly before `int` (since Python's `bool` subclasses `int`),
/// rejects `NaN`/`Infinity` floats, requires string dictionary keys, and bounds
/// nesting depth to [`MAX_JSON_DEPTH`].
pub(crate) fn py_to_json(obj: &Bound<'_, PyAny>) -> PyResult<Value> {
    py_to_json_inner(obj, 0)
}

fn py_to_json_inner(obj: &Bound<'_, PyAny>, depth: usize) -> PyResult<Value> {
    if depth > MAX_JSON_DEPTH {
        return Err(PyValueError::new_err(format!(
            "maximum JSON nesting depth ({MAX_JSON_DEPTH}) exceeded (possible circular reference)"
        )));
    }
    if obj.is_none() {
        return Ok(Value::Null);
    }
    // `bool` subclasses `int` in Python — MUST be checked before `PyInt`.
    if obj.is_instance_of::<PyBool>() {
        return Ok(Value::Bool(obj.extract::<bool>()?));
    }
    if obj.is_instance_of::<PyInt>() {
        if let Ok(i) = obj.extract::<i64>() {
            return Ok(Value::Number(Number::from(i)));
        }
        if let Ok(u) = obj.extract::<u64>() {
            return Ok(Value::Number(Number::from(u)));
        }
        return Err(PyValueError::new_err("integer out of 64-bit JSON range"));
    }
    if obj.is_instance_of::<PyFloat>() {
        let f = obj.extract::<f64>()?;
        let num = Number::from_f64(f).ok_or_else(|| {
            PyValueError::new_err("NaN and Infinity floats cannot be represented in JSON")
        })?;
        return Ok(Value::Number(num));
    }
    if obj.is_instance_of::<PyString>() {
        return Ok(Value::String(obj.extract::<String>()?));
    }
    if let Ok(list) = obj.cast::<PyList>() {
        let mut out = Vec::with_capacity(list.len());
        for item in list.iter() {
            out.push(py_to_json_inner(&item, depth + 1)?);
        }
        return Ok(Value::Array(out));
    }
    if let Ok(tuple) = obj.cast::<PyTuple>() {
        let mut out = Vec::with_capacity(tuple.len());
        for item in tuple.iter() {
            out.push(py_to_json_inner(&item, depth + 1)?);
        }
        return Ok(Value::Array(out));
    }
    if let Ok(dict) = obj.cast::<PyDict>() {
        let mut map = Map::with_capacity(dict.len());
        for (k, v) in dict.iter() {
            let key = k
                .extract::<String>()
                .map_err(|_| PyValueError::new_err("JSON object keys must be strings"))?;
            map.insert(key, py_to_json_inner(&v, depth + 1)?);
        }
        return Ok(Value::Object(map));
    }
    let ty_name = obj
        .get_type()
        .name()
        .map(|s| s.to_string())
        .unwrap_or_else(|_| "<unknown>".to_string());
    Err(PyTypeError::new_err(format!(
        "unsupported Python type for JSON conversion: {ty_name}"
    )))
}

/// Convert a [`serde_json::Value`] into native Python objects (`None`, `bool`,
/// `int`, `float`, `str`, `list`, `dict`).
pub(crate) fn json_to_py(py: Python<'_>, val: &Value) -> PyResult<Py<PyAny>> {
    json_to_py_inner(py, val, 0)
}

fn json_to_py_inner(py: Python<'_>, val: &Value, depth: usize) -> PyResult<Py<PyAny>> {
    if depth > MAX_JSON_DEPTH {
        return Err(PyValueError::new_err(format!(
            "maximum JSON nesting depth ({MAX_JSON_DEPTH}) exceeded"
        )));
    }
    match val {
        Value::Null => Ok(py.None()),
        Value::Bool(b) => Ok(b.into_pyobject(py)?.to_owned().into_any().unbind()),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(i.into_pyobject(py)?.into_any().unbind())
            } else if let Some(u) = n.as_u64() {
                Ok(u.into_pyobject(py)?.into_any().unbind())
            } else if let Some(f) = n.as_f64() {
                Ok(f.into_pyobject(py)?.into_any().unbind())
            } else {
                Err(PyValueError::new_err("unrepresentable JSON number"))
            }
        }
        Value::String(s) => Ok(PyString::new(py, s).into_any().unbind()),
        Value::Array(items) => {
            let list = PyList::empty(py);
            for item in items {
                list.append(json_to_py_inner(py, item, depth + 1)?)?;
            }
            Ok(list.into_any().unbind())
        }
        Value::Object(map) => {
            let dict = PyDict::new(py);
            for (k, v) in map {
                dict.set_item(k, json_to_py_inner(py, v, depth + 1)?)?;
            }
            Ok(dict.into_any().unbind())
        }
    }
}

/// Serialize any `serde::Serialize` value into Python dicts/lists/primitives.
pub(crate) fn serialize_to_py<T: Serialize>(py: Python<'_>, val: &T) -> PyResult<Py<PyAny>> {
    let json = serde_json::to_value(val).map_err(display_to_chromia_err)?;
    json_to_py(py, &json)
}

/// Deserialize a typed Rust config struct from a Python dict/list/scalar.
pub(crate) fn deserialize_from_py<T: DeserializeOwned>(obj: &Bound<'_, PyAny>) -> PyResult<T> {
    let json = py_to_json(obj)?;
    serde_json::from_value(json)
        .map_err(|e| PyValueError::new_err(format!("invalid configuration payload: {e}")))
}

/// Construct optional [`SpaWaitOptions`] from keyword arguments.
pub(crate) fn build_spa_wait(
    wait_for_selector: Option<String>,
    wait_for_function: Option<String>,
    wait_for_network_idle_ms: Option<u64>,
    network_idle_max_inflight: Option<usize>,
) -> Option<SpaWaitOptions> {
    if wait_for_selector.is_none()
        && wait_for_function.is_none()
        && wait_for_network_idle_ms.is_none()
        && network_idle_max_inflight.is_none()
    {
        return None;
    }
    Some(SpaWaitOptions {
        wait_for_selector,
        wait_for_function,
        wait_for_network_idle_ms,
        network_idle_max_inflight,
    })
}

/// Validate an optional wall-clock timeout in milliseconds (`> 0`).
pub(crate) fn parse_timeout_ms(timeout_ms: Option<u64>, label: &str) -> PyResult<Option<Duration>> {
    match timeout_ms {
        None => Ok(None),
        Some(0) => Err(PyValueError::new_err(format!(
            "{label} timeout_ms must be greater than 0"
        ))),
        Some(ms) => Ok(Some(Duration::from_millis(ms))),
    }
}

/// Parse a mouse button name (`"left"`, `"middle"`, `"right"`).
pub(crate) fn parse_mouse_button(raw: &str) -> PyResult<MouseButton> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "left" => Ok(MouseButton::Left),
        "middle" => Ok(MouseButton::Middle),
        "right" => Ok(MouseButton::Right),
        _ => Err(PyValueError::new_err(format!(
            "invalid mouse button {raw:?}: expected 'left', 'middle', or 'right'"
        ))),
    }
}

/// Parse a list of resource type names (e.g. `["image", "media", "font"]`).
pub(crate) fn parse_resource_types(items: Vec<String>) -> PyResult<Vec<ResourceType>> {
    let mut out = Vec::with_capacity(items.len());
    for raw in items {
        let lower = raw.trim().to_ascii_lowercase();
        let rt: ResourceType = serde_json::from_value(Value::String(lower)).map_err(|_| {
            PyValueError::new_err(format!(
                "unknown resource type {raw:?}: expected document, stylesheet, script, image, font, media, xhr, fetch, or other"
            ))
        })?;
        out.push(rt);
    }
    Ok(out)
}

/// Parse an [`ApiHeaderMode`] name (`"fetch"`, `"navigate"`, `"raw"`).
pub(crate) fn parse_header_mode(raw: &str) -> PyResult<ApiHeaderMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fetch" => Ok(ApiHeaderMode::Fetch),
        "navigate" => Ok(ApiHeaderMode::Navigate),
        "raw" => Ok(ApiHeaderMode::Raw),
        _ => Err(PyValueError::new_err(format!(
            "invalid header_mode {raw:?}: expected 'fetch', 'navigate', or 'raw'"
        ))),
    }
}

/// Parse a [`UrlPattern`] from either a plain substring `str` or a tagged dict
/// (`{"substring": ...}`, `{"glob": ...}`, `{"regex": ...}`).
pub(crate) fn parse_url_pattern(obj: &Bound<'_, PyAny>) -> PyResult<UrlPattern> {
    if obj.is_instance_of::<PyString>() {
        return Ok(UrlPattern::Substring(obj.extract::<String>()?));
    }
    deserialize_from_py(obj)
}

/// Parse a [`WsDirectionFilter`] name (`"both"`, `"inbound"`, `"outbound"`).
pub(crate) fn parse_ws_direction_filter(raw: &str) -> PyResult<WsDirectionFilter> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "both" => Ok(WsDirectionFilter::Both),
        "inbound" => Ok(WsDirectionFilter::Inbound),
        "outbound" => Ok(WsDirectionFilter::Outbound),
        _ => Err(PyValueError::new_err(format!(
            "invalid WebSocket direction {raw:?}: expected 'both', 'inbound', or 'outbound'"
        ))),
    }
}
