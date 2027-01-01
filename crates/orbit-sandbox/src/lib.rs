//! Tier 2 Isolation Sandboxes for ORBIT (`Firecracker` + `gVisor runsc` + hardened OCI + `Wasmtime`).

pub mod firecracker;
pub mod oci;
pub mod wasm;
pub mod workspace;

use std::path::Path;

use orbit_core::{
    select_sandbox_backend, CapabilitySet, CoreError, HostSandboxCapabilities, IsolationTier,
    OciIsolationRuntime, SandboxExecutionMetrics, SandboxPolicy, SandboxRuntimeBackend,
};
use time::OffsetDateTime;

pub use firecracker::{
    build_firecracker_vm_config_json, build_jailer_args, FirecrackerConfig,
    FirecrackerSandboxExecutor,
};
pub use oci::{build_oci_run_args, OciContainerExecutor, OciContainerSpec, OciMount};
pub use wasm::WasmSandboxExecutor;
pub use workspace::{ScratchPatchResult, WorkspaceManifest, WorkspaceSandboxSession};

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

/// Pluggable two-tier sandbox router dispatching to Firecracker, gVisor (`runsc`), OCI, or Wasm.
pub struct TieredSandboxRouter {
    firecracker: FirecrackerSandboxExecutor,
    oci: OciContainerExecutor,
    wasm: WasmSandboxExecutor,
    caps: HostSandboxCapabilities,
}

impl TieredSandboxRouter {
    pub fn new(
        firecracker: FirecrackerSandboxExecutor,
        oci: OciContainerExecutor,
        wasm: WasmSandboxExecutor,
        caps: HostSandboxCapabilities,
    ) -> Self {
        Self {
            firecracker,
            oci,
            wasm,
            caps,
        }
    }

    pub fn detect_defaults() -> Result<Self, SandboxError> {
        let fc = FirecrackerSandboxExecutor::default();
        let oci = OciContainerExecutor::default();
        let wasm = WasmSandboxExecutor::new()?;
        let caps = HostSandboxCapabilities {
            kvm_available: cfg!(target_os = "linux") && Path::new("/dev/kvm").exists(),
            firecracker_bin_available: Path::new(&fc.config().firecracker_bin).exists(),
            runsc_available: Path::new("/usr/bin/runsc").exists()
                || Path::new("/usr/local/bin/runsc").exists(),
            oci_cli_available: which_exists("docker") || which_exists("podman"),
            wasm_enabled: true,
        };
        Ok(Self::new(fc, oci, wasm, caps))
    }

    #[must_use]
    pub fn host_capabilities(&self) -> HostSandboxCapabilities {
        self.caps
    }

    pub fn select_backend(
        &self,
        policy: &SandboxPolicy,
    ) -> Result<SandboxRuntimeBackend, CoreError> {
        select_sandbox_backend(policy, &self.caps)
    }
}

pub(crate) fn which_exists(bin: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&paths) {
        if dir.join(bin).exists() || dir.join(format!("{bin}.exe")).exists() {
            return true;
        }
    }
    false
}

#[async_trait::async_trait]
impl SandboxExecutor for TieredSandboxRouter {
    fn tier(&self) -> IsolationTier {
        IsolationTier::Tier2Container
    }

    async fn execute(
        &self,
        mut request: SandboxExecRequest,
    ) -> Result<SandboxExecResult, SandboxError> {
        let backend = self.select_backend(&request.policy)?;
        match backend {
            SandboxRuntimeBackend::Firecracker => self.firecracker.execute(request).await,
            SandboxRuntimeBackend::GvisorRunsc => {
                request.policy.oci_runtime = OciIsolationRuntime::GVisor;
                request.policy.tier = IsolationTier::Tier2Container;
                self.oci.execute(request).await
            }
            SandboxRuntimeBackend::OciDefault => {
                request.policy.tier = IsolationTier::Tier2Container;
                self.oci.execute(request).await
            }
            SandboxRuntimeBackend::Wasm | SandboxRuntimeBackend::Auto => {
                self.wasm.execute(request).await
            }
        }
    }
}
