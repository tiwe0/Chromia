//! State representation, `application/x-www-form-urlencoded` serialization, and
//! constructor `init` coercion for native WHATWG `URLSearchParams`.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::extract_entries;
use crate::js_runtime::webidl::builder::{get_prop, throw_type_error, to_rust_string};

/// Shared Rust state attached to every native `URLSearchParams` instance.
pub struct UrlSearchParamsState {
    /// Linked parent `URL` when created via `url.searchParams`; `None` for
    /// standalone `new URLSearchParams(...)` instances.
    url: Option<Rc<RefCell<url::Url>>>,
    /// Standalone ordered list of `(name, value)` pairs (unused when `url` is `Some`).
    entries: Vec<(String, String)>,
}

impl UrlSearchParamsState {
    pub(super) fn standalone(entries: Vec<(String, String)>) -> Self {
        Self { url: None, entries }
    }

    pub(super) fn linked(url: Rc<RefCell<url::Url>>) -> Self {
        Self {
            url: Some(url),
            entries: Vec::new(),
        }
    }

    /// Snapshot the current `(name, value)` list (reading live from the parent
    /// `url::Url` when linked).
    pub(crate) fn read_entries(&self) -> Vec<(String, String)> {
        if let Some(ref url_rc) = self.url {
            let borrowed = url_rc.borrow();
            parse_urlencoded(borrowed.query().unwrap_or(""))
        } else {
            self.entries.clone()
        }
    }

    /// Mutate the `(name, value)` list and synchronize the parent `url::Url`'s
    /// query string when linked (WHATWG URL §6.1 update steps).
    pub(super) fn mutate_entries(&mut self, f: impl FnOnce(&mut Vec<(String, String)>)) {
        if let Some(ref url_rc) = self.url {
            let mut list = {
                let borrowed = url_rc.borrow();
                parse_urlencoded(borrowed.query().unwrap_or(""))
            };
            f(&mut list);
            let serialized = serialize_urlencoded(&list);
            let mut borrowed = url_rc.borrow_mut();
            if serialized.is_empty() {
                borrowed.set_query(None);
            } else {
                borrowed.set_query(Some(&serialized));
            }
        } else {
            f(&mut self.entries);
        }
    }
}

/// Parse an `application/x-www-form-urlencoded` string (WITHOUT leading `'?'`).
pub fn parse_urlencoded(input: &str) -> Vec<(String, String)> {
    if input.is_empty() {
        return Vec::new();
    }
    url::form_urlencoded::parse(input.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// Serialize a list of `(name, value)` pairs per WHATWG
/// `application/x-www-form-urlencoded`.
pub fn serialize_urlencoded(entries: &[(String, String)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in entries {
        ser.append_pair(k, v);
    }
    ser.finish()
}

/// Consume a JS iterable into a `Vec<v8::Local<v8::Value>>`, returning `None`
/// if a JS exception was thrown during iteration.
fn collect_iterable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    iter_fn: v8::Local<'s, v8::Function>,
) -> Option<Vec<v8::Local<'s, v8::Value>>> {
    let iter_val = iter_fn.call(scope, obj.into(), &[])?;
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
        throw_type_error(
            scope,
            "Result of the Symbol.iterator method is not an object",
        );
        return None;
    };
    let next_val = get_prop(scope, iter_obj, "next")?;
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        throw_type_error(scope, "Iterator next property is not callable");
        return None;
    };

    let mut out = Vec::new();
    loop {
        let step_val = next_fn.call(scope, iter_obj.into(), &[])?;
        let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step_val) else {
            throw_type_error(scope, "Iterator result is not an object");
            return None;
        };
        let done = get_prop(scope, step_obj, "done")
            .map(|v| v.boolean_value(scope))
            .unwrap_or(false);
        if done {
            break;
        }
        let value =
            get_prop(scope, step_obj, "value").unwrap_or_else(|| v8::undefined(scope).into());
        out.push(value);
    }
    Some(out)
}

/// Parse the optional `init` argument of `new URLSearchParams(init?)`.
/// Returns `None` when a JS exception has been thrown on `scope`.
pub(super) fn parse_init<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    init: v8::Local<'s, v8::Value>,
) -> Option<Vec<(String, String)>> {
    if init.is_undefined() {
        return Some(Vec::new());
    }

    // Fast path: native URLSearchParams clone.
    if let Some(entries) = extract_entries(scope, init) {
        return Some(entries);
    }

    // Object initializer: sequence of [name, value] pairs OR record<USVString, USVString>.
    if init.is_object() && !init.is_null() {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(init) else {
            return Some(Vec::new());
        };
        let sym_iter = v8::Symbol::get_iterator(scope);
        let iter_prop = obj.get(scope, sym_iter.into())?;

        if !iter_prop.is_undefined() && !iter_prop.is_null() {
            let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_prop) else {
                throw_type_error(
                    scope,
                    "Failed to construct 'URLSearchParams': The object must have a callable @@iterator property.",
                );
                return None;
            };
            let items = collect_iterable(scope, obj, iter_fn)?;
            let mut pairs = Vec::with_capacity(items.len());
            for item in items {
                let Ok(pair_obj) = v8::Local::<v8::Object>::try_from(item) else {
                    throw_type_error(
                        scope,
                        "Failed to construct 'URLSearchParams': The provided value cannot be converted to a sequence.",
                    );
                    return None;
                };
                let pair_iter_prop = pair_obj.get(scope, sym_iter.into())?;
                let Ok(pair_iter_fn) = v8::Local::<v8::Function>::try_from(pair_iter_prop) else {
                    throw_type_error(
                        scope,
                        "Failed to construct 'URLSearchParams': The provided value cannot be converted to a sequence.",
                    );
                    return None;
                };
                let elems = collect_iterable(scope, pair_obj, pair_iter_fn)?;
                if elems.len() != 2 {
                    throw_type_error(
                        scope,
                        "Failed to construct 'URLSearchParams': Sequence initializer must only contain pair elements",
                    );
                    return None;
                }
                let k = to_rust_string(scope, elems[0])?;
                let v = to_rust_string(scope, elems[1])?;
                pairs.push((k, v));
            }
            return Some(pairs);
        }

        // Plain record object: own enumerable string-keyed properties.
        let names = obj.get_own_property_names(
            scope,
            v8::GetPropertyNamesArgs {
                mode: v8::KeyCollectionMode::OwnOnly,
                property_filter: v8::PropertyFilter::ONLY_ENUMERABLE
                    | v8::PropertyFilter::SKIP_SYMBOLS,
                index_filter: v8::IndexFilter::IncludeIndices,
                key_conversion: v8::KeyConversionMode::ConvertToString,
            },
        )?;
        let len = names.length();
        let mut pairs = Vec::with_capacity(len as usize);
        for i in 0..len {
            let key_val = names.get_index(scope, i)?;
            let val = obj.get(scope, key_val)?;
            let k = to_rust_string(scope, key_val)?;
            let v = to_rust_string(scope, val)?;
            pairs.push((k, v));
        }
        return Some(pairs);
    }

    // String (or primitive converted via ToString, incl. `null` -> `"null"`).
    let raw = to_rust_string(scope, init)?;
    let stripped = raw.strip_prefix('?').unwrap_or(&raw);
    Some(parse_urlencoded(stripped))
}
