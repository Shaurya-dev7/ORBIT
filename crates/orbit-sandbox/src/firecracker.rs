//! Pluggable Firecracker microVM Tier 2 Hardware Sandbox Backend (`P3.1`).
//!
//! Configures isolated guest kernel + read-only rootfs + bounded vCPU/RAM with zero
//! raw host network interfaces when `gateway_socket_only` or `!allow_network` is set
//! (exposing ONLY ORBIT's authenticated gateway `vsock`/UDS channel).

use std::path::Path;

use orbit_core::{validate_sandbox_policy, CoreError, IsolationTier};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{SandboxError, SandboxExecRequest, SandboxExecResult, SandboxExecutor};

const FORBIDDEN_SECRET_PATTERNS: &[&str] = &[
    "_API_KEY",
    "_SECRET",
    "_TOKEN",
    "DATABASE_URL",
    "PASSWORD",
    "CREDENTIAL",
];

/// Configuration for [`FirecrackerSandboxExecutor`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirecrackerConfig {
    pub firecracker_bin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jailer_bin: Option<String>,
    pub kernel_image_path: String,
    pub rootfs_path: String,
    pub vcpu_count: u8,
    pub mem_size_mib: u32,
    pub vsock_cid: u32,
    pub gateway_uds_path: String,
    #[serde(default = "default_true")]
    pub block_cloud_imds: bool,
    #[serde(default = "default_true")]
    pub gateway_socket_only: bool,
}

const fn default_true() -> bool {
    true
}

impl Default for FirecrackerConfig {
    fn default() -> Self {
        Self {
            firecracker_bin: "/usr/bin/firecracker".to_string(),
            jailer_bin: Some("/usr/bin/jailer".to_string()),
            kernel_image_path: "/var/lib/orbit/firecracker/vmlinux".to_string(),
            rootfs_path: "/var/lib/orbit/firecracker/rootfs.ext4".to_string(),
            vcpu_count: 1,
            mem_size_mib: 256,
            vsock_cid: 3,
            gateway_uds_path: "/run/orbit/gateway.sock".to_string(),
            block_cloud_imds: true,
            gateway_socket_only: true,
        }
    }
}

fn validate_safe_path(label: &str, raw: &str) -> Result<(), CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::SandboxPolicyViolation {
            reason: format!("Firecracker {label} cannot be empty"),
        });
    }
    if trimmed.replace('\\', "/").split('/').any(|seg| seg == "..") {
        return Err(CoreError::SandboxPolicyViolation {
            reason: format!("Firecracker {label} '{raw}' contains '..' traversal"),
        });
    }
    Ok(())
}

/// Deterministically builds a Firecracker microVM JSON config enforcing hypervisor isolation.
pub fn build_firecracker_vm_config_json(
    req: &SandboxExecRequest,
    cfg: &FirecrackerConfig,
) -> Result<Value, SandboxError> {
    validate_sandbox_policy(&req.policy, &req.active_caps, req.now)?;
    validate_safe_path("kernel_image_path", &cfg.kernel_image_path)?;
    validate_safe_path("rootfs_path", &cfg.rootfs_path)?;
    validate_safe_path("gateway_uds_path", &cfg.gateway_uds_path)?;

    if cfg.vcpu_count == 0 || cfg.mem_size_mib < 64 {
        return Err(CoreError::SandboxPolicyViolation {
            reason: "Firecracker vcpu_count must be >= 1 and mem_size_mib >= 64".to_string(),
        }
        .into());
    }

    for env_key in &req.policy.allowed_env_keys {
        let upper = env_key.trim().to_ascii_uppercase();
        if FORBIDDEN_SECRET_PATTERNS.iter().any(|p| upper.contains(p)) {
            return Err(CoreError::SandboxPolicyViolation {
                reason: format!(
                    "secret-like env key '{env_key}' is forbidden in Firecracker microVM"
                ),
            }
            .into());
        }
    }

    let max_mem_mib =
        ((req.policy.quota.max_memory_bytes / (1024 * 1024)).max(64) as u32).min(cfg.mem_size_mib);

    let mut vm_cfg = json!({
        "boot-source": {
            "kernel_image_path": cfg.kernel_image_path,
            "boot_args": "console=ttyS0 reboot=k panic=1 pci=off"
        },
        "drives": [
            {
                "drive_id": "rootfs",
                "path_on_host": cfg.rootfs_path,
                "is_root_device": true,
                "is_read_only": req.policy.quota.readonly_rootfs
            }
        ],
        "machine-config": {
            "vcpu_count": cfg.vcpu_count,
            "mem_size_mib": max_mem_mib,
            "smt": false
        },
        "vsock": {
            "vsock_id": "orbit_gw",
            "guest_cid": cfg.vsock_cid.max(3),
            "uds_path": cfg.gateway_uds_path
        },
        "network-interfaces": []
    });

    let _ = (cfg.block_cloud_imds, cfg.gateway_socket_only, &req.policy);
    if !req.policy.quota.allow_network
        || req.policy.gateway_socket_only
        || cfg.gateway_socket_only
        || cfg.block_cloud_imds
    {
        // Zero raw host NICs: guest can only communicate over authenticated gateway vsock/UDS.
        vm_cfg["network-interfaces"] = json!([]);
    }

    Ok(vm_cfg)
}

/// Builds deterministic Firecracker `jailer` CLI arguments for non-root chroot isolation.
pub fn build_jailer_args(vm_id: &str, cfg: &FirecrackerConfig) -> Result<Vec<String>, CoreError> {
    if vm_id.trim().is_empty()
        || vm_id
            .chars()
            .any(|c| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
    {
        return Err(CoreError::SandboxPolicyViolation {
            reason: format!("invalid Firecracker vm_id '{vm_id}'"),
        });
    }
    Ok(vec![
        "--id".to_string(),
        vm_id.to_string(),
        "--exec-file".to_string(),
        cfg.firecracker_bin.clone(),
        "--uid".to_string(),
        "65532".to_string(),
        "--gid".to_string(),
        "65532".to_string(),
        "--chroot-base-dir".to_string(),
        "/srv/jailer".to_string(),
    ])
}

/// Firecracker microVM hardware-isolated sandbox executor.
#[derive(Debug, Clone, Default)]
pub struct FirecrackerSandboxExecutor {
    config: FirecrackerConfig,
}

impl FirecrackerSandboxExecutor {
    #[must_use]
    pub fn new(config: FirecrackerConfig) -> Self {
        Self { config }
    }

    #[must_use]
    pub fn config(&self) -> &FirecrackerConfig {
        &self.config
    }

    #[must_use]
    pub fn is_host_supported(&self) -> bool {
        cfg!(target_os = "linux")
            && Path::new("/dev/kvm").exists()
            && Path::new(&self.config.firecracker_bin).exists()
    }
}

#[async_trait::async_trait]
impl SandboxExecutor for FirecrackerSandboxExecutor {
    fn tier(&self) -> IsolationTier {
        IsolationTier::Tier2Container
    }

    async fn execute(
        &self,
        request: SandboxExecRequest,
    ) -> Result<SandboxExecResult, SandboxError> {
        let _vm_cfg = build_firecracker_vm_config_json(&request, &self.config)?;
        if !self.is_host_supported() {
            return Err(CoreError::SandboxPolicyViolation {
                reason: "Firecracker microVM backend unavailable on this host (requires Linux /dev/kvm + firecracker binary)".to_string(),
            }
            .into());
        }
        Err(CoreError::SandboxExecutionFailed {
            reason: "Firecracker microVM host kernel/rootfs image launch requires provisioned Linux runner".to_string(),
        }
        .into())
    }
}
