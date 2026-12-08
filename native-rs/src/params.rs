//! Typed access to a request's `params` object.
//!
//! The host sends plain JSON and the model is allowed to be sloppy about types —
//! `"x": 12` and `"x": "12"` both show up in practice. Every accessor here accepts
//! either form rather than failing the whole call over a quoting difference.

use crate::protocol::Error;
use serde_json::Value;

/// A read-only view over one request's params.
#[derive(Debug, Clone)]
pub struct Params {
    raw: Value,
}

impl Params {
    pub fn new(raw: Value) -> Self {
        Params {
            raw: if raw.is_null() { Value::Object(Default::default()) } else { raw },
        }
    }

    /// The underlying object, for handlers that need to inspect a key they cannot
    /// name in advance (drag's `from_x`/`to_y` pairs, for instance).
    pub fn raw(&self) -> &Value {
        &self.raw
    }

    pub fn with(&self, key: &str, value: Value) -> Params {
        let mut object = match self.raw.clone() {
            Value::Object(map) => map,
            _ => Default::default(),
        };
        object.insert(key.to_string(), value);
        Params { raw: Value::Object(object) }
    }

    pub fn int(&self, key: &str) -> Option<i64> {
        let value = self.raw.get(key)?;
        if let Some(n) = value.as_i64() {
            return Some(n);
        }
        if let Some(n) = value.as_f64() {
            // A JSON number with a decimal point is still an integer for our purposes.
            return Some(n as i64);
        }
        value.as_str().and_then(|s| s.trim().parse().ok())
    }

    pub fn double(&self, key: &str) -> Option<f64> {
        let value = self.raw.get(key)?;
        if let Some(n) = value.as_f64() {
            return Some(n);
        }
        value.as_str().and_then(|s| s.trim().parse().ok())
    }

    pub fn string(&self, key: &str) -> Option<String> {
        let value = self.raw.get(key)?;
        if let Some(s) = value.as_str() {
            return Some(s.to_string());
        }
        if let Some(n) = value.as_i64() {
            return Some(n.to_string());
        }
        None
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        let value = self.raw.get(key)?;
        if let Some(b) = value.as_bool() {
            return Some(b);
        }
        // 0/1 and "true"/"false" appear when a caller stringifies its arguments.
        if let Some(n) = value.as_i64() {
            return Some(n != 0);
        }
        match value.as_str()?.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        }
    }

    /// A list of strings, whichever of the tolerated shapes it arrived in.
    pub fn string_list(&self, key: &str) -> Vec<String> {
        let Some(value) = self.raw.get(key) else { return Vec::new() };
        match value {
            Value::Array(items) => items
                .iter()
                .filter_map(|item| item.as_str().map(|s| s.to_string()))
                .collect(),
            Value::String(text) => text
                .split(',')
                .map(|part| part.trim().to_string())
                .filter(|part| !part.is_empty())
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn require_int(&self, key: &str) -> Result<i64, Error> {
        self.int(key)
            .ok_or_else(|| Error::invalid(format!("missing required integer \"{key}\"")))
    }

    pub fn require_string(&self, key: &str) -> Result<String, Error> {
        match self.string(key) {
            Some(value) if !value.is_empty() => Ok(value),
            _ => Err(Error::invalid(format!("missing required string \"{key}\""))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_numbers_and_numeric_strings() {
        let params = Params::new(serde_json::json!({ "x": 12, "y": "34", "z": 5.6 }));
        assert_eq!(params.int("x"), Some(12));
        assert_eq!(params.int("y"), Some(34));
        assert_eq!(params.int("z"), Some(5));
        assert_eq!(params.double("y"), Some(34.0));
    }

    #[test]
    fn accepts_bools_and_their_spellings() {
        let params = Params::new(serde_json::json!({ "a": true, "b": 1, "c": "false" }));
        assert_eq!(params.bool("a"), Some(true));
        assert_eq!(params.bool("b"), Some(true));
        assert_eq!(params.bool("c"), Some(false));
        assert_eq!(params.bool("missing"), None);
    }

    #[test]
    fn require_rejects_empty_strings() {
        let params = Params::new(serde_json::json!({ "text": "" }));
        assert!(params.require_string("text").is_err());
    }
}
