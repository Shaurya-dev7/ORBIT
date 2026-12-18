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
    assert_eq!(d1.as_str().len(), 64);
    assert_ne!(d1, compute_audit_bundle_digest(b"{\"seq\":1}\n"));
}
