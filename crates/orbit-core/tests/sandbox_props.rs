//! Unit tests for `orbit_core::sandbox` pure Tier 2 isolation & quota rules.

use orbit_core::{
    validate_container_mount_path, validate_sandbox_policy, Capability, CapabilityGrant,
    CapabilitySet, ComputeQuota, CoreError, GrantId, IsolationTier, SandboxPolicy, WildcardPolicy,
};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

fn fixed_time(offset_secs: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_760_000_000 + offset_secs).unwrap()
}

#[test]
fn default_sandbox_policies_are_secure_and_valid() {
    let now = fixed_time(0);
    let empty_caps = CapabilitySet::new();

    let wasm = SandboxPolicy::default_wasm();
    assert_eq!(wasm.tier, IsolationTier::Tier2Wasm);
    assert!(!wasm.quota.allow_network);
    assert!(wasm.quota.readonly_rootfs);
    assert!(validate_sandbox_policy(&wasm, &empty_caps, now).is_ok());

    let container = SandboxPolicy::default_container();
    assert_eq!(container.tier, IsolationTier::Tier2Container);
    assert!(!container.quota.allow_network);
    assert!(container.quota.readonly_rootfs);
    assert_eq!(container.quota.max_pids, Some(64));
    assert!(validate_sandbox_policy(&container, &empty_caps, now).is_ok());
}

#[test]
fn zero_quotas_and_secret_env_keys_are_rejected() {
    let now = fixed_time(0);
    let caps = CapabilitySet::new();

    let mut bad_mem = SandboxPolicy::default_wasm();
    bad_mem.quota.max_memory_bytes = 0;
    let err = validate_sandbox_policy(&bad_mem, &caps, now).unwrap_err();
    assert_eq!(err.code(), "SANDBOX_POLICY_VIOLATION");
    assert!(!err.is_retryable());

    let mut bad_wall = SandboxPolicy::default_wasm();
    bad_wall.quota.max_wall_time_ms = 0;
    assert!(matches!(
        validate_sandbox_policy(&bad_wall, &caps, now),
        Err(CoreError::SandboxPolicyViolation { .. })
    ));

    let mut bad_out = SandboxPolicy::default_wasm();
    bad_out.quota.max_output_bytes = 0;
    assert!(matches!(
        validate_sandbox_policy(&bad_out, &caps, now),
        Err(CoreError::SandboxPolicyViolation { .. })
    ));

    let mut bad_fuel = SandboxPolicy::default_wasm();
    bad_fuel.quota.max_wasm_fuel = Some(0);
    assert!(matches!(
        validate_sandbox_policy(&bad_fuel, &caps, now),
        Err(CoreError::SandboxPolicyViolation { .. })
    ));

    for secret_key in [
        "OPENAI_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
        "ORBIT_AUTH_TOKEN",
        "DB_PASSWORD",
        "GOOGLE_CREDENTIAL",
        "DATABASE_URL",
    ] {
        let mut pol = SandboxPolicy::default_container();
        pol.allowed_env_keys.push(secret_key.to_string());
        let err = validate_sandbox_policy(&pol, &caps, now).unwrap_err();
        assert_eq!(err.code(), "SANDBOX_POLICY_VIOLATION");
    }

    // Safe non-secret env key is allowed
    let mut ok_pol = SandboxPolicy::default_container();
    ok_pol.allowed_env_keys.push("LOG_LEVEL".to_string());
    assert!(validate_sandbox_policy(&ok_pol, &caps, now).is_ok());
}

#[test]
fn network_requires_active_net_egress_grant() {
    let now = fixed_time(0);
    let mut pol = SandboxPolicy {
        tier: IsolationTier::Tier2Container,
        quota: ComputeQuota {
            allow_network: true,
            ..ComputeQuota::default_container()
        },
        required_worker_tags: vec![],
        allowed_env_keys: vec![],
        ..SandboxPolicy::default_container()
    };

    let empty = CapabilitySet::new();
    assert_eq!(
        validate_sandbox_policy(&pol, &empty, now)
            .unwrap_err()
            .code(),
        "SANDBOX_POLICY_VIOLATION"
    );

    let mut with_net = CapabilitySet::new();
    let _ = with_net.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::net_egress("api.example.com", WildcardPolicy::Deny).unwrap(),
        expires_at: now + Duration::seconds(60),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    });
    assert!(validate_sandbox_policy(&pol, &with_net, now).is_ok());

    // Expired grant fails closed
    assert_eq!(
        validate_sandbox_policy(&pol, &with_net, now + Duration::seconds(120))
            .unwrap_err()
            .code(),
        "SANDBOX_POLICY_VIOLATION"
    );
    pol.quota.allow_network = false;
    assert!(validate_sandbox_policy(&pol, &empty, now).is_ok());
}

#[test]
fn dangerous_container_mount_paths_are_rejected() {
    for bad in [
        "",
        "/",
        "/etc",
        "/etc/passwd",
        "/proc",
        "/sys/fs/cgroup",
        "/var/run/docker.sock",
        "/workspace/../etc",
        "C:\\",
        "C:\\Windows\\System32",
    ] {
        let err = validate_container_mount_path(bad).unwrap_err();
        assert_eq!(
            err.code(),
            "SANDBOX_POLICY_VIOLATION",
            "path '{bad}' must be rejected"
        );
    }

    assert!(validate_container_mount_path("/workspace/input").is_ok());
    assert!(validate_container_mount_path("D:\\Projects\\ORBIT\\data").is_ok());
}

#[test]
fn strict_kernel_isolation_and_imds_blocking_enforced() {
    let now = fixed_time(0);
    let mut pol = SandboxPolicy::default_container();
    pol.strict_kernel_isolation = true;
    pol.oci_runtime = orbit_core::OciIsolationRuntime::StandardRunc;
    assert_eq!(
        validate_sandbox_policy(&pol, &CapabilitySet::new(), now)
            .unwrap_err()
            .code(),
        "SANDBOX_POLICY_VIOLATION"
    );

    pol.oci_runtime = orbit_core::OciIsolationRuntime::GVisor;
    assert!(validate_sandbox_policy(&pol, &CapabilitySet::new(), now).is_ok());

    // IMDS IP/host in egress_allowlist must be rejected when block_cloud_imds=true
    pol.quota.allow_network = true;
    pol.block_cloud_imds = true;
    pol.egress_allowlist = vec!["169.254.169.254".to_string()];
    let mut net_caps = CapabilitySet::new();
    let _ = net_caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::net_egress("api.example.com", WildcardPolicy::Deny).unwrap(),
        expires_at: now + Duration::seconds(60),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    });
    assert_eq!(
        validate_sandbox_policy(&pol, &net_caps, now)
            .unwrap_err()
            .code(),
        "SANDBOX_POLICY_VIOLATION"
    );
}

#[test]
fn expanded_mount_denylist_and_ipv4_mapped_ssrf_blocked() {
    for bad in [
        "/dev/null",
        "/run/containerd/containerd.sock",
        "/var/run/podman/podman.sock",
        "/root/.ssh",
        "/boot/vmlinuz",
    ] {
        assert_eq!(
            validate_container_mount_path(bad).unwrap_err().code(),
            "SANDBOX_POLICY_VIOLATION",
            "expected denylist rejection for {bad}"
        );
    }

    for ssrf in [
        "http://[::ffff:169.254.169.254]/latest/meta-data/",
        "http://[::ffff:127.0.0.1]:8080/admin",
        "http://[::ffff:10.0.0.1]/internal",
    ] {
        assert_eq!(
            orbit_core::validate_http_push_entrypoint(ssrf, false)
                .unwrap_err()
                .code(),
            "SANDBOX_POLICY_VIOLATION",
            "expected SSRF rejection for {ssrf}"
        );
    }
}
