//! Tier 2 Isolation Sandboxes for ORBIT (`Wasmtime` + hardened OCI containers).

pub mod oci;
pub mod wasm;

use orbit_core::{CapabilitySet, CoreError, IsolationTier, SandboxExecutionMetrics, SandboxPolicy};
use time::OffsetDateTime;

pub use oci::{build_oci_run_args, OciContainerExecutor, OciContainerSpec, OciMount};
pub use wasm::WasmSandboxExecutor;

#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

impl SandboxError {
    #[must_use]
    pub fn into_core(self) -> CoreError {
        match self {
            Self::Core(c) => c,
            Self::Io(e) => CoreError::SandboxExecutionFailed {
                reason: e.to_string(),
            },
            Self::Serde(e) => CoreError::SandboxExecutionFailed {
                reason: format!("invalid sandbox JSON payload: {e}"),
            },
        }
    }
}

/// Request submitted to a [`SandboxExecutor`].
#[derive(Debug, Clone)]
pub enum SandboxPayload {
    Wasm {
        wasm_bytes: Vec<u8>,
        input_json: serde_json::Value,
    },
    Oci(OciContainerSpec),
}

#[derive(Debug, Clone)]
pub struct SandboxExecRequest {
    pub policy: SandboxPolicy,
    pub active_caps: CapabilitySet,
    pub payload: SandboxPayload,
    pub now: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct SandboxExecResult {
    pub output_json: serde_json::Value,
    pub stdout: String,
    pub stderr: String,
    pub metrics: SandboxExecutionMetrics,
}

/// Unified Tier 2 sandbox execution boundary.
#[async_trait::async_trait]
pub trait SandboxExecutor: Send + Sync {
    fn tier(&self) -> IsolationTier;
    async fn execute(&self, request: SandboxExecRequest)
        -> Result<SandboxExecResult, SandboxError>;
}
