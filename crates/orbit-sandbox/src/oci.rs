//! Hardened Tier 2 OCI container runner (`docker` / `podman`).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use orbit_core::{
    validate_container_mount_path, validate_sandbox_policy, CoreError, IsolationTier,
    OciIsolationRuntime, SandboxExecutionMetrics, SandboxPolicy,
};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use uuid::Uuid;

use crate::{SandboxError, SandboxExecRequest, SandboxExecResult, SandboxExecutor, SandboxPayload};

/// Scoped bind mount into an OCI container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OciMount {
    pub host_path: String,
    pub container_path: String,
    pub read_only: bool,
}

/// Container invocation specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OciContainerSpec {
    pub image: String,
    pub command: Vec<String>,
    pub mounts: Vec<OciMount>,
    pub env: BTreeMap<String, String>,
}

/// Builds hardened `docker run` / `podman run` CLI arguments, enforcing all Tier 2 isolation flags.
pub fn build_oci_run_args(
    container_name: &str,
    spec: &OciContainerSpec,
    policy: &SandboxPolicy,
) -> Result<Vec<String>, CoreError> {
    if policy.tier != IsolationTier::Tier2Container {
        return Err(CoreError::SandboxPolicyViolation {
            reason: "OciContainerExecutor requires IsolationTier::Tier2Container".to_string(),
        });
    }
    let img_trimmed = spec.image.trim();
    if img_trimmed.is_empty()
        || img_trimmed.starts_with('-')
        || img_trimmed
            .chars()
            .any(|c| c.is_ascii_whitespace() || c.is_ascii_control())
    {
        return Err(CoreError::SandboxPolicyViolation {
            reason: format!("invalid OCI container image '{}'", spec.image),
        });
    }

    if policy.block_cloud_imds && policy.quota.allow_network {
        return Err(CoreError::SandboxPolicyViolation {
            reason: "block_cloud_imds forbids raw allow_network without an egress proxy"
                .to_string(),
        });
    }

    if policy.strict_kernel_isolation && policy.oci_runtime == OciIsolationRuntime::StandardRunc {
        return Err(CoreError::SandboxPolicyViolation {
            reason:
                "strict_kernel_isolation forbids StandardRunc; use runsc, kata-runtime, or kata-fc"
                    .to_string(),
        });
    }

    let mut args = vec![
        "run".to_string(),
        "--rm".to_string(),
        "--init".to_string(),
        "--name".to_string(),
        container_name.to_string(),
        "--ipc=none".to_string(),
        "--cap-drop=ALL".to_string(),
        "--security-opt=no-new-privileges:true".to_string(),
        "--user=65532:65532".to_string(),
        "--tmpfs=/tmp:rw,noexec,nosuid,size=16m".to_string(),
        format!("--memory={}", policy.quota.max_memory_bytes),
        format!("--memory-swap={}", policy.quota.max_memory_bytes),
    ];

    if policy.oci_runtime != OciIsolationRuntime::StandardRunc {
        args.push(format!(
            "--runtime={}",
            policy.oci_runtime.as_docker_runtime()
        ));
    }

    if !policy.quota.allow_network || policy.gateway_socket_only {
        args.push("--network=none".to_string());
    }
    if policy.block_cloud_imds {
        args.push("--add-host=metadata.google.internal:127.0.0.1".to_string());
        args.push("--add-host=metadata.azure.internal:127.0.0.1".to_string());
    }
    if policy.quota.readonly_rootfs {
        args.push("--read-only".to_string());
    }
    if let Some(cpu_millis) = policy.quota.max_cpu_millis {
        let cpus = (cpu_millis as f64) / 1000.0;
        args.push(format!("--cpus={cpus:.3}"));
    }
    let pids = policy.quota.max_pids.unwrap_or(64);
    args.push(format!("--pids-limit={pids}"));

    for m in &spec.mounts {
        let host_canon_str = match std::fs::canonicalize(&m.host_path) {
            Ok(p) => p.to_string_lossy().to_string(),
            Err(_) => m.host_path.clone(),
        };
        validate_container_mount_path(&m.host_path)?;
        validate_container_mount_path(&host_canon_str)?;
        validate_container_mount_path(&m.container_path)?;
        if m.container_path.contains(':')
            || m.container_path.contains(',')
            || host_canon_str.contains(',')
            || host_canon_str.chars().any(|c| c.is_ascii_control())
            || m.container_path.chars().any(|c| c.is_ascii_control())
        {
            return Err(CoreError::SandboxPolicyViolation {
                reason: "container mount path contains forbidden delimiter or control character"
                    .to_string(),
            });
        }
        // Reject ':' in host_path except a leading Windows drive prefix like `C:\...`
        let host_colon_ok = match host_canon_str.find(':') {
            None => true,
            Some(1) if host_canon_str.as_bytes()[0].is_ascii_alphabetic() => {
                !host_canon_str[2..].contains(':')
            }
            Some(_) => false,
        };
        if !host_colon_ok {
            return Err(CoreError::SandboxPolicyViolation {
                reason: format!("invalid ':' in host mount path '{}'", m.host_path),
            });
        }
        let ro_suffix = if m.read_only { ",readonly" } else { "" };
        args.push("--mount".to_string());
        args.push(format!(
            "type=bind,source={},target={}{ro_suffix}",
            host_canon_str, m.container_path
        ));
    }

    // Pass env var names only via `-e KEY` so values are inherited from child env,
    // never leaked into host `/proc/<pid>/cmdline`.
    for allowed_key in &policy.allowed_env_keys {
        if spec.env.contains_key(allowed_key) {
            args.push("-e".to_string());
            args.push(allowed_key.clone());
        }
    }

    args.push(img_trimmed.to_string());
    args.extend(spec.command.iter().cloned());
    Ok(args)
}

/// Executes [`OciContainerSpec`] via `docker` or `podman` (`ORBIT_OCI_RUNTIME`).
#[derive(Debug, Clone)]
pub struct OciContainerExecutor {
    runtime_bin: String,
}

impl Default for OciContainerExecutor {
    fn default() -> Self {
        let runtime_bin = std::env::var("ORBIT_OCI_RUNTIME")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "docker".to_string());
        Self { runtime_bin }
    }
}

impl OciContainerExecutor {
    #[must_use]
    pub fn new(runtime_bin: impl Into<String>) -> Self {
        Self {
            runtime_bin: runtime_bin.into(),
        }
    }

    /// Probes whether the configured OCI runtime (`docker` / `podman`) is installed and responsive.
    pub async fn is_available(&self) -> bool {
        let fut = Command::new(&self.runtime_bin)
            .arg("info")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        matches!(
            tokio::time::timeout(Duration::from_secs(2), fut).await,
            Ok(Ok(st)) if st.success()
        )
    }
}

#[async_trait::async_trait]
impl SandboxExecutor for OciContainerExecutor {
    fn tier(&self) -> IsolationTier {
        IsolationTier::Tier2Container
    }

    async fn execute(
        &self,
        request: SandboxExecRequest,
    ) -> Result<SandboxExecResult, SandboxError> {
        let mut effective_policy = request.policy.clone();
        let allow_unsafe_runc = std::env::var("ORBIT_ALLOW_UNSAFE_RUNC")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        if std::env::var("ORBIT_SANDBOX_STRICT_ISOLATION")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            || (std::env::var("ORBIT_ENV").is_ok_and(|v| v.eq_ignore_ascii_case("production"))
                && !allow_unsafe_runc)
        {
            effective_policy.strict_kernel_isolation = true;
        }
        validate_sandbox_policy(&effective_policy, &request.active_caps, request.now)?;
        let SandboxPayload::Oci(spec) = request.payload else {
            return Err(CoreError::SandboxPolicyViolation {
                reason: "OciContainerExecutor received non-OCI payload".to_string(),
            }
            .into());
        };

        let container_name = format!("orbit-sbx-{}", Uuid::new_v4());
        let args = build_oci_run_args(&container_name, &spec, &effective_policy)?;

        let mut cmd = Command::new(&self.runtime_bin);
        cmd.args(&args)
            .env_clear()
            .kill_on_drop(true)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        for key in ["PATH", "HOME", "USERPROFILE", "SYSTEMROOT", "DOCKER_HOST"] {
            if let Ok(v) = std::env::var(key) {
                cmd.env(key, v);
            }
        }
        for allowed_key in &effective_policy.allowed_env_keys {
            if let Some(val) = spec.env.get(allowed_key) {
                cmd.env(allowed_key, val);
            }
        }

        let started = Instant::now();
        let timeout = Duration::from_millis(request.policy.quota.max_wall_time_ms);
        let max_bytes = request.policy.quota.max_output_bytes;

        let mut child = cmd.spawn().map_err(|e| CoreError::SandboxUnavailable {
            reason: format!("failed to spawn OCI runtime '{}': {e}", self.runtime_bin),
        })?;
        struct ContainerCleanupGuard {
            runtime_bin: String,
            container_name: String,
            armed: bool,
        }
        impl Drop for ContainerCleanupGuard {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                let _ = std::process::Command::new(&self.runtime_bin)
                    .args(["rm", "-f", &self.container_name])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
            }
        }
        let mut cleanup_guard = ContainerCleanupGuard {
            runtime_bin: self.runtime_bin.clone(),
            container_name: container_name.clone(),
            armed: true,
        };
        let mut child_stdout = child.stdout.take();
        let mut child_stderr = child.stderr.take();

        let stdout_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(ref mut out) = child_stdout {
                let _ = out.take(max_bytes as u64 + 1).read_to_end(&mut buf).await;
            }
            buf
        });
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(ref mut err) = child_stderr {
                let _ = err.take(max_bytes as u64 + 1).read_to_end(&mut buf).await;
            }
            buf
        });

        let wait_res = tokio::time::timeout(timeout, child.wait()).await;
        cleanup_guard.armed = false;
        let wall_time_ms = started.elapsed().as_millis() as u64;

        match wait_res {
            Err(_) => {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    Command::new(&self.runtime_bin)
                        .args(["rm", "-f", &container_name])
                        .output(),
                )
                .await;
                Err(CoreError::SandboxQuotaExceeded {
                    reason: format!(
                        "OCI container exceeded wall_time_ms {}",
                        request.policy.quota.max_wall_time_ms
                    ),
                }
                .into())
            }
            Ok(Err(e)) => Err(CoreError::SandboxUnavailable {
                reason: format!("failed waiting on OCI runtime '{}': {e}", self.runtime_bin),
            }
            .into()),
            Ok(Ok(status)) => {
                let out_bytes = stdout_task.await.unwrap_or_default();
                let err_bytes = stderr_task.await.unwrap_or_default();
                let stdout = truncate_utf8(&out_bytes, max_bytes);
                let stderr = truncate_utf8(&err_bytes, max_bytes);
                let code = status.code().unwrap_or(-1);
                if code == 137 {
                    return Err(CoreError::SandboxQuotaExceeded {
                        reason: "OCI container was OOM-killed (exit code 137)".to_string(),
                    }
                    .into());
                }
                if !status.success() {
                    return Err(CoreError::SandboxExecutionFailed {
                        reason: format!("OCI container exited with status {code}: {stderr}"),
                    }
                    .into());
                }
                let output_json = serde_json::from_str(&stdout)
                    .unwrap_or_else(|_| serde_json::json!({ "stdout": stdout }));
                Ok(SandboxExecResult {
                    output_json,
                    stdout,
                    stderr,
                    metrics: SandboxExecutionMetrics {
                        tier: IsolationTier::Tier2Container,
                        wall_time_ms,
                        fuel_consumed: None,
                        timed_out: false,
                        quota_exceeded: false,
                    },
                })
            }
        }
    }
}

fn truncate_utf8(bytes: &[u8], max_bytes: usize) -> String {
    let slice = if bytes.len() > max_bytes {
        &bytes[..max_bytes]
    } else {
        bytes
    };
    String::from_utf8_lossy(slice).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::{ComputeQuota, OciIsolationRuntime};

    #[test]
    fn oci_run_args_emit_microvm_runtime_and_imds_blocks() {
        let mut policy = SandboxPolicy {
            tier: IsolationTier::Tier2Container,
            quota: ComputeQuota::default_container(),
            required_worker_tags: vec![],
            allowed_env_keys: vec![],
            oci_runtime: OciIsolationRuntime::GVisor,
            strict_kernel_isolation: true,
            block_cloud_imds: true,
            egress_allowlist: vec![],
            ..SandboxPolicy::default_container()
        };
        let spec = OciContainerSpec {
            image: "alpine:3.20".to_string(),
            command: vec!["echo".to_string(), "ok".to_string()],
            mounts: vec![],
            env: BTreeMap::new(),
        };
        let args =
            build_oci_run_args("orbit-u3-test", &spec, &policy).expect("valid strict gvisor args");
        assert!(args.contains(&"--runtime=runsc".to_string()));
        assert!(args.contains(&"--add-host=metadata.google.internal:127.0.0.1".to_string()));
        assert!(args.contains(&"--add-host=metadata.azure.internal:127.0.0.1".to_string()));

        // Strict isolation rejects bare runc
        policy.oci_runtime = OciIsolationRuntime::StandardRunc;
        assert!(build_oci_run_args("orbit-u3-test", &spec, &policy).is_err());

        // Reject CLI flag injection in image
        policy.oci_runtime = OciIsolationRuntime::GVisor;
        let bad_img = OciContainerSpec {
            image: "--privileged alpine:3.20".to_string(),
            command: vec![],
            mounts: vec![],
            env: BTreeMap::new(),
        };
        assert!(build_oci_run_args("orbit-u3-bad-img", &bad_img, &policy).is_err());

        // Reject ':' injection in bind mount paths
        let bad_mount = OciContainerSpec {
            image: "alpine:3.20".to_string(),
            command: vec![],
            mounts: vec![OciMount {
                host_path: "/tmp/work".to_string(),
                container_path: "/app:rw".to_string(),
                read_only: true,
            }],
            env: BTreeMap::new(),
        };
        assert!(build_oci_run_args("orbit-u3-bad-mnt", &bad_mount, &policy).is_err());
    }
}
