//! Machine-readable domain errors and retryability classification for `orbit-core`.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::budget::{BudgetDimension, BudgetScope};
use crate::effect::EffectStatus;
use crate::ids::{
    AgentId, AttemptEpoch, BarrierId, EffectId, GrantId, IdempotencyKey, ReservationId,
    VerificationId,
};
use crate::task_fsm::TaskState;

/// Canonical domain error type for `orbit-core`.
///
/// Every variant maps to a stable machine-readable error code (`code()`) and
/// explicit retryability classification (`is_retryable()`), per PRD Section 28.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum CoreError {
    /// Attempted a task state transition not permitted by the Section 27 FSM table.
    #[error("invalid task state transition from {from:?} to {to:?}: {reason}")]
    InvalidTransition {
        from: TaskState,
        to: TaskState,
        reason: String,
    },

    /// Request carried an `attempt_epoch` older than the task's current epoch.
    #[error("stale attempt epoch: expected {expected}, got {presented}")]
    StaleEpoch {
        expected: AttemptEpoch,
        presented: AttemptEpoch,
    },

    /// Request carried an `attempt_epoch` greater than the task's current epoch.
    #[error("invalid future attempt epoch: expected {expected}, got {presented}")]
    InvalidEpoch {
        expected: AttemptEpoch,
        presented: AttemptEpoch,
    },

    /// Monotonic `attempt_epoch` exhausted `u64::MAX`.
    #[error("attempt epoch overflow at {current}")]
    EpochOverflow { current: AttemptEpoch },

    /// Operation lacked a required capability grant.
    #[error("capability denied: {reason}")]
    CapabilityDenied { reason: String },

    /// Capability string or scope failed fail-closed normalization/validation.
    #[error("invalid capability: {reason}")]
    InvalidCapability { reason: String },

    /// Child delegation attempted to exceed parent capability scope or expiry.
    #[error("capability escalation denied: {reason}")]
    CapabilityEscalation { reason: String },

    /// Matching capability grant has expired.
    #[error("capability grant {grant_id} expired")]
    CapabilityExpired { grant_id: GrantId },

    /// Matching capability grant was explicitly revoked.
    #[error("capability grant {grant_id} was revoked")]
    CapabilityRevoked { grant_id: GrantId },

    /// Operation would exceed an atomic Fleet, Workflow, or Task budget ceiling.
    #[error(
        "budget exceeded on {scope:?} {dimension:?}: requested {requested}, available {available}"
    )]
    BudgetExceeded {
        scope: BudgetScope,
        dimension: BudgetDimension,
        requested: u64,
        available: u64,
    },

    /// Referenced budget reservation ID does not exist.
    #[error("budget reservation {reservation_id} not found")]
    BudgetReservationNotFound { reservation_id: ReservationId },

    /// Budget reservation ID collided or mismatched active reservation state.
    #[error("budget reservation {reservation_id} mismatch: {reason}")]
    BudgetReservationMismatch {
        reservation_id: ReservationId,
        reason: String,
    },

    /// Fixed-point budget arithmetic overflowed `i64::MAX` or `u64::MAX`.
    #[error("budget arithmetic overflow: {reason}")]
    BudgetOverflow { reason: String },

    /// Invalid budget threshold or limit configuration.
    #[error("invalid budget configuration: {reason}")]
    InvalidBudgetConfig { reason: String },

    /// Checkpoint schema version is incompatible with the current agent version.
    #[error("checkpoint incompatible: {reason}")]
    CheckpointIncompatible { reason: String },

    /// Checkpoint failed integrity checksum or structural validation.
    #[error("checkpoint corrupt: {reason}")]
    CheckpointCorrupt { reason: String },

    /// Optimistic concurrency version mismatch on shared state mutation.
    #[error("conflict stale version: expected {expected}, actual {actual}")]
    ConflictStaleVersion { expected: u64, actual: u64 },

    /// Provider or gateway rate limit reached; caller may retry with backoff.
    #[error("rate limited: {reason}")]
    RateLimited { reason: String },

    /// Queue or runtime watermark exceeded; caller may retry with backoff.
    #[error("backpressure: queue depth {queue_depth} reached max {max_queue_depth}")]
    Backpressure {
        queue_depth: usize,
        max_queue_depth: usize,
    },

    /// Transient persistence failure; caller may retry with backoff.
    #[error("transient store error: {reason}")]
    TransientStore { reason: String },

    /// Re-registering an existing `(agent_id, version)` with a differing specification.
    #[error("agent version conflict for {agent_id}@{version}")]
    AgentVersionConflict { agent_id: AgentId, version: String },

    /// Attempted to admit a task for an agent whose operational status is not `ACTIVE`.
    #[error("agent {agent_id} is not active (status: {status})")]
    AgentNotActive { agent_id: AgentId, status: String },

    /// Task requested capabilities exceeding the agent blueprint's capability ceiling.
    #[error("capability ceiling exceeded: {reason}")]
    CapabilityCeilingExceeded { reason: String },

    /// Reused an idempotency key with a differing request digest.
    #[error("idempotency conflict for key '{key}'")]
    IdempotencyConflict { key: IdempotencyKey },

    /// Attempted an illegal transition in the external side-effect ledger.
    #[error("invalid effect transition from {from:?} to {to:?}: {reason}")]
    InvalidEffectTransition {
        from: EffectStatus,
        to: EffectStatus,
        reason: String,
    },

    /// Attempted to directly re-execute an `OUTCOME_UNKNOWN` external side effect.
    #[error("blind retry forbidden for OUTCOME_UNKNOWN effect {effect_id}")]
    BlindRetryForbidden { effect_id: EffectId },

    /// Malformed, empty, or oversized domain identifier or digest.
    #[error("invalid identifier: {reason}")]
    InvalidIdentifier { reason: String },

    /// Recorded replay attempted a step or LLM call with no recorded checkpoint.
    #[error("replay recording missing for step '{step_key}'")]
    ReplayRecordingMissing { step_key: String },

    /// Recorded replay observed a different request/input digest than recorded.
    #[error("replay divergence at step '{step_key}': expected {expected_digest}, observed {observed_digest}")]
    ReplayDivergence {
        step_key: String,
        expected_digest: String,
        observed_digest: String,
    },

    /// Outbound network call attempted while in `recorded_replay` mode.
    #[error("outbound network calls are forbidden in recorded_replay mode")]
    ReplayNetworkForbidden,

    /// Hybrid fork requested a `fork_after_step` that does not exist in source checkpoints.
    #[error("replay fork point '{step_key}' not found in source task checkpoints")]
    ReplayForkPointNotFound { step_key: String },

    /// Requested tool is not registered in the kernel.
    #[error("tool '{tool_name}' is not registered")]
    ToolNotFound { tool_name: String },

    /// Mutating tool is forbidden inside a parallel read-only batch (`INV-05`).
    #[error("mutating tool '{tool_name}' is not allowed in a parallel read-only batch")]
    MutatingToolNotAllowedInBatch { tool_name: String },

    /// Tool batch failed structural/safety validation.
    #[error("invalid tool batch: {reason}")]
    InvalidToolBatch { reason: String },

    /// Registered tool is quarantined due to definition drift or manual intervention.
    #[error("tool '{tool_name}' is quarantined")]
    ToolQuarantined { tool_name: String },

    /// Tool definition/schema changed since registration ("rug-pull" detected).
    #[error("tool '{tool_name}' definition drift: expected {expected}, observed {observed}")]
    ToolDefinitionDrift {
        tool_name: String,
        expected: String,
        observed: String,
    },

    /// Tool arguments failed input JSON schema validation.
    #[error("tool '{tool_name}' schema validation failed: {reason}")]
    ToolSchemaValidationFailed { tool_name: String, reason: String },

    /// Dynamic taint policy blocked a tainted task from mutating or external egress.
    #[error("taint policy blocked invocation of '{tool_name}': {taint_reason}")]
    TaintPolicyBlocked {
        tool_name: String,
        taint_reason: String,
    },

    /// Tool execution exceeded its configured timeout.
    #[error("tool '{tool_name}' timed out after {timeout_ms} ms")]
    ToolTimeout { tool_name: String, timeout_ms: u64 },

    /// Progress-aware velocity watchdog paused the task due to a spiral or zero-progress stall.
    #[error("velocity watchdog tripped: {reason}")]
    VelocityWatchdogTripped { reason: String },

    /// Submitted DAG contains a self-loop or directed cycle.
    #[error("DAG cycle detected: {reason}")]
    DagCycleDetected { reason: String },

    /// Submitted DAG edge references an unknown or invalid node key.
    #[error("invalid DAG node reference: {reason}")]
    DagInvalidReference { reason: String },

    /// Referenced quorum barrier does not exist.
    #[error("barrier {barrier_id} not found")]
    BarrierNotFound { barrier_id: BarrierId },

    /// Quorum barrier specification is invalid (e.g., quorum out of bounds).
    #[error("invalid barrier quorum: {reason}")]
    BarrierInvalidQuorum { reason: String },

    /// Child task spawn attempted to escalate capabilities beyond parent grants (`INV-06`).
    #[error("capability escalation denied: {reason}")]
    CapabilityEscalationDenied { reason: String },

    /// Referenced shared blackboard key does not exist or has expired.
    #[error("state key '{key}' not found in scope '{scope}'")]
    StateNotFound { scope: String, key: String },

    /// Principal lacks read or write ACL permission for the shared state entry.
    #[error("state access denied: {reason}")]
    StateAccessDenied { reason: String },

    /// Optimistic concurrency version mismatch or structured merge field collision.
    #[error("state conflict: expected version {expected_version}, current version {current_version} ({reason})")]
    StateConflict {
        expected_version: u64,
        current_version: u64,
        reason: String,
    },

    /// Exclusive-lock write attempted without holding the active lease on the key.
    #[error("active lease required for resource '{resource_key}'")]
    LeaseRequired { resource_key: String },

    /// Requested resource lease is currently held by another active task.
    #[error(
        "lease '{resource_key}' is currently held by task {holder_task_id} until {expires_at}"
    )]
    LeaseHeld {
        resource_key: String,
        holder_task_id: crate::ids::TaskId,
        expires_at: time::OffsetDateTime,
    },

    /// Referenced resource lease does not exist.
    #[error("lease '{resource_key}' not found")]
    LeaseNotFound { resource_key: String },

    /// Caller does not hold the lease (different task/epoch or already expired).
    #[error("lease '{resource_key}' not held: {reason}")]
    LeaseNotHeld {
        resource_key: String,
        reason: String,
    },

    /// Referenced mailbox message does not exist.
    #[error("message {message_id} not found")]
    MessageNotFound { message_id: crate::ids::MessageId },

    /// Mailbox or pub-sub message payload failed JSON schema validation.
    #[error("message payload failed schema validation: {reason}")]
    MessageSchemaInvalid { reason: String },

    /// Mailbox message is in a terminal or expired state and cannot be delivered/acked.
    #[error("message {message_id} is not deliverable (status: {status})")]
    MessageNotDeliverable {
        message_id: crate::ids::MessageId,
        status: String,
    },

    /// Recipient mailbox exceeded its configured sliding-window message rate limit.
    #[error("mailbox '{mailbox}' rate limit exceeded ({limit} messages per {window_secs}s)")]
    MailboxRateLimited {
        mailbox: String,
        limit: usize,
        window_secs: i64,
    },

    /// Mailbox ID or topic name failed validation.
    #[error("invalid topic or mailbox name '{name}': {reason}")]
    InvalidTopicOrMailbox { name: String, reason: String },

    /// Referenced LLM model is not registered in the model catalog.
    #[error("model '{model_id}' not found")]
    ModelNotFound { model_id: String },

    /// No registered model satisfies the routing policy, capabilities, and health constraints.
    #[error("no eligible model: {reason}")]
    NoEligibleModel { reason: String },

    /// Fallback policy forbids silently downgrading to a lower cost/quality tier.
    #[error("silent quality downgrade forbidden from '{primary}' to '{candidate}'")]
    SilentDowngradeForbidden { primary: String, candidate: String },

    /// Referenced execution plan does not exist.
    #[error("execution plan {plan_id} not found")]
    PlanNotFound { plan_id: crate::ids::PlanId },

    /// Planner LLM output could not be parsed into a valid `ExecutionPlan` or `ReplanProposal`.
    #[error("plan schema invalid: {reason}")]
    PlanSchemaInvalid { reason: String },

    /// Untrusted plan failed structural or agent-registry validation.
    #[error("plan validation failed: {reason}")]
    PlanValidationFailed { reason: String },

    /// Untrusted plan attempted to escalate capabilities beyond the caller's ceiling (`INV-06`).
    #[error("plan capability escalation forbidden: {reason}")]
    PlanCapabilityEscalation { reason: String },

    /// Untrusted plan estimated cost exceeds the configured plan budget limit (`INV-04`).
    #[error("plan estimated cost {estimated_nano_usd} exceeds limit {limit_nano_usd}")]
    PlanBudgetExceeded {
        estimated_nano_usd: u64,
        limit_nano_usd: u64,
    },

    /// Bounded replanning limit exhausted (`replan_count >= max_replans`).
    #[error("plan replan limit exceeded ({replan_count} >= {max_replans})")]
    PlanReplanLimitExceeded { replan_count: u32, max_replans: u32 },

    /// Plan operation is illegal in the plan's current lifecycle status.
    #[error("invalid plan state: {reason}")]
    PlanInvalidState { reason: String },

    /// Verification run record not found.
    #[error("verification '{verification_id}' not found")]
    VerificationNotFound { verification_id: VerificationId },

    /// Verification check or policy failed.
    #[error("verification failed: {reason}")]
    VerificationFailed { reason: String },

    /// Cross-model context assembly failed.
    #[error("context assembly failed: {reason}")]
    ContextAssemblyFailed { reason: String },

    /// Tier 2 sandbox policy or mount/env constraint violated.
    #[error("sandbox policy violation: {reason}")]
    SandboxPolicyViolation { reason: String },

    /// Tier 2 sandbox exceeded its memory, fuel, PID, or wall-time quota.
    #[error("sandbox quota exceeded: {reason}")]
    SandboxQuotaExceeded { reason: String },

    /// Requested Tier 2 sandbox runtime (e.g. Docker/Podman) is unavailable on this host.
    #[error("sandbox unavailable: {reason}")]
    SandboxUnavailable { reason: String },

    /// Tier 2 sandbox execution trapped or exited with an error.
    #[error("sandbox execution failed: {reason}")]
    SandboxExecutionFailed { reason: String },

    /// Caller lacks valid authentication credentials.
    #[error("unauthenticated: {reason}")]
    Unauthenticated { reason: String },

    /// Caller's RBAC role does not permit the requested action.
    #[error("permission denied for action '{action}'")]
    PermissionDenied { action: String },

    /// Referenced tenant does not exist.
    #[error("tenant '{tenant_id}' not found")]
    TenantNotFound { tenant_id: String },

    /// Cross-tenant access attempted without authorization.
    #[error("tenant access denied: principal tenant '{principal_tenant}' cannot access '{target_tenant}'")]
    TenantAccessDenied {
        principal_tenant: String,
        target_tenant: String,
    },

    /// Tenant is suspended and cannot authenticate or execute work.
    #[error("tenant '{tenant_id}' is suspended")]
    TenantSuspended { tenant_id: String },

    /// Presented API key is malformed, revoked, expired, or unknown.
    #[error("api key invalid: {reason}")]
    ApiKeyInvalid { reason: String },

    /// Tool call violated a parameter binding frozen on its capability grant.
    #[error("parameter binding violation: {reason}")]
    ParameterBindingViolation { reason: String },

    /// QuarantinedReader schema or extracted output violated bounds.
    #[error("quarantine schema violation: {reason}")]
    QuarantineSchemaViolation { reason: String },

    /// Disclosed-surface lock blocked an undisclosed MCP tool.
    #[error("tool '{tool_name}' was not disclosed in this task session")]
    ToolNotDisclosed { tool_name: String },

    /// PII policy refused payload containing sensitive entities.
    #[error("PII policy blocked payload: {reason}")]
    PiiPolicyBlocked { reason: String },

    /// Commercial license token is malformed or failed Ed25519 signature verification.
    #[error("license invalid: {reason}")]
    LicenseInvalid { reason: String },

    /// Commercial license token has been explicitly revoked.
    #[error("license '{license_id}' has been revoked")]
    LicenseRevoked { license_id: String },

    /// System clock appears to have been rolled back behind watermark or issuance time.
    #[error("license '{license_id}' clock rollback detected: {detail}")]
    LicenseClockRollback { license_id: String, detail: String },

    /// Commercial license deployment binding does not match this cluster.
    #[error(
        "license '{license_id}' deployment binding mismatch: expected '{expected}', got '{actual}'"
    )]
    LicenseBindingMismatch {
        license_id: String,
        expected: String,
        actual: String,
    },

    /// Commercial license max ORBIT version ceiling exceeded.
    #[error(
        "license '{license_id}' max_orbit_version '{max_version}' exceeded by '{current_version}'"
    )]
    LicenseVersionExceeded {
        license_id: String,
        max_version: String,
        current_version: String,
    },

    /// Commercial license token has passed its expiration timestamp.
    #[error("license '{license_id}' expired at {expired_at}")]
    LicenseExpired {
        license_id: String,
        expired_at: String,
    },

    /// Requested enterprise feature requires a higher license tier.
    #[error("feature '{feature}' requires {required} license tier (current: {current})")]
    LicenseTierRequired {
        required: String,
        current: String,
        feature: String,
    },

    /// Tenant prepaid credit balance and soft grace period are both exhausted.
    #[error(
        "tenant '{tenant_id}' prepaid credits exhausted (balance: {balance_nano_usd} nano-USD)"
    )]
    TenantCreditsExhausted {
        tenant_id: String,
        balance_nano_usd: i64,
    },

    /// Hosted BYOK vault master key (`ORBIT_VAULT_MASTER_KEY`) is not configured.
    #[error("tenant BYOK vault master key is not configured")]
    VaultMasterKeyMissing,

    /// Named BYOK provider key was not found.
    #[error("provider key '{key_id}' not found")]
    ProviderKeyNotFound { key_id: String },

    /// Named BYOK provider key name collided within the same tenant.
    #[error("provider key name '{name}' already exists in this workspace")]
    ProviderKeyNameConflict { name: String },

    /// Tenant reached the maximum number of named BYOK provider keys.
    #[error("provider key limit reached (max {max_keys} per tenant)")]
    ProviderKeyLimitReached { max_keys: usize },

    /// Project was not found in the caller's tenant.
    #[error("project '{project_ref}' not found")]
    ProjectNotFound { project_ref: String },

    /// Project slug collided within the same tenant.
    #[error("project slug '{slug}' already exists in this workspace")]
    ProjectSlugConflict { slug: String },

    /// Project daily spend budget was exhausted.
    #[error(
        "project '{project_id}' daily budget exhausted (spent {daily_spent_nano_usd} / limit {daily_budget_nano_usd} nano-USD)"
    )]
    ProjectBudgetExhausted {
        project_id: String,
        daily_budget_nano_usd: i64,
        daily_spent_nano_usd: i64,
    },

    /// API key is locked to a different project than the requested `X-Orbit-Project`.
    #[error(
        "API key is scoped to project '{expected_project_id}' and cannot access '{requested_project}'"
    )]
    ProjectScopeMismatch {
        expected_project_id: String,
        requested_project: String,
    },

    /// Project cannot be deleted while tasks are still active unless `force=true`.
    #[error("project '{project_id}' still has {active_tasks} active task(s)")]
    ProjectHasActiveTasks {
        project_id: String,
        active_tasks: u64,
    },

    /// All enabled BYOK provider keys failed during failover execution.
    #[error("all {attempts} enabled provider key(s) failed: {reason}")]
    AllProvidersExhausted { attempts: usize, reason: String },

    /// Invalid input or cryptographic authentication failure.
    #[error("invalid input: {reason}")]
    InvalidInput { reason: String },

    /// Referenced coordinated workspace does not exist.
    #[error("workspace '{workspace_id}' not found")]
    WorkspaceNotFound { workspace_id: String },

    /// Optimistic workspace commit conflicted with concurrent file versions or active leases.
    #[error("workspace '{workspace_id}' conflict: {reason}")]
    WorkspaceConflicted {
        workspace_id: String,
        reason: String,
    },

    /// Workspace-relative path failed canonicalization or safety checks.
    #[error("invalid workspace path '{path}': {reason}")]
    WorkspacePathInvalid { path: String, reason: String },

    /// Strict OS-enforced workspace isolation policy rejected an unenforced sandbox tier.
    #[error("workspace enforcement required: {reason}")]
    WorkspaceEnforcementRequired { reason: String },

    /// Detected direct or out-of-band modification bypassing workspace coordination.
    #[error("workspace '{workspace_id}' bypass detected: {reason}")]
    WorkspaceBypassDetected {
        workspace_id: String,
        reason: String,
    },

    /// Task is quarantined and cannot proceed until explicitly cleared.
    #[error("task {task_id} is quarantined: {reason}")]
    TaskQuarantined {
        task_id: crate::ids::TaskId,
        reason: String,
    },

    /// Referenced signed run receipt does not exist.
    #[error("receipt '{receipt_id}' not found")]
    ReceiptNotFound { receipt_id: String },

    /// Signer failed to sign a run receipt payload.
    #[error("receipt signing failed: {reason}")]
    ReceiptSigningFailed { reason: String },

    /// Offline or online receipt verification failed.
    #[error("receipt verification failed: {reason}")]
    ReceiptVerificationFailed { reason: String },

    /// Referenced receipt signing key ID does not exist in the keyring.
    #[error("signing key '{kid}' not found")]
    SigningKeyNotFound { kid: String },

    /// Signing key has been revoked and cannot sign or satisfy strict verification.
    #[error("signing key '{kid}' is revoked: {reason}")]
    SigningKeyRevoked { kid: String, reason: String },

    /// Full recovery refused because irreversible or OUTCOME_UNKNOWN external effects exist.
    #[error("recovery blocked by irreversible external effect(s): {reason}")]
    RecoveryIrreversibleBlocked { reason: String },

    /// Selective revert conflicted with subsequent commits by sibling tasks.
    #[error("recovery dependency conflict: {reason}")]
    RecoveryDependencyConflict { reason: String },

    /// Required pre-image or base snapshot blob is missing from ArtifactStore.
    #[error("recovery snapshot missing for '{rel_path}': {reason}")]
    RecoverySnapshotMissing { rel_path: String, reason: String },

    /// No deterministic compensator contract is registered for a CompensatableSaga tool.
    #[error("saga compensator missing for tool '{tool_id}'")]
    SagaCompensatorMissing { tool_id: String },

    /// Replay workspace base tree SHA does not match the recorded commit/receipt base.
    #[error("replay workspace base mismatch: expected {expected}, actual {actual}")]
    ReplayWorkspaceBaseMismatch { expected: String, actual: String },

    /// Referenced Worker Card does not exist or is outside tenant scope.
    #[error("worker card '{card_id}' not found")]
    WorkerCardNotFound { card_id: String },

    /// Worker Card manifest failed schema, slug, mount, wildcard, or policy validation.
    #[error("worker card invalid: {reason}")]
    WorkerCardInvalid { reason: String },

    /// Submitted task expected a different content-addressed Worker Card digest.
    #[error("worker card digest mismatch: expected {expected}, actual {actual}")]
    WorkerCardDigestMismatch { expected: String, actual: String },

    /// Worker Card has been revoked and cannot be compiled into new tasks.
    #[error("worker card '{card_id}' is revoked: {reason}")]
    WorkerCardRevoked { card_id: String, reason: String },

    /// Caller requested capabilities or budget exceeding the compiled Worker Card policy.
    #[error("worker card policy violation: {reason}")]
    WorkerCardPolicyViolation { reason: String },

    /// Plane 1 worker token attempted to self-attest or approve its own release token.
    #[error("worker self-attestation forbidden: {reason}")]
    WorkerSelfAttestationForbidden { reason: String },

    /// Verifier shares the same model family as the worker being audited.
    #[error(
        "verifier same-family forbidden: worker '{worker_family}' == verifier '{verifier_family}'"
    )]
    VerifierSameFamilyForbidden {
        worker_family: String,
        verifier_family: String,
    },

    /// Zero-LLM Gatekeeper denied capability release.
    #[error("gatekeeper denied: {reason}")]
    GatekeeperDenied { reason: String },

    /// Zero-LLM Gatekeeper requires explicit non-worker human approval for this risk/tier.
    #[error("gatekeeper approval required: {reason}")]
    GatekeeperApprovalRequired { reason: String },

    /// One-shot release token is missing or cryptographically invalid.
    #[error("release token invalid: {reason}")]
    ReleaseTokenInvalid { reason: String },

    /// One-shot release token has expired.
    #[error("release token expired")]
    ReleaseTokenExpired,

    /// One-shot release token was already consumed.
    #[error("release token already consumed")]
    ReleaseTokenAlreadyConsumed,

    /// One-shot release token does not match the invoking task/epoch/card/tool/target scope.
    #[error("release token scope mismatch: {reason}")]
    ReleaseTokenScopeMismatch { reason: String },

    /// Earned autonomy hard cap forbids promoting this risk class or unverified card to Scheduled.
    #[error("autonomy hard cap violation: {reason}")]
    AutonomyHardCapViolation { reason: String },

    /// Worker Card digest is not eligible for the requested trust-tier promotion.
    #[error("autonomy promotion ineligible: {reason}")]
    AutonomyPromotionIneligible { reason: String },

    /// Stage B statistical governance requires more verified outcome evidence before promotion.
    #[error("autonomy baseline insufficient: {have} < {required} verified samples")]
    AutonomyBaselineInsufficient { have: u64, required: u64 },

    /// Trust-tier promotion or approval strictly requires an authenticated non-worker human operator.
    #[error("autonomy human approval required: {reason}")]
    AutonomyHumanApprovalRequired { reason: String },

    /// Pinned Worker Card digest on schedule no longer matches active card digest.
    #[error("schedule card digest drifted: expected {expected}, actual {actual}")]
    ScheduleCardDigestDrifted { expected: String, actual: String },

    /// Worker Card trust tier is below `scheduled` for unattended schedule dispatch.
    #[error("schedule trust tier insufficient: {reason}")]
    ScheduleTrustTierInsufficient { reason: String },

    /// Referenced Worker Card schedule does not exist or is outside tenant scope.
    #[error("schedule '{schedule_id}' not found")]
    ScheduleNotFound { schedule_id: String },
}

impl CoreError {
    /// Returns the stable, machine-readable error code defined by the ORBIT API contract.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidTransition { .. } => "INVALID_TRANSITION",
            Self::StaleEpoch { .. } => "STALE_EPOCH",
            Self::InvalidEpoch { .. } => "INVALID_EPOCH",
            Self::EpochOverflow { .. } => "EPOCH_OVERFLOW",
            Self::CapabilityDenied { .. } => "CAPABILITY_DENIED",
            Self::InvalidCapability { .. } => "INVALID_CAPABILITY",
            Self::CapabilityEscalation { .. } => "CAPABILITY_ESCALATION",
            Self::CapabilityExpired { .. } => "CAPABILITY_EXPIRED",
            Self::CapabilityRevoked { .. } => "CAPABILITY_REVOKED",
            Self::BudgetExceeded { .. } => "BUDGET_EXCEEDED",
            Self::BudgetReservationNotFound { .. } => "BUDGET_RESERVATION_NOT_FOUND",
            Self::BudgetReservationMismatch { .. } => "BUDGET_RESERVATION_MISMATCH",
            Self::BudgetOverflow { .. } => "BUDGET_OVERFLOW",
            Self::InvalidBudgetConfig { .. } => "INVALID_BUDGET_CONFIG",
            Self::CheckpointIncompatible { .. } => "CHECKPOINT_INCOMPATIBLE",
            Self::CheckpointCorrupt { .. } => "CHECKPOINT_CORRUPT",
            Self::ConflictStaleVersion { .. } => "CONFLICT_STALE_VERSION",
            Self::RateLimited { .. } => "RATE_LIMITED",
            Self::Backpressure { .. } => "BACKPRESSURE",
            Self::TransientStore { .. } => "TRANSIENT_STORE",
            Self::AgentVersionConflict { .. } => "AGENT_VERSION_CONFLICT",
            Self::AgentNotActive { .. } => "AGENT_NOT_ACTIVE",
            Self::CapabilityCeilingExceeded { .. } => "CAPABILITY_CEILING_EXCEEDED",
            Self::IdempotencyConflict { .. } => "IDEMPOTENCY_CONFLICT",
            Self::InvalidEffectTransition { .. } => "INVALID_EFFECT_TRANSITION",
            Self::BlindRetryForbidden { .. } => "BLIND_RETRY_FORBIDDEN",
            Self::InvalidIdentifier { .. } => "INVALID_IDENTIFIER",
            Self::ReplayRecordingMissing { .. } => "REPLAY_RECORDING_MISSING",
            Self::ReplayDivergence { .. } => "REPLAY_DIVERGENCE",
            Self::ReplayNetworkForbidden => "REPLAY_NETWORK_FORBIDDEN",
            Self::ReplayForkPointNotFound { .. } => "REPLAY_FORK_POINT_NOT_FOUND",
            Self::ToolNotFound { .. } => "TOOL_NOT_FOUND",
            Self::MutatingToolNotAllowedInBatch { .. } => "MUTATING_TOOL_NOT_ALLOWED_IN_BATCH",
            Self::InvalidToolBatch { .. } => "INVALID_TOOL_BATCH",
            Self::ToolQuarantined { .. } => "TOOL_QUARANTINED",
            Self::ToolDefinitionDrift { .. } => "TOOL_DEFINITION_DRIFT",
            Self::ToolSchemaValidationFailed { .. } => "TOOL_SCHEMA_VALIDATION_FAILED",
            Self::TaintPolicyBlocked { .. } => "TAINT_POLICY_BLOCKED",
            Self::ToolTimeout { .. } => "TOOL_TIMEOUT",
            Self::VelocityWatchdogTripped { .. } => "VELOCITY_WATCHDOG_TRIPPED",
            Self::DagCycleDetected { .. } => "DAG_CYCLE_DETECTED",
            Self::DagInvalidReference { .. } => "DAG_INVALID_REFERENCE",
            Self::BarrierNotFound { .. } => "BARRIER_NOT_FOUND",
            Self::BarrierInvalidQuorum { .. } => "BARRIER_INVALID_QUORUM",
            Self::CapabilityEscalationDenied { .. } => "CAPABILITY_ESCALATION_DENIED",
            Self::StateNotFound { .. } => "STATE_NOT_FOUND",
            Self::StateAccessDenied { .. } => "STATE_ACCESS_DENIED",
            Self::StateConflict { .. } => "CONFLICT_STALE_VERSION",
            Self::LeaseRequired { .. } => "LEASE_REQUIRED",
            Self::LeaseHeld { .. } => "LEASE_HELD",
            Self::LeaseNotFound { .. } => "LEASE_NOT_FOUND",
            Self::LeaseNotHeld { .. } => "LEASE_NOT_HELD",
            Self::MessageNotFound { .. } => "MESSAGE_NOT_FOUND",
            Self::MessageSchemaInvalid { .. } => "MESSAGE_SCHEMA_INVALID",
            Self::MessageNotDeliverable { .. } => "MESSAGE_NOT_DELIVERABLE",
            Self::MailboxRateLimited { .. } => "MAILBOX_RATE_LIMITED",
            Self::InvalidTopicOrMailbox { .. } => "INVALID_TOPIC_OR_MAILBOX",
            Self::ModelNotFound { .. } => "MODEL_NOT_FOUND",
            Self::NoEligibleModel { .. } => "NO_ELIGIBLE_MODEL",
            Self::SilentDowngradeForbidden { .. } => "SILENT_DOWNGRADE_FORBIDDEN",
            Self::PlanNotFound { .. } => "PLAN_NOT_FOUND",
            Self::PlanSchemaInvalid { .. } => "PLAN_SCHEMA_INVALID",
            Self::PlanValidationFailed { .. } => "PLAN_VALIDATION_FAILED",
            Self::PlanCapabilityEscalation { .. } => "PLAN_CAPABILITY_ESCALATION",
            Self::PlanBudgetExceeded { .. } => "PLAN_BUDGET_EXCEEDED",
            Self::PlanReplanLimitExceeded { .. } => "PLAN_REPLAN_LIMIT_EXCEEDED",
            Self::PlanInvalidState { .. } => "PLAN_INVALID_STATE",
            Self::VerificationNotFound { .. } => "VERIFICATION_NOT_FOUND",
            Self::VerificationFailed { .. } => "VERIFICATION_FAILED",
            Self::ContextAssemblyFailed { .. } => "CONTEXT_ASSEMBLY_FAILED",
            Self::SandboxPolicyViolation { .. } => "SANDBOX_POLICY_VIOLATION",
            Self::SandboxQuotaExceeded { .. } => "SANDBOX_QUOTA_EXCEEDED",
            Self::SandboxUnavailable { .. } => "SANDBOX_UNAVAILABLE",
            Self::SandboxExecutionFailed { .. } => "SANDBOX_EXECUTION_FAILED",
            Self::Unauthenticated { .. } => "UNAUTHENTICATED",
            Self::PermissionDenied { .. } => "PERMISSION_DENIED",
            Self::TenantNotFound { .. } => "TENANT_NOT_FOUND",
            Self::TenantAccessDenied { .. } => "TENANT_ACCESS_DENIED",
            Self::TenantSuspended { .. } => "TENANT_SUSPENDED",
            Self::ApiKeyInvalid { .. } => "API_KEY_INVALID",
            Self::ParameterBindingViolation { .. } => "PARAMETER_BINDING_VIOLATION",
            Self::QuarantineSchemaViolation { .. } => "QUARANTINE_SCHEMA_VIOLATION",
            Self::ToolNotDisclosed { .. } => "TOOL_NOT_DISCLOSED",
            Self::PiiPolicyBlocked { .. } => "PII_POLICY_BLOCKED",
            Self::LicenseInvalid { .. } => "LICENSE_INVALID",
            Self::LicenseRevoked { .. } => "LICENSE_REVOKED",
            Self::LicenseClockRollback { .. } => "LICENSE_CLOCK_ROLLBACK",
            Self::LicenseBindingMismatch { .. } => "LICENSE_BINDING_MISMATCH",
            Self::LicenseVersionExceeded { .. } => "LICENSE_VERSION_EXCEEDED",
            Self::LicenseExpired { .. } => "LICENSE_EXPIRED",
            Self::LicenseTierRequired { .. } => "LICENSE_TIER_REQUIRED",
            Self::TenantCreditsExhausted { .. } => "TENANT_CREDITS_EXHAUSTED",
            Self::VaultMasterKeyMissing => "VAULT_MASTER_KEY_MISSING",
            Self::ProviderKeyNotFound { .. } => "PROVIDER_KEY_NOT_FOUND",
            Self::ProviderKeyNameConflict { .. } => "PROVIDER_KEY_NAME_CONFLICT",
            Self::ProviderKeyLimitReached { .. } => "PROVIDER_KEY_LIMIT_REACHED",
            Self::ProjectNotFound { .. } => "PROJECT_NOT_FOUND",
            Self::ProjectSlugConflict { .. } => "PROJECT_SLUG_CONFLICT",
            Self::ProjectBudgetExhausted { .. } => "PROJECT_BUDGET_EXHAUSTED",
            Self::ProjectScopeMismatch { .. } => "PROJECT_SCOPE_MISMATCH",
            Self::ProjectHasActiveTasks { .. } => "PROJECT_HAS_ACTIVE_TASKS",
            Self::AllProvidersExhausted { .. } => "ALL_PROVIDERS_EXHAUSTED",
            Self::InvalidInput { .. } => "INVALID_INPUT",
            Self::WorkspaceNotFound { .. } => "WORKSPACE_NOT_FOUND",
            Self::WorkspaceConflicted { .. } => "WORKSPACE_CONFLICTED",
            Self::WorkspacePathInvalid { .. } => "WORKSPACE_PATH_INVALID",
            Self::WorkspaceEnforcementRequired { .. } => "WORKSPACE_ENFORCEMENT_REQUIRED",
            Self::WorkspaceBypassDetected { .. } => "WORKSPACE_BYPASS_DETECTED",
            Self::TaskQuarantined { .. } => "TASK_QUARANTINED",
            Self::ReceiptNotFound { .. } => "RECEIPT_NOT_FOUND",
            Self::ReceiptSigningFailed { .. } => "RECEIPT_SIGNING_FAILED",
            Self::ReceiptVerificationFailed { .. } => "RECEIPT_VERIFICATION_FAILED",
            Self::SigningKeyNotFound { .. } => "SIGNING_KEY_NOT_FOUND",
            Self::SigningKeyRevoked { .. } => "SIGNING_KEY_REVOKED",
            Self::RecoveryIrreversibleBlocked { .. } => "RECOVERY_IRREVERSIBLE_BLOCKED",
            Self::RecoveryDependencyConflict { .. } => "RECOVERY_DEPENDENCY_CONFLICT",
            Self::RecoverySnapshotMissing { .. } => "RECOVERY_SNAPSHOT_MISSING",
            Self::SagaCompensatorMissing { .. } => "SAGA_COMPENSATOR_MISSING",
            Self::ReplayWorkspaceBaseMismatch { .. } => "REPLAY_WORKSPACE_BASE_MISMATCH",
            Self::WorkerCardNotFound { .. } => "WORKER_CARD_NOT_FOUND",
            Self::WorkerCardInvalid { .. } => "WORKER_CARD_INVALID",
            Self::WorkerCardDigestMismatch { .. } => "WORKER_CARD_DIGEST_MISMATCH",
            Self::WorkerCardRevoked { .. } => "WORKER_CARD_REVOKED",
            Self::WorkerCardPolicyViolation { .. } => "WORKER_CARD_POLICY_VIOLATION",
            Self::WorkerSelfAttestationForbidden { .. } => "WORKER_SELF_ATTESTATION_FORBIDDEN",
            Self::VerifierSameFamilyForbidden { .. } => "VERIFIER_SAME_FAMILY_FORBIDDEN",
            Self::GatekeeperDenied { .. } => "GATEKEEPER_DENIED",
            Self::GatekeeperApprovalRequired { .. } => "GATEKEEPER_APPROVAL_REQUIRED",
            Self::ReleaseTokenInvalid { .. } => "RELEASE_TOKEN_INVALID",
            Self::ReleaseTokenExpired => "RELEASE_TOKEN_EXPIRED",
            Self::ReleaseTokenAlreadyConsumed => "RELEASE_TOKEN_ALREADY_CONSUMED",
            Self::ReleaseTokenScopeMismatch { .. } => "RELEASE_TOKEN_SCOPE_MISMATCH",
            Self::AutonomyHardCapViolation { .. } => "AUTONOMY_HARD_CAP_VIOLATION",
            Self::AutonomyPromotionIneligible { .. } => "AUTONOMY_PROMOTION_INELIGIBLE",
            Self::AutonomyBaselineInsufficient { .. } => "AUTONOMY_BASELINE_INSUFFICIENT",
            Self::AutonomyHumanApprovalRequired { .. } => "AUTONOMY_HUMAN_APPROVAL_REQUIRED",
            Self::ScheduleCardDigestDrifted { .. } => "SCHEDULE_CARD_DIGEST_DRIFTED",
            Self::ScheduleTrustTierInsufficient { .. } => "SCHEDULE_TRUST_TIER_INSUFFICIENT",
            Self::ScheduleNotFound { .. } => "SCHEDULE_NOT_FOUND",
        }
    }

    /// Returns `true` for transient/retryable infrastructure errors, `false` for
    /// terminal, fencing, policy, or client contract errors.
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. }
                | Self::Backpressure { .. }
                | Self::TransientStore { .. }
                | Self::StateConflict { .. }
                | Self::LeaseRequired { .. }
                | Self::LeaseHeld { .. }
                | Self::MailboxRateLimited { .. }
                | Self::WorkspaceConflicted { .. }
        )
    }
}
