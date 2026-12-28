//! Backing data model, RFC 9110 / WHATWG Fetch header validation, and
//! `HeadersInit` parsing for the native `Headers` WebIDL interface.

use crate::js_runtime::webidl::builder::{throw_type_error, to_rust_string, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Internal Rust backing state for a native `Headers` object.
#[derive(Debug, Clone, Default)]
pub struct HeadersData {
    /// Header `(lowercase_name, normalized_value)` pairs in insertion order.
    /// Keeping individual `set-cookie` entries preserves `getSetCookie()` and
    /// WHATWG Fetch sorted-iteration semantics.
    pub entries: Vec<(String, String)>,
}

impl HeadersData {
    /// Validate `name` & `value` and append a header entry.
    pub fn append(&mut self, name: &str, value: &str) -> Result<(), String> {
        validate_header_name(name)?;
        let normalized = normalize_header_value(value)?;
        self.entries.push((name.to_ascii_lowercase(), normalized));
        Ok(())
    }

    /// Validate `name` and remove all matching header entries.
    pub fn delete(&mut self, name: &str) -> Result<(), String> {
        validate_header_name(name)?;
        let lower = name.to_ascii_lowercase();
        self.entries.retain(|(k, _)| k != &lower);
        Ok(())
    }

    /// Validate `name` and return all matching values combined with `", "`.
    pub fn get(&self, name: &str) -> Result<Option<String>, String> {
        validate_header_name(name)?;
        let lower = name.to_ascii_lowercase();
        let mut combined: Option<String> = None;
        for (k, v) in &self.entries {
            if k == &lower {
                match &mut combined {
                    Some(existing) => {
                        existing.push_str(", ");
                        existing.push_str(v);
                    }
                    None => combined = Some(v.clone()),
                }
            }
        }
        Ok(combined)
    }

    /// Return all `set-cookie` header values individually in insertion order.
    pub fn get_set_cookie(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|(k, _)| k == "set-cookie")
            .map(|(_, v)| v.clone())
            .collect()
    }

    /// Validate `name` and return whether at least one matching entry exists.
    pub fn has(&self, name: &str) -> Result<bool, String> {
        validate_header_name(name)?;
        let lower = name.to_ascii_lowercase();
        Ok(self.entries.iter().any(|(k, _)| k == &lower))
    }

    /// Validate `name` & `value`, replacing the first matching entry (removing
    /// duplicates) or appending if absent.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        validate_header_name(name)?;
        let normalized = normalize_header_value(value)?;
        let lower = name.to_ascii_lowercase();
        let mut replaced = false;
        self.entries.retain_mut(|(k, v)| {
            if k != &lower {
                return true;
            }
            if !replaced {
                *v = normalized.clone();
                replaced = true;
                true
            } else {
                false
            }
        });
        if !replaced {
            self.entries.push((lower, normalized));
        }
        Ok(())
    }

    /// Set a header only if it is not already present (used for default
    /// `content-type` assignment during Fetch body extraction).
    pub fn set_if_absent(&mut self, name: &str, value: &str) {
        let lower = name.to_ascii_lowercase();
        if !self.entries.iter().any(|(k, _)| k == &lower) {
            let _ = self.append(&lower, value);
        }
    }

    /// Produce WHATWG Fetch §5.1 sorted header pairs for iteration:
    /// - Unique non-`set-cookie` headers sorted lexicographically with `", "`
    ///   combined values
    /// - Individual `set-cookie` entries placed at `"set-cookie"`'s sorted
    ///   position in insertion order
    pub fn sorted_pairs(&self) -> Vec<(String, String)> {
        let mut combined: BTreeMap<String, String> = BTreeMap::new();
        let mut set_cookies: Vec<String> = Vec::new();
        for (k, v) in &self.entries {
            if k == "set-cookie" {
                set_cookies.push(v.clone());
            } else {
                combined
                    .entry(k.clone())
                    .and_modify(|existing| {
                        existing.push_str(", ");
                        existing.push_str(v);
                    })
                    .or_insert_with(|| v.clone());
            }
        }
        let mut out = Vec::with_capacity(combined.len() + set_cookies.len());
        let mut emitted_cookies = false;
        for (k, v) in combined {
            if !emitted_cookies && !set_cookies.is_empty() && k.as_str() > "set-cookie" {
                for sc in &set_cookies {
                    out.push(("set-cookie".to_string(), sc.clone()));
                }
                emitted_cookies = true;
            }
            out.push((k, v));
        }
        if !emitted_cookies {
            for sc in set_cookies {
                out.push(("set-cookie".to_string(), sc));
            }
        }
        out
    }
}

/// RFC 9110 §5.6.2 / WHATWG Fetch HTTP token header-name check.
pub fn is_valid_header_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    name.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            )
    })
}

fn validate_header_name(name: &str) -> Result<(), String> {
    if is_valid_header_name(name) {
        Ok(())
    } else {
        Err(format!("Invalid name '{name}'"))
    }
}

/// WHATWG Fetch §2.2.2 header-value normalization & validation:
/// rejects non-ByteString code points (`> 0xFF`), trims leading/trailing HTTP
/// whitespace (`\t`, `\n`, `\r`, `' '`), and rejects interior NUL/CR/LF.
pub fn normalize_header_value(raw: &str) -> Result<String, String> {
    if raw.chars().any(|c| (c as u32) > 0xFF) {
        return Err("String contains non ISO-8859-1 code point.".to_string());
    }
    let trimmed = raw.trim_matches(|c| matches!(c, '\t' | '\n' | '\r' | ' '));
    if trimmed.bytes().any(|b| matches!(b, 0x00 | b'\r' | b'\n')) {
        return Err("Invalid header value.".to_string());
    }
    Ok(trimmed.to_string())
}

/// Allocate a fresh native `Headers` object wrapping `data` in the current
/// V8 context.
pub(crate) fn new_headers_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: HeadersData,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::Headers, Rc::new(RefCell::new(data)))
}

/// Populate `data` from a WHATWG `HeadersInit` JS value (`Headers`, iterable
/// sequence of `[name, value]` pairs, or plain record object). Throws a V8
/// `TypeError` and returns `false` on invalid input.
pub(crate) fn populate_headers_from_init(
    scope: &mut v8::PinScope,
    data: &mut HeadersData,
    init: v8::Local<v8::Value>,
    context_label: &str,
) -> bool {
    if init.is_undefined() {
        return true;
    }
    if init.is_null() || !init.is_object() {
        throw_type_error(
            scope,
            &format!(
                "{context_label}: The provided value is not of type \
                 '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'."
            ),
        );
        return false;
    }

    // Fast path: copying another native `Headers` instance (including cross-realm).
    if let Some(other_rc) = WebIdlStore::clone_rc::<HeadersData>(scope, init, InterfaceId::Headers)
    {
        let entries = other_rc.borrow().entries.clone();
        for (k, v) in entries {
            if let Err(msg) = data.append(&k, &v) {
                throw_type_error(scope, &format!("{context_label}: {msg}"));
                return false;
            }
        }
        return true;
    }

    let Ok(obj) = v8::Local::<v8::Object>::try_from(init) else {
        return false;
    };

    // Sequence path: check `[Symbol.iterator]`.
    let sym_iter = v8::Symbol::get_iterator(scope);
    let Some(iter_prop) = obj.get(scope, sym_iter.into()) else {
        return false;
    };
    if !iter_prop.is_undefined() && !iter_prop.is_null() {
        return populate_from_iterable(scope, data, obj, iter_prop, context_label);
    }

    // Record path: own enumerable string properties.
    let filter = v8::PropertyFilter::ONLY_ENUMERABLE | v8::PropertyFilter::SKIP_SYMBOLS;
    let Some(keys) = obj.get_own_property_names(
        scope,
        v8::GetPropertyNamesArgsBuilder::new()
            .property_filter(filter)
            .build(),
    ) else {
        return false;
    };
    for i in 0..keys.length() {
        let Some(key_val) = keys.get_index(scope, i) else {
            return false;
        };
        let Some(k) = to_rust_string(scope, key_val) else {
            return false;
        };
        let Some(val) = obj.get(scope, key_val) else {
            return false;
        };
        let Some(v) = to_rust_string(scope, val) else {
            return false;
        };
        if let Err(msg) = data.append(&k, &v) {
            throw_type_error(scope, &format!("{context_label}: {msg}"));
            return false;
        }
    }
    true
}

fn populate_from_iterable(
    scope: &mut v8::PinScope,
    data: &mut HeadersData,
    obj: v8::Local<v8::Object>,
    iter_prop: v8::Local<v8::Value>,
    context_label: &str,
) -> bool {
    let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_prop) else {
        throw_type_error(
            scope,
            &format!("{context_label}: Failed to iterate over HeadersInit."),
        );
        return false;
    };
    let Some(iter_val) = iter_fn.call(scope, obj.into(), &[]) else {
        return false;
    };
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
        throw_type_error(
            scope,
            &format!("{context_label}: Iterator result is not an object."),
        );
        return false;
    };
    let Some(next_key) = v8_str(scope, "next") else {
        return false;
    };
    let Some(done_key) = v8_str(scope, "done") else {
        return false;
    };
    let Some(value_key) = v8_str(scope, "value") else {
        return false;
    };
    let Some(next_prop) = iter_obj.get(scope, next_key.into()) else {
        return false;
    };
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_prop) else {
        throw_type_error(scope, &format!("{context_label}: Iterator has no next()."));
        return false;
    };

    loop {
        let Some(step_val) = next_fn.call(scope, iter_obj.into(), &[]) else {
            return false;
        };
        let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step_val) else {
            throw_type_error(
                scope,
                &format!("{context_label}: Iterator step is not an object."),
            );
            return false;
        };
        let done = step_obj
            .get(scope, done_key.into())
            .is_some_and(|v| v.boolean_value(scope));
        if done {
            break;
        }
        let Some(item) = step_obj.get(scope, value_key.into()) else {
            return false;
        };
        let Some((k, v)) = extract_header_pair(scope, item, context_label) else {
            return false;
        };
        if let Err(msg) = data.append(&k, &v) {
            throw_type_error(scope, &format!("{context_label}: {msg}"));
            return false;
        }
    }
    true
}

fn extract_header_pair(
    scope: &mut v8::PinScope,
    item: v8::Local<v8::Value>,
    context_label: &str,
) -> Option<(String, String)> {
    if !item.is_object() {
        throw_type_error(
            scope,
            &format!("{context_label}: Iterator value is not an entry object."),
        );
        return None;
    }
    let item_obj = v8::Local::<v8::Object>::try_from(item).ok()?;
    let sym_iter = v8::Symbol::get_iterator(scope);
    let iter_prop = item_obj.get(scope, sym_iter.into())?;
    let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_prop) else {
        throw_type_error(
            scope,
            &format!("{context_label}: Header entry must be an iterable pair."),
        );
        return None;
    };
    let iter_val = iter_fn.call(scope, item_obj.into(), &[])?;
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
        throw_type_error(
            scope,
            &format!("{context_label}: Header entry iterator is not an object."),
        );
        return None;
    };
    let next_key = v8_str(scope, "next")?;
    let done_key = v8_str(scope, "done")?;
    let value_key = v8_str(scope, "value")?;
    let next_fn =
        v8::Local::<v8::Function>::try_from(iter_obj.get(scope, next_key.into())?).ok()?;

    let mut items = Vec::with_capacity(2);
    for _ in 0..3 {
        let step_val = next_fn.call(scope, iter_obj.into(), &[])?;
        let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step_val) else {
            throw_type_error(
                scope,
                &format!("{context_label}: Header entry step is not an object."),
            );
            return None;
        };
        if step_obj
            .get(scope, done_key.into())
            .is_some_and(|v| v.boolean_value(scope))
        {
            break;
        }
        let v = step_obj.get(scope, value_key.into())?;
        items.push(to_rust_string(scope, v)?);
    }
    if items.len() != 2 {
        throw_type_error(
            scope,
            &format!(
                "{context_label}: All header tuples must consist of name/value pairs (length 2)."
            ),
        );
        return None;
    }
    let mut it = items.into_iter();
    Some((it.next()?, it.next()?))
}
