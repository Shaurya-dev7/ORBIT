//! Standardized language-neutral wire error envelope for ORBIT `/v1` APIs and Local IPC.

use orbit_core::CoreError;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Machine-readable error envelope returned by all `/v1/...` HTTP endpoints and IPC `Error` frames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorResponse {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub request_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl ApiErrorResponse {
    /// Builds an [`ApiErrorResponse`] from an authoritative [`CoreError`].
    #[must_use]
    pub fn from_core(err: &CoreError, request_id: Option<Uuid>) -> Self {
        Self {
            code: err.code().to_string(),
            message: err.to_string(),
            retryable: err.is_retryable(),
            request_id,
            details: serde_json::to_value(err).ok(),
        }
    }

    /// Constructs a custom protocol-level error response.
    #[must_use]
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        retryable: bool,
        request_id: Option<Uuid>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable,
            request_id,
            details: None,
        }
    }
}
