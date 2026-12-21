//! Unit tests for `orbit_core::auth` multi-tenancy, RBAC, and audit digests.

use orbit_core::{
    authorize_action, compute_audit_bundle_digest, role_allows, verify_tenant_active, AuthAction,
    AuthMethod, AuthPrincipal, CoreError, ProjectId, Role, TenantId, TenantQuota, TenantRecord,
    TenantStatus,
};
use time::OffsetDateTime;

fn fixed_time() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_760_000_000).unwrap()
}

#[test]
fn tenant_and_project_id_validation() {
    assert!(TenantId::new("default").is_ok());
    assert!(TenantId::new("acme-corp_01").is_ok());
    assert!(ProjectId::new("proj_alpha-1").is_ok());

    for bad in ["", " ", "a b", "../etc", "a/b", &"x".repeat(65)] {
        assert_eq!(TenantId::new(bad).unwrap_err().code(), "INVALID_IDENTIFIER");
        assert_eq!(
            ProjectId::new(bad).unwrap_err().code(),
            "INVALID_IDENTIFIER"
        );
    }
}

#[test]
fn rbac_role_action_matrix_enforces_least_privilege() {
    let all_actions = [
        AuthAction::ReadState,
        AuthAction::SubmitTask,
        AuthAction::ManageAgent,
        AuthAction::ApproveEffect,
        AuthAction::ManagePlan,
        AuthAction::ManageWorker,
        AuthAction::ManageTool,
        AuthAction::ManageTenant,
        AuthAction::ExportAudit,
        AuthAction::WorkerSyscall,
    ];

    // Admin allows everything
    for a in all_actions {
        assert!(role_allows(Role::Admin, a));
    }

    // Viewer: ReadState only
    assert!(role_allows(Role::Viewer, AuthAction::ReadState));
    for a in [
        AuthAction::SubmitTask,
        AuthAction::ManageAgent,
        AuthAction::ApproveEffect,
        AuthAction::ManagePlan,
        AuthAction::ManageWorker,
        AuthAction::ManageTool,
        AuthAction::ManageTenant,
        AuthAction::ExportAudit,
        AuthAction::WorkerSyscall,
    ] {
        assert!(!role_allows(Role::Viewer, a));
    }

    // Developer: ReadState, SubmitTask, ManageAgent, ManagePlan
    for a in [
        AuthAction::ReadState,
        AuthAction::SubmitTask,
        AuthAction::ManageAgent,
        AuthAction::ManagePlan,
    ] {
        assert!(role_allows(Role::Developer, a));
    }
    for a in [
        AuthAction::ApproveEffect,
        AuthAction::ManageWorker,
        AuthAction::ManageTool,
        AuthAction::ManageTenant,
        AuthAction::ExportAudit,
        AuthAction::WorkerSyscall,
    ] {
        assert!(!role_allows(Role::Developer, a));
    }

    // Operator: Developer + ApproveEffect, ManageWorker, ManageTool, ExportAudit
    for a in [
        AuthAction::ApproveEffect,
        AuthAction::ManageWorker,
        AuthAction::ManageTool,
        AuthAction::ExportAudit,
    ] {
        assert!(role_allows(Role::Operator, a));
    }
    assert!(!role_allows(Role::Operator, AuthAction::ManageTenant));

    // Worker: ReadState + WorkerSyscall only
    assert!(role_allows(Role::Worker, AuthAction::ReadState));
    assert!(role_allows(Role::Worker, AuthAction::WorkerSyscall));
    assert!(!role_allows(Role::Worker, AuthAction::ApproveEffect));
    assert!(!role_allows(Role::Worker, AuthAction::ManageWorker));
    assert!(!role_allows(Role::Worker, AuthAction::ManageTenant));
}

#[test]
fn cross_tenant_isolation_and_suspended_tenant_checks() {
    let t_a = TenantId::new("tenant-a").unwrap();
    let t_b = TenantId::new("tenant-b").unwrap();

    let p_a = AuthPrincipal {
        subject: "alice".into(),
        tenant_id: t_a.clone(),
        project_id: None,
        roles: vec![Role::Admin],
        auth_method: AuthMethod::ApiKey,
    };

    // Same tenant succeeds
    assert!(authorize_action(&p_a, &t_a, AuthAction::ManageTenant).is_ok());

    // Cross-tenant even as Tenant A Admin is denied
    let err = authorize_action(&p_a, &t_b, AuthAction::ReadState).unwrap_err();
    assert_eq!(err.code(), "TENANT_ACCESS_DENIED");

    // Default super-admin may ManageTenant across tenants, but not ReadState on Tenant B
    let super_admin = AuthPrincipal::local_admin();
    assert!(authorize_action(&super_admin, &t_b, AuthAction::ManageTenant).is_ok());
    assert_eq!(
        authorize_action(&super_admin, &t_b, AuthAction::ReadState)
            .unwrap_err()
            .code(),
        "TENANT_ACCESS_DENIED"
    );

    // Suspended tenant fails closed
    let suspended = TenantRecord {
        tenant_id: t_b,
        display_name: "Tenant B".into(),
        status: TenantStatus::Suspended,
        quota: TenantQuota::default(),
        created_at: fixed_time(),
    };
    assert!(matches!(
        verify_tenant_active(&suspended),
        Err(CoreError::TenantSuspended { .. })
    ));
}

#[test]
fn audit_bundle_digest_is_deterministic_sha256() {
    let payload = b"{\"seq\":1}\n{\"seq\":2}\n";
    let d1 = compute_audit_bundle_digest(payload);
    let d2 = compute_audit_bundle_digest(payload);
    assert_eq!(d1, d2);
}

#[test]
fn hmac_sha256_rfc4231_and_scoped_worker_task_tokens() {
    use orbit_core::{
        constant_time_eq_bytes, derive_worker_task_token, hmac_sha256_hex,
        verify_worker_task_token, AttemptEpoch, TaskId, WORKER_TASK_TOKEN_PREFIX,
    };

    // RFC 4231 Test Case 1: Key = 20x 0x0b, Data = "Hi There"
    let key1 = [0x0bu8; 20];
    let mac1 = hmac_sha256_hex(&key1, b"Hi There");
    assert_eq!(
        mac1,
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );

    // RFC 4231 Test Case 2: Key = "Jefe", Data = "what do ya want for nothing?"
    let mac2 = hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?");
    assert_eq!(
        mac2,
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );

    // RFC 4231 Test Case 6: Key > 64 bytes (131x 0xaa)
    let key6 = [0xaau8; 131];
    let mac6 = hmac_sha256_hex(
        &key6,
        b"Test Using Larger Than Block-Size Key - Hash Key First",
    );
    assert_eq!(
        mac6,
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );

    assert!(constant_time_eq_bytes(b"abc", b"abc"));
    assert!(!constant_time_eq_bytes(b"abc", b"abd"));
    assert!(!constant_time_eq_bytes(b"abc", b"abcd"));

    let secret = "orb_ws_daemon_secret_123456";
    let task_a = TaskId::from_uuid(uuid::Uuid::new_v4());
    let task_b = TaskId::from_uuid(uuid::Uuid::new_v4());
    let epoch1 = AttemptEpoch::new(1);
    let epoch2 = AttemptEpoch::new(2);

    let tok_a1 = derive_worker_task_token(secret, "default", task_a, epoch1);
    assert!(tok_a1.starts_with(WORKER_TASK_TOKEN_PREFIX));
    assert_eq!(tok_a1.len(), WORKER_TASK_TOKEN_PREFIX.len() + 64);

    // Valid for exact (tenant, task, epoch)
    assert!(verify_worker_task_token(
        secret, "default", task_a, epoch1, &tok_a1
    ));
    // Fails for different task, epoch, tenant, secret, or raw secret
    assert!(!verify_worker_task_token(
        secret, "default", task_b, epoch1, &tok_a1
    ));
    assert!(!verify_worker_task_token(
        secret, "default", task_a, epoch2, &tok_a1
    ));
    assert!(!verify_worker_task_token(
        secret, "tenant-x", task_a, epoch1, &tok_a1
    ));
    assert!(!verify_worker_task_token(
        "wrong_secret",
        "default",
        task_a,
        epoch1,
        &tok_a1
    ));
    assert!(!verify_worker_task_token(
        secret, "default", task_a, epoch1, secret
    ));
}
