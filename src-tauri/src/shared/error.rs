use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt;

/// Structured error returned across all IPC boundaries.
/// Frontend maps `code` + `params` through `locales/*/errors.json` for full i18n support.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppError {
    pub code: String,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub params: Map<String, Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl AppError {
    pub fn new(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            params: Map::new(),
            detail: String::new(),
        }
    }

    pub fn with_detail(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            params: Map::new(),
            detail: detail.into(),
        }
    }

    pub fn with_param(mut self, key: impl Into<String>, val: impl Into<Value>) -> Self {
        self.params.insert(key.into(), val.into());
        self
    }

    pub fn not_found(code: impl Into<String>) -> Self {
        Self::new(code)
    }

    pub fn forbidden(code: impl Into<String>) -> Self {
        Self::new(code)
    }

    pub fn conflict(code: impl Into<String>) -> Self {
        Self::new(code)
    }

    pub fn invalid(code: impl Into<String>) -> Self {
        Self::new(code)
    }

    pub fn validation(detail: impl Into<String>) -> Self {
        Self::with_detail("validation.invalid", detail)
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self::with_detail("internal", detail)
    }

    pub fn is_db_busy(&self) -> bool {
        self.code == "db.busy"
    }

    pub fn is_db_locked(&self) -> bool {
        self.code == "db.locked"
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.detail.is_empty() {
            write!(f, "{}", self.code)
        } else {
            write!(f, "{}: {}", self.code, self.detail)
        }
    }
}

impl std::error::Error for AppError {}

impl From<rusqlite::Error> for AppError {
    fn from(err: rusqlite::Error) -> Self {
        match &err {
            rusqlite::Error::SqliteFailure(ffi_err, _) => match ffi_err.code {
                rusqlite::ErrorCode::DatabaseBusy => Self::with_detail("db.busy", err.to_string())
                    .with_param("extended_code", ffi_err.extended_code),
                rusqlite::ErrorCode::DatabaseLocked => {
                    Self::with_detail("db.locked", err.to_string())
                        .with_param("extended_code", ffi_err.extended_code)
                }
                _ => Self::with_detail("db.error", err.to_string())
                    .with_param("extended_code", ffi_err.extended_code),
            },
            _ => Self::with_detail("db.error", err.to_string()),
        }
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        Self::with_detail("io.error", err.to_string())
    }
}

impl From<serde_json::Error> for AppError {
    fn from(err: serde_json::Error) -> Self {
        Self::with_detail("json.error", err.to_string())
    }
}

pub type AppResult<T> = Result<T, AppError>;
