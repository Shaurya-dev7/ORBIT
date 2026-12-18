//! Pure Tier 2 isolation sandbox policies, compute quotas, and mount/env validation
//! (`orbit-core`, zero I/O, zero system clock).

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::capability::{Capability, CapabilitySet};
use crate::error::CoreError;

/// Default Wasm linear memory limit (64 MiB).
pub const DEFAULT_WASM_MAX_MEMORY_BYTES: u64 = 64 * 1024 * 1024;
/// Default OCI container memory limit (256 MiB).
pub const DEFAULT_CONTAINER_MAX_MEMORY_BYTES: u64 = 256 * 1024 * 1024;
/// Default deterministic Wasm fuel ceiling.
pub const DEFAULT_WASM_MAX_FUEL: u64 = 5_000_000;
/// Default wall-clock execution limit (10 seconds).
pub const DEFAULT_SANDBOX_WALL_TIME_MS: u64 = 10_000;
/// Default container PID ceiling.
pub const DEFAULT_CONTAINER_MAX_PIDS: u32 = 64;
/// Default bounded stdout/stderr/result output limit (64 KiB).
pub const DEFAULT_SANDBOX_MAX_OUTPUT_BYTES: usize = 65_536;

const SECRET_ENV_PATTERNS: &[&str] = &[
    "KEY",
    "SECRET",
    "TOKEN",
    "PASSWORD",
    "CREDENTIAL",
    "DATABASE_URL",
];

/// Execution isolation tier enforced by ORBIT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolationTier {
    #[default]
    Tier1Process,
    Tier2Wasm,
    Tier2Container,
}

/// Resource and privilege quotas for a sandboxed execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComputeQuota {
    pub max_memory_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cpu_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_wasm_fuel: Option<u64>,
    pub max_wall_time_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_pids: Option<u32>,
    pub max_output_bytes: usize,
    #[serde(default)]
    pub allow_network: bool,
    #[serde(default = "default_readonly_rootfs")]
    pub readonly_rootfs: bool,
}

const fn default_readonly_rootfs() -> bool {
    true
}

impl ComputeQuota {
    /// Secure-by-default quota for Tier 2 Wasmtime sandboxes.
    #[must_use]
    pub const fn default_wasm() -> Self {
        Self {
            max_memory_bytes: DEFAULT_WASM_MAX_MEMORY_BYTES,
            max_cpu_millis: None,
            max_wasm_fuel: Some(DEFAULT_WASM_MAX_FUEL),
            max_wall_time_ms: DEFAULT_SANDBOX_WALL_TIME_MS,
            max_pids: None,
            max_output_bytes: DEFAULT_SANDBOX_MAX_OUTPUT_BYTES,
            allow_network: false,
            readonly_rootfs: true,
        }
    }

    /// Secure-by-default quota for Tier 2 OCI container sandboxes.
    #[must_use]
    pub const fn default_container() -> Self {
        Self {
            max_memory_bytes: DEFAULT_CONTAINER_MAX_MEMORY_BYTES,
            max_cpu_millis: Some(1000),
            max_wasm_fuel: None,
            max_wall_time_ms: DEFAULT_SANDBOX_WALL_TIME_MS,
            max_pids: Some(DEFAULT_CONTAINER_MAX_PIDS),
            max_output_bytes: DEFAULT_SANDBOX_MAX_OUTPUT_BYTES,
            allow_network: false,
            readonly_rootfs: true,
        }
    }
}

impl Default for ComputeQuota {
    fn default() -> Self {
        Self::default_wasm()
    }
}

/// Complete Tier 2 sandbox policy attached to a tool or execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub tier: IsolationTier,
    pub quota: ComputeQuota,
    #[serde(default)]
    pub required_worker_tags: Vec<String>,
    #[serde(default)]
    pub allowed_env_keys: Vec<String>,
}

impl SandboxPolicy {
    #[must_use]
    pub fn default_wasm() -> Self {
        Self {
            tier: IsolationTier::Tier2Wasm,
            quota: ComputeQuota::default_wasm(),
            required_worker_tags: Vec::new(),
            allowed_env_keys: Vec::new(),
        }
    }

    #[must_use]
    pub fn default_container() -> Self {
        Self {
            tier: IsolationTier::Tier2Container,
            quota: ComputeQuota::default_container(),
            required_worker_tags: Vec::new(),
            allowed_env_keys: Vec::new(),
        }
    }
}

impl Default for SandboxPolicy {
    fn default() -> Self {
        Self::default_wasm()
    }
}

/// Observed resource telemetry returned by a sandbox executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxExecutionMetrics {
    pub tier: IsolationTier,
    pub wall_time_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fuel_consumed: Option<u64>,
    pub timed_out: bool,
    pub quota_exceeded: bool,
}

/// Validates a [`SandboxPolicy`] against quota bounds, secret-env rules, and active network grants.
pub fn validate_sandbox_policy(
    policy: &SandboxPolicy,
    active_caps: &CapabilitySet,
    now: OffsetDateTime,
) -> Result<(), CoreError> {
    if policy.quota.max_memory_bytes == 0 {
        return Err(CoreError::SandboxPolicyViolation {
            reason: "max_memory_bytes must be > 0".to_string(),
        });
    }
    if policy.quota.max_wall_time_ms == 0 {
        return Err(CoreError::SandboxPolicyViolation {
            reason: "max_wall_time_ms must be > 0".to_string(),
        });
    }
    if policy.quota.max_output_bytes == 0 {
        return Err(CoreError::SandboxPolicyViolation {
            reason: "max_output_bytes must be > 0".to_string(),
        });
    }
    if policy.tier == IsolationTier::Tier2Wasm && policy.quota.max_wasm_fuel == Some(0) {
        return Err(CoreError::SandboxPolicyViolation {
            reason: "Tier2Wasm max_wasm_fuel must be > 0 when specified".to_string(),
        });
    }

    for env_key in &policy.allowed_env_keys {
        let upper = env_key.trim().to_ascii_uppercase();
        if upper.is_empty() {
            return Err(CoreError::SandboxPolicyViolation {
                reason: "allowed_env_keys cannot contain empty names".to_string(),
            });
        }
        if SECRET_ENV_PATTERNS.iter().any(|pat| upper.contains(pat)) {
            return Err(CoreError::SandboxPolicyViolation {
                reason: format!(
                    "secret-like environment variable '{env_key}' cannot be passed into a Tier 2 sandbox"
                ),
            });
        }
    }

    if policy.quota.allow_network {
        let has_net_grant = active_caps.grants().any(|g| {
            !g.revoked && now < g.expires_at && matches!(g.capability, Capability::NetEgress { .. })
        });
        if !has_net_grant {
            return Err(CoreError::SandboxPolicyViolation {
                reason: "allow_network=true requires an active Capability::NetEgress grant"
                    .to_string(),
            });
        }
    }

    Ok(())
}

/// Validates a host/container bind mount path, rejecting traversal, system roots, and Docker socket.
pub fn validate_container_mount_path(path: &str) -> Result<(), CoreError> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(CoreError::SandboxPolicyViolation {
            reason: "container mount path cannot be empty".to_string(),
        });
    }
    let normalized = trimmed.replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();

    if normalized.split('/').any(|seg| seg == "..") {
        return Err(CoreError::SandboxPolicyViolation {
            reason: format!("container mount path '{path}' contains '..' traversal"),
        });
    }

    let trimmed_no_trailing = lower.trim_end_matches('/');
    if trimmed_no_trailing.is_empty() || lower == "/" {
        return Err(CoreError::SandboxPolicyViolation {
            reason: format!("container mount path '{path}' targets root '/'"),
        });
    }

    for forbidden in ["/etc", "/proc", "/sys", "/var/run/docker.sock"] {
        if trimmed_no_trailing == forbidden
            || trimmed_no_trailing.starts_with(&format!("{forbidden}/"))
        {
            return Err(CoreError::SandboxPolicyViolation {
                reason: format!(
                    "container mount path '{path}' targets forbidden host path '{forbidden}'"
                ),
            });
        }
    }

    // Reject Windows drive roots (e.g. `c:`, `c:/`, `c:/windows`, `c:/windows/system32`).
    let bytes = trimmed_no_trailing.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = &trimmed_no_trailing[2..];
        if rest.is_empty()
            || rest == "/windows"
            || rest.starts_with("/windows/")
            || rest == "/system32"
            || rest.starts_with("/system32/")
        {
            return Err(CoreError::SandboxPolicyViolation {
                reason: format!(
                    "container mount path '{path}' targets forbidden Windows system root"
                ),
            });
        }
    }

    Ok(())
}
