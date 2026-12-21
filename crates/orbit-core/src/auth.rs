//! Pure multi-tenancy, RBAC, and tamper-evident audit digest rules (`orbit-core`, zero I/O).

use core::fmt;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::context_builder::{sha256_bytes, sha256_hex};
use crate::error::CoreError;
use crate::ids::{AttemptEpoch, ContentDigest, TaskId};

pub const DEFAULT_TENANT_ID: &str = "default";
pub const DEFAULT_PROJECT_ID: &str = "default";
pub const WORKER_TASK_TOKEN_PREFIX: &str = "orb_wt_";

fn validate_scoped_id(raw: &str, label: &str) -> Result<String, CoreError> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 64 {
        return Err(CoreError::InvalidIdentifier {
            reason: format!("{label} must be 1..=64 characters"),
        });
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(CoreError::InvalidIdentifier {
            reason: format!("{label} '{s}' contains invalid characters (allowed: [A-Za-z0-9_-])"),
        });
    }
    Ok(s.to_string())
}

/// Validated tenant identifier (`1..=64` `[A-Za-z0-9_-]`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TenantId(String);

impl TenantId {
    pub fn new(raw: impl AsRef<str>) -> Result<Self, CoreError> {
        Ok(Self(validate_scoped_id(raw.as_ref(), "tenant_id")?))
    }

    #[must_use]
    pub fn default_tenant() -> Self {
        Self(DEFAULT_TENANT_ID.to_string())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for TenantId {
    fn default() -> Self {
        Self::default_tenant()
    }
}

impl fmt::Display for TenantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Validated project identifier (`1..=64` `[A-Za-z0-9_-]`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectId(String);

impl ProjectId {
    pub fn new(raw: impl AsRef<str>) -> Result<Self, CoreError> {
        Ok(Self(validate_scoped_id(raw.as_ref(), "project_id")?))
    }

    #[must_use]
    pub fn default_project() -> Self {
        Self(DEFAULT_PROJECT_ID.to_string())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for ProjectId {
    fn default() -> Self {
        Self::default_project()
    }
}

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Least-privilege RBAC roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admin,
    Operator,
    Developer,
    Viewer,
    Worker,
}

/// Kernel actions guarded by [`authorize_action`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthAction {
    ReadState,
    SubmitTask,
    ManageAgent,
    ApproveEffect,
    ManagePlan,
    ManageWorker,
    ManageTool,
    ManageTenant,
    ExportAudit,
    WorkerSyscall,
}

/// Authentication mechanism that produced an [`AuthPrincipal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    Local,
    ApiKey,
    OidcJwt,
}

/// Authenticated caller identity attached to every HTTP request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthPrincipal {
    pub subject: String,
    pub tenant_id: TenantId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
    pub roles: Vec<Role>,
    pub auth_method: AuthMethod,
}

impl AuthPrincipal {
    /// Local zero-config default principal (`tenant="default"`, `project="default"`, `Role::Admin`).
    #[must_use]
    pub fn local_admin() -> Self {
        Self {
            subject: "local".to_string(),
            tenant_id: TenantId::default_tenant(),
            project_id: Some(ProjectId::default_project()),
            roles: vec![Role::Admin],
            auth_method: AuthMethod::Local,
        }
    }
}

/// Operational status of a tenant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TenantStatus {
    Active,
    Suspended,
}

/// Optional per-tenant resource quotas.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TenantQuota {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_tasks: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_monthly_spend_nano_usd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_agents: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_api_keys: Option<u32>,
}

/// Durable tenant record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenantRecord {
    pub tenant_id: TenantId,
    pub display_name: String,
    pub status: TenantStatus,
    pub quota: TenantQuota,
    pub created_at: OffsetDateTime,
}

/// Checks whether `role` permits `action` under the least-privilege RBAC matrix.
#[must_use]
pub const fn role_allows(role: Role, action: AuthAction) -> bool {
    match role {
        Role::Admin => true,
        Role::Operator => matches!(
            action,
            AuthAction::ReadState
                | AuthAction::SubmitTask
                | AuthAction::ManageAgent
                | AuthAction::ManagePlan
                | AuthAction::ApproveEffect
                | AuthAction::ManageWorker
                | AuthAction::ManageTool
                | AuthAction::ExportAudit
        ),
        Role::Developer => matches!(
            action,
            AuthAction::ReadState
                | AuthAction::SubmitTask
                | AuthAction::ManageAgent
                | AuthAction::ManagePlan
        ),
        Role::Viewer => matches!(action, AuthAction::ReadState),
        Role::Worker => matches!(action, AuthAction::ReadState | AuthAction::WorkerSyscall),
    }
}

/// Enforces cross-tenant isolation and least-privilege RBAC.
///
/// Global super-admin (`Role::Admin` on `"default"`) may perform `ManageTenant` across tenants;
/// all other cross-tenant access fails closed with `CoreError::TenantAccessDenied`.
pub fn authorize_action(
    principal: &AuthPrincipal,
    target_tenant: &TenantId,
    action: AuthAction,
) -> Result<(), CoreError> {
    if &principal.tenant_id != target_tenant {
        let is_default_super_admin = principal.tenant_id.as_str() == DEFAULT_TENANT_ID
            && principal.roles.contains(&Role::Admin)
            && action == AuthAction::ManageTenant;
        if !is_default_super_admin {
            return Err(CoreError::TenantAccessDenied {
                principal_tenant: principal.tenant_id.to_string(),
                target_tenant: target_tenant.to_string(),
            });
        }
    }

    if !principal.roles.iter().any(|&r| role_allows(r, action)) {
        return Err(CoreError::PermissionDenied {
            action: format!("{action:?}"),
        });
    }

    Ok(())
}

/// Verifies that `tenant` is `TenantStatus::Active`.
pub fn verify_tenant_active(tenant: &TenantRecord) -> Result<(), CoreError> {
    if tenant.status != TenantStatus::Active {
        return Err(CoreError::TenantSuspended {
            tenant_id: tenant.tenant_id.to_string(),
        });
    }
    Ok(())
}

/// Computes a deterministic SHA-256 [`ContentDigest`] over exported JSONL audit bytes.
#[must_use]
pub fn compute_audit_bundle_digest(jsonl_bytes: &[u8]) -> ContentDigest {
    ContentDigest::new(sha256_hex(jsonl_bytes)).expect("sha256_hex returns 64 lowercase hex chars")
}

/// Computes RFC 2104 HMAC-SHA256 and returns a 64-character lowercase hex string.
#[must_use]
pub fn hmac_sha256_hex(key: &[u8], msg: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let mut k0 = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = sha256_bytes(key);
        k0[..32].copy_from_slice(&hashed);
    } else {
        k0[..key.len()].copy_from_slice(key);
    }

    let mut inner_input = Vec::with_capacity(BLOCK_SIZE + msg.len());
    for b in k0 {
        inner_input.push(b ^ 0x36);
    }
    inner_input.extend_from_slice(msg);
    let inner_hash = sha256_bytes(&inner_input);

    let mut outer_input = Vec::with_capacity(BLOCK_SIZE + 32);
    for b in k0 {
        outer_input.push(b ^ 0x5c);
    }
    outer_input.extend_from_slice(&inner_hash);
    sha256_hex(&outer_input)
}

/// Constant-time byte slice equality check.
#[must_use]
pub fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Derives a scoped per-task, per-epoch worker token (`orb_wt_<64-hex>`) using HMAC-SHA256.
#[must_use]
pub fn derive_worker_task_token(
    worker_secret: &str,
    tenant_id: &str,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
) -> String {
    let msg = format!("{tenant_id}:{task_id}:{}", attempt_epoch.as_u64());
    let mac = hmac_sha256_hex(worker_secret.as_bytes(), msg.as_bytes());
    format!("{WORKER_TASK_TOKEN_PREFIX}{mac}")
}

/// Verifies a candidate scoped worker token in constant time against `(tenant_id, task_id, attempt_epoch)`.
#[must_use]
pub fn verify_worker_task_token(
    worker_secret: &str,
    tenant_id: &str,
    task_id: TaskId,
    attempt_epoch: AttemptEpoch,
    candidate: &str,
) -> bool {
    let trimmed = candidate.trim();
    if !trimmed.starts_with(WORKER_TASK_TOKEN_PREFIX) {
        return false;
    }
    let expected = derive_worker_task_token(worker_secret, tenant_id, task_id, attempt_epoch);
    constant_time_eq_bytes(expected.as_bytes(), trimmed.as_bytes())
}
