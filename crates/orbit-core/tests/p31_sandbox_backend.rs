use orbit_core::{
    select_sandbox_backend, HostSandboxCapabilities, IsolationTier, SandboxPolicy,
    SandboxRuntimeBackend,
};

#[test]
fn select_sandbox_backend_prefers_firecracker_then_gvisor_then_fails_closed() {
    let mut policy = SandboxPolicy::default_container();
    policy.preferred_backend = SandboxRuntimeBackend::Auto;

    let both = HostSandboxCapabilities {
        kvm_available: true,
        firecracker_bin_available: true,
        runsc_available: true,
        oci_cli_available: true,
        wasm_enabled: true,
    };
    assert_eq!(
        select_sandbox_backend(&policy, &both).unwrap(),
        SandboxRuntimeBackend::Firecracker
    );

    let gvisor_only = HostSandboxCapabilities {
        kvm_available: false,
        firecracker_bin_available: false,
        runsc_available: true,
        oci_cli_available: true,
        wasm_enabled: true,
    };
    assert_eq!(
        select_sandbox_backend(&policy, &gvisor_only).unwrap(),
        SandboxRuntimeBackend::GvisorRunsc
    );

    // Fail closed when require_hardware_isolation == true and neither Firecracker nor gVisor exists.
    policy.require_hardware_isolation = true;
    let runc_only = HostSandboxCapabilities {
        kvm_available: false,
        firecracker_bin_available: false,
        runsc_available: false,
        oci_cli_available: true,
        wasm_enabled: true,
    };
    assert!(select_sandbox_backend(&policy, &runc_only).is_err());

    // Without require_hardware_isolation, Wasm tier auto-selects Wasm cleanly.
    let mut wasm_policy = SandboxPolicy::default_wasm();
    wasm_policy.tier = IsolationTier::Tier2Wasm;
    assert_eq!(
        select_sandbox_backend(&wasm_policy, &runc_only).unwrap(),
        SandboxRuntimeBackend::Wasm
    );
}
