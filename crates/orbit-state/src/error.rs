//! Storage and artifact error types for `orbit-state`.

use orbit_core::CoreError;
use thiserror::Error;

/// Errors returned by durable state and artifact storage operations.
#[derive(Debug, Error)]
pub enum StateError {
    #[error(transparent)]
    Core(#[from] CoreError),

    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),

    #[error("migration error: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("timestamp format error: {0}")]
    Timestamp(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("invalid state: {0}")]
    InvalidState(String),

    #[error("sqlite version {found} is below required minimum {minimum}")]
    UnsupportedSqliteVersion { found: String, minimum: String },
}
