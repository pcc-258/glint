//! Wire protocol, identical to the one the DSH plugin already speaks.
//!
//! Newline-delimited JSON: one request per line, one response per line.
//! Requests are `{"id": <any>, "method": "...", "params": {...}}`; responses are
//! `{"id": ..., "ok": true, "result": {...}}` or with `"error": {code, message}`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One request line.
#[derive(Debug, Clone, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// One window, in top-left global points.
#[derive(Debug, Clone, Serialize)]
pub struct WindowInfo {
    pub window_id: i64,
    pub pid: i32,
    pub owner: String,
    pub title: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub on_screen: bool,
}

/// A failure with the stable code the host expects.
#[derive(Debug, Clone)]
pub struct Error {
    pub code: &'static str,
    pub message: String,
}

impl Error {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Error { code, message: message.into() }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Error::new("NOT_FOUND", message)
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Error::new("INVALID_ARGUMENT", message)
    }

    pub fn operation(message: impl Into<String>) -> Self {
        Error::new("OPERATION_FAILED", message)
    }

    pub fn permission(message: impl Into<String>) -> Self {
        Error::new("PERMISSION_REQUIRED", message)
    }
}

/// Render one response line.
pub fn response_line(id: &Value, result: Result<Value, Error>) -> String {
    let payload = match result {
        Ok(value) => serde_json::json!({ "id": id, "ok": true, "result": value }),
        Err(error) => serde_json::json!({
            "id": id,
            "ok": false,
            "error": { "code": error.code, "message": error.message },
        }),
    };
    let mut line = payload.to_string();
    line.push('\n');
    line
}
