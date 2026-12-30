use http::StatusCode;
use one_team_protocol::ApiErrorEnvelope;
use serde_json::{Map, Value};
use thiserror::Error;

#[derive(Debug, Error)]
#[error("{code}: {message}")]
pub struct ServerError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    pub params: Map<String, Value>,
}

impl ServerError {
    pub fn new(status: StatusCode, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            params: Map::new(),
        }
    }

    pub fn with_param(mut self, key: impl Into<String>, val: impl Into<Value>) -> Self {
        self.params.insert(key.into(), val.into());
        self
    }

    pub fn bad_request(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    pub fn unauthorized(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, code, message)
    }

    pub fn forbidden(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, code, message)
    }

    pub fn not_found(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, code, message)
    }

    pub fn too_many_requests(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, code, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "server.internal", message)
    }

    pub fn to_envelope(&self) -> ApiErrorEnvelope {
        ApiErrorEnvelope {
            code: self.code.clone(),
            message: self.message.clone(),
            params: self.params.clone(),
        }
    }
}

impl From<rusqlite::Error> for ServerError {
    fn from(err: rusqlite::Error) -> Self {
        ServerError::internal(err.to_string())
    }
}
