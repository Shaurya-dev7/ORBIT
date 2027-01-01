use std::collections::BTreeMap;

use orbit_core::{
    CapabilitySet, HostSandboxCapabilities, IsolationTier, OciIsolationRuntime, SandboxPolicy,
    SandboxRuntimeBackend,
};
use orbit_sandbox::{
    build_firecracker_vm_config_json, build_jailer_args, build_oci_run_args, FirecrackerConfig,
    FirecrackerSandboxExecutor, OciContainerExecutor, OciContainerSpec, SandboxExecRequest,
    SandboxPayload, TieredSandboxRouter, WasmSandboxExecutor,
};
use time::OffsetDateTime;

#[test]
fn firecracker_config_has_zero_host_nics_and_rejects_secrets_and_traversal() {
    let now = OffsetDateTime::UNIX_EPOCH;
    let policy = SandboxPolicy::default_container();
    let cfg = FirecrackerConfig::default();
    let req = SandboxExecRequest {
        policy: policy.clone(),
        active_caps: CapabilitySet::new(),
        payload: SandboxPayload::Wasm {
            wasm_bytes: vec![],
            input_json: serde_json::json!({}),
        },
        now,
    };

    let vm = build_firecracker_vm_config_json(&req, &cfg).expect("valid vm config");
    assert_eq!(vm["network-interfaces"].as_array().unwrap().len(), 0);
    assert_eq!(vm["vsock"]["uds_path"], cfg.gateway_uds_path);
    assert_eq!(vm["drives"][0]["is_read_only"], true);

    let jailer = build_jailer_args("vm-safe-01", &cfg).expect("valid jailer args");
    assert!(jailer.contains(&"--uid".to_string()));
    assert!(build_jailer_args("bad/id", &cfg).is_err());

    // Reject secret env key.
    let mut bad_policy = policy.clone();
    bad_policy.allowed_env_keys.push("OPENAI_API_KEY".into());
    let bad_req = SandboxExecRequest {
        policy: bad_policy,
        active_caps: CapabilitySet::new(),
        payload: req.payload.clone(),
        now,
    };
    assert!(build_firecracker_vm_config_json(&bad_req, &cfg).is_err());

    // Reject path traversal.
    let mut bad_cfg = cfg;
    bad_cfg.rootfs_path = "/var/lib/../etc/shadow".into();
    assert!(build_firecracker_vm_config_json(&req, &bad_cfg).is_err());
}

#[test]
fn oci_gvisor_args_include_runsc_network_none_and_imds_block() {
    let mut policy = SandboxPolicy::default_container();
    policy.oci_runtime = OciIsolationRuntime::GVisor;
    policy.block_cloud_imds = true;
    policy.gateway_socket_only = true;
    let spec = OciContainerSpec {
        image: "alpine:3.20".into(),
        command: vec!["echo".into(), "ok".into()],
        mounts: vec![],
        env: BTreeMap::new(),
    };

    let args = build_oci_run_args("orbit-test", &spec, &policy).expect("oci args");
    assert!(args.contains(&"--runtime=runsc".to_string()));
    assert!(args.contains(&"--network=none".to_string()));
    assert!(args.contains(&"--read-only".to_string()));
    assert!(args.contains(&"--cap-drop=ALL".to_string()));
    assert!(args.contains(&"--security-opt=no-new-privileges:true".to_string()));
    assert!(args.contains(&"--add-host=metadata.google.internal:127.0.0.1".to_string()));
}

#[test]
fn tiered_router_selects_expected_backend() {
    let router = TieredSandboxRouter::new(
        FirecrackerSandboxExecutor::default(),
        OciContainerExecutor::default(),
        WasmSandboxExecutor::new().expect("wasm"),
        HostSandboxCapabilities {
            kvm_available: false,
            firecracker_bin_available: false,
            runsc_available: false,
            oci_cli_available: false,
            wasm_enabled: true,
        },
    );
    let wasm_pol = SandboxPolicy::default_wasm();
    assert_eq!(wasm_pol.tier, IsolationTier::Tier2Wasm);
    assert_eq!(
        router.select_backend(&wasm_pol).unwrap(),
        SandboxRuntimeBackend::Wasm
    );

    let mut hw_pol = SandboxPolicy::default_container();
    hw_pol.require_hardware_isolation = true;
    assert!(router.select_backend(&hw_pol).is_err());
}
