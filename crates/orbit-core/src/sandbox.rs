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

/// OCI container isolation runtime used by Tier 2 container sandboxes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OciIsolationRuntime {
    #[serde(rename = "runsc")]
    GVisor,
    #[serde(rename = "kata-runtime")]
    Kata,
    #[serde(rename = "kata-fc")]
    Firecracker,
    #[default]
    #[serde(rename = "runc")]
    StandardRunc,
}

impl OciIsolationRuntime {
    #[must_use]
    pub const fn as_docker_runtime(self) -> &'static str {
        match self {
            Self::GVisor => "runsc",
            Self::Kata => "kata-runtime",
            Self::Firecracker => "kata-fc",
            Self::StandardRunc => "runc",
        }
    }
}

/// Pluggable hardware/OS sandbox runtime backend selector (`P3.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxRuntimeBackend {
    #[default]
    Auto,
    Firecracker,
    GvisorRunsc,
    OciDefault,
    Wasm,
}

/// Detected host sandbox capabilities passed explicitly into [`select_sandbox_backend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HostSandboxCapabilities {
    pub kvm_available: bool,
    pub firecracker_bin_available: bool,
    pub runsc_available: bool,
    pub oci_cli_available: bool,
    pub wasm_enabled: bool,
}

const fn default_gateway_socket_only() -> bool {
    true
}

/// Pure deterministic selector choosing the strongest permitted sandbox backend.
pub fn select_sandbox_backend(
    policy: &SandboxPolicy,
    caps: &HostSandboxCapabilities,
) -> Result<SandboxRuntimeBackend, CoreError> {
    let fc_ok = caps.kvm_available && caps.firecracker_bin_available;
    let gvisor_ok = caps.runsc_available && caps.oci_cli_available;

    match policy.preferred_backend {
        SandboxRuntimeBackend::Firecracker => {
            if fc_ok {
                Ok(SandboxRuntimeBackend::Firecracker)
            } else {
                Err(CoreError::SandboxPolicyViolation {
                    reason:
                        "Firecracker backend requested but KVM or firecracker binary is unavailable"
                            .to_string(),
                })
            }
        }
        SandboxRuntimeBackend::GvisorRunsc => {
            if gvisor_ok {
                Ok(SandboxRuntimeBackend::GvisorRunsc)
            } else {
                Err(CoreError::SandboxPolicyViolation {
                    reason: "gVisor (runsc) backend requested but runsc or OCI CLI is unavailable"
                        .to_string(),
                })
            }
        }
        SandboxRuntimeBackend::OciDefault => {
            if policy.require_hardware_isolation {
                return Err(CoreError::SandboxPolicyViolation {
                    reason: "require_hardware_isolation forbids OciDefault (runc)".to_string(),
                });
            }
            if caps.oci_cli_available {
                Ok(SandboxRuntimeBackend::OciDefault)
            } else {
                Err(CoreError::SandboxPolicyViolation {
                    reason: "OciDefault backend requested but OCI CLI is unavailable".to_string(),
                })
            }
        }
        SandboxRuntimeBackend::Wasm => {
            if policy.require_hardware_isolation {
                return Err(CoreError::SandboxPolicyViolation {
                    reason:
                        "require_hardware_isolation requires Firecracker microVM or gVisor (runsc)"
                            .to_string(),
                });
            }
            if caps.wasm_enabled {
                Ok(SandboxRuntimeBackend::Wasm)
            } else {
                Err(CoreError::SandboxPolicyViolation {
                    reason: "Wasm backend requested but Wasmtime runtime is disabled".to_string(),
                })
            }
        }
        SandboxRuntimeBackend::Auto => {
            if policy.tier == IsolationTier::Tier2Wasm
                && !policy.require_hardware_isolation
                && caps.wasm_enabled
            {
                return Ok(SandboxRuntimeBackend::Wasm);
            }
            if fc_ok {
                return Ok(SandboxRuntimeBackend::Firecracker);
            }
            if gvisor_ok {
                return Ok(SandboxRuntimeBackend::GvisorRunsc);
            }
            if policy.require_hardware_isolation {
                return Err(CoreError::SandboxPolicyViolation {
                    reason: "require_hardware_isolation is enabled but neither Firecracker (KVM) nor gVisor (runsc) is available".to_string(),
                });
            }
            if policy.tier == IsolationTier::Tier2Wasm && caps.wasm_enabled {
                return Ok(SandboxRuntimeBackend::Wasm);
            }
            if caps.oci_cli_available {
                return Ok(SandboxRuntimeBackend::OciDefault);
            }
            if caps.wasm_enabled {
                return Ok(SandboxRuntimeBackend::Wasm);
            }
            Err(CoreError::SandboxPolicyViolation {
                reason: "no compatible Tier 2 sandbox runtime available on this host".to_string(),
            })
        }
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
    #[serde(default)]
    pub oci_runtime: OciIsolationRuntime,
    #[serde(default)]
    pub strict_kernel_isolation: bool,
    #[serde(default = "default_block_cloud_imds")]
    pub block_cloud_imds: bool,
    #[serde(default)]
    pub egress_allowlist: Vec<String>,
    #[serde(default)]
    pub preferred_backend: SandboxRuntimeBackend,
    #[serde(default)]
    pub require_hardware_isolation: bool,
    #[serde(default = "default_gateway_socket_only")]
    pub gateway_socket_only: bool,
}

const fn default_block_cloud_imds() -> bool {
    true
}

impl SandboxPolicy {
    #[must_use]
    pub fn default_wasm() -> Self {
        Self {
            tier: IsolationTier::Tier2Wasm,
            quota: ComputeQuota::default_wasm(),
            required_worker_tags: Vec::new(),
            allowed_env_keys: Vec::new(),
            oci_runtime: OciIsolationRuntime::StandardRunc,
            strict_kernel_isolation: false,
            block_cloud_imds: true,
            egress_allowlist: Vec::new(),
            preferred_backend: SandboxRuntimeBackend::Auto,
            require_hardware_isolation: false,
            gateway_socket_only: true,
        }
    }

    #[must_use]
    pub fn default_container() -> Self {
        Self {
            tier: IsolationTier::Tier2Container,
            quota: ComputeQuota::default_container(),
            required_worker_tags: Vec::new(),
            allowed_env_keys: Vec::new(),
            oci_runtime: OciIsolationRuntime::StandardRunc,
            strict_kernel_isolation: false,
            block_cloud_imds: true,
            egress_allowlist: Vec::new(),
            preferred_backend: SandboxRuntimeBackend::Auto,
            require_hardware_isolation: false,
            gateway_socket_only: true,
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

const IMDS_HOSTS: &[&str] = &[
    "169.254.169.254",
    "fd00:ec2::254",
    "169.254.170.2",
    "metadata.google.internal",
    "metadata.azure.internal",
    "100.100.100.200",
];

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

    if policy.tier == IsolationTier::Tier2Container
        && policy.strict_kernel_isolation
        && policy.oci_runtime == OciIsolationRuntime::StandardRunc
    {
        return Err(CoreError::SandboxPolicyViolation {
            reason: "strict_kernel_isolation requires gVisor (runsc), Kata (kata-runtime), or Firecracker (kata-fc); StandardRunc is forbidden".to_string(),
        });
    }

    if policy.block_cloud_imds {
        for host in &policy.egress_allowlist {
            let norm = host.trim().to_ascii_lowercase();
            if IMDS_HOSTS
                .iter()
                .any(|imds| norm == *imds || norm.contains(imds))
            {
                return Err(CoreError::SandboxPolicyViolation {
                    reason: format!(
                        "egress_allowlist entry '{host}' targets blocked cloud metadata (IMDS) endpoint"
                    ),
                });
            }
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

    for forbidden in [
        "/etc", "/proc", "/sys", "/dev", "/run", "/var/run", "/root", "/boot",
    ] {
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

/// Validates an `http_push` / serverless agent entrypoint URL against SSRF & cloud IMDS targets.
///
/// - Requires `http://` or `https://` and rejects userinfo (`@`).
/// - Always rejects cloud metadata / IMDS endpoints (`169.254.169.254`, `169.254.170.2`,
///   `fd00:ec2::254`, `metadata.google.internal`, `metadata.azure.internal`, `100.100.100.200`).
/// - Rejects loopback and private/link-local IP ranges unless `allow_loopback == true`.
pub fn validate_http_push_entrypoint(url: &str, allow_loopback: bool) -> Result<(), CoreError> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    let after_scheme = if let Some(rest) = lower.strip_prefix("https://") {
        let orig_rest = &trimmed["https://".len()..];
        let _ = rest;
        orig_rest
    } else if lower.starts_with("http://") {
        &trimmed["http://".len()..]
    } else {
        return Err(CoreError::SandboxPolicyViolation {
            reason: format!("http_push entrypoint '{url}' must start with http:// or https://"),
        });
    };

    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    if authority.is_empty() {
        return Err(CoreError::SandboxPolicyViolation {
            reason: format!("http_push entrypoint '{url}' is missing a host"),
        });
    }
    if authority.contains('@') {
        return Err(CoreError::SandboxPolicyViolation {
            reason: format!("http_push entrypoint '{url}' must not contain userinfo '@'"),
        });
    }

    let host_raw = if let Some(stripped) = authority.strip_prefix('[') {
        stripped
            .split(']')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
    } else {
        authority
            .split(':')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
    };

    if host_raw.is_empty() {
        return Err(CoreError::SandboxPolicyViolation {
            reason: format!("http_push entrypoint '{url}' has an empty host"),
        });
    }

    // Always block cloud metadata / IMDS hosts even when allow_loopback == true
    if IMDS_HOSTS
        .iter()
        .any(|imds| host_raw == *imds || host_raw.contains(imds))
    {
        return Err(CoreError::SandboxPolicyViolation {
            reason: format!(
                "http_push entrypoint '{url}' targets blocked cloud metadata (IMDS) host '{host_raw}'"
            ),
        });
    }

    if !allow_loopback {
        if host_raw == "localhost" || host_raw.ends_with(".localhost") {
            return Err(CoreError::SandboxPolicyViolation {
                reason: format!(
                    "http_push entrypoint '{url}' targets loopback host '{host_raw}' (forbidden in production)"
                ),
            });
        }
        if let Ok(ip) = host_raw.parse::<std::net::IpAddr>() {
            let canon = ip.to_canonical();
            let blocked = match canon {
                std::net::IpAddr::V4(v4) => {
                    v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified()
                }
                std::net::IpAddr::V6(v6) => {
                    v6.is_loopback()
                        || v6.is_unspecified()
                        || (v6.segments()[0] & 0xfe00) == 0xfc00
                        || (v6.segments()[0] & 0xffc0) == 0xfe80
                }
            };
            if blocked {
                return Err(CoreError::SandboxPolicyViolation {
                    reason: format!(
                        "http_push entrypoint '{url}' targets private/loopback IP '{canon}'"
                    ),
                });
            }
        }
    }

    Ok(())
}
