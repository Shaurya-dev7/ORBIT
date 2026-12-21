"""Typed exception hierarchy mapped from ORBIT's `ApiErrorResponse`."""

from __future__ import annotations

from typing import Any
from uuid import UUID

from orbit_sdk.models import ApiErrorResponse


class OrbitError(Exception):
    """Base exception for all ORBIT kernel & protocol errors."""

    def __init__(
        self,
        code: str,
        message: str,
        retryable: bool = False,
        request_id: UUID | None = None,
        details: dict[str, Any] | None = None,
    ) -> None:
        super().__init__(f"[{code}] {message}")
        self.code = code
        self.message = message
        self.retryable = retryable
        self.request_id = request_id
        self.details = details


class StaleEpochError(OrbitError):
    """Raised when a zombie worker presents an outdated `attempt_epoch`."""


class BudgetExceededError(OrbitError):
    """Raised when a task/workflow/fleet budget ceiling is exhausted."""


class CapabilityDeniedError(OrbitError):
    """Raised when an operation lacks a required capability or violates attenuation."""


class BlindRetryForbiddenError(OrbitError):
    """Raised when attempting to directly retry an `outcome_unknown` side effect."""


class IdempotencyConflictError(OrbitError):
    """Raised when an idempotency key is reused with differing request payload."""


class InvalidTransitionError(OrbitError):
    """Raised on an illegal task or effect FSM transition."""


class CheckpointError(OrbitError):
    """Raised when checkpoint schema or SHA-256 integrity validation fails."""


class ReplayRecordingMissingError(OrbitError):
    """Raised when recorded replay encounters a step with no recorded checkpoint."""


class ReplayDivergenceError(OrbitError):
    """Raised when recorded replay detects a prompt/input/payload divergence."""


class ReplayNetworkForbiddenError(OrbitError):
    """Raised when outbound network calls are attempted in recorded_replay mode."""


class ReplayForkPointNotFoundError(OrbitError):
    """Raised when hybrid_fork references an unknown fork_after_step."""


class ToolDefinitionDriftError(OrbitError):
    """Raised when a tool's definition/schema changed since pinning ("rug-pull")."""


class ToolQuarantinedError(OrbitError):
    """Raised when attempting to invoke a quarantined tool."""


class TaintPolicyBlockedError(OrbitError):
    """Raised when dynamic taint tracking blocks a mutating/egress tool call."""


class ToolNotFoundError(OrbitError):
    """Raised when invoking an unregistered tool."""


class ToolSchemaValidationError(OrbitError):
    """Raised when tool arguments fail registered JSON schema validation."""


class ToolTimeoutError(OrbitError):
    """Raised when tool execution exceeds its configured timeout."""


class VelocityWatchdogTrippedError(OrbitError):
    """Raised when the progress-aware velocity watchdog pauses a spiraling task."""


class BackpressureError(OrbitError):
    """Raised when admission queue depth reaches `max_queue_depth` (HTTP 429, retryable)."""


class DagCycleDetectedError(OrbitError):
    """Raised when a submitted DAG contains a cycle or self-loop."""


class DagInvalidReferenceError(OrbitError):
    """Raised when a DAG references an unknown or invalid node key."""


class CapabilityEscalationDeniedError(OrbitError):
    """Raised when spawning a child task exceeds the parent's capability grants."""


class BarrierInvalidQuorumError(OrbitError):
    """Raised when a quorum barrier specification has invalid quorum bounds."""


class StateConflictError(OrbitError):
    """Raised on optimistic CAS mismatch or non-mergeable field collision (retryable)."""


class StateAccessDeniedError(OrbitError):
    """Raised when a principal lacks read/write ACL permission on a blackboard key."""


class StateNotFoundError(OrbitError):
    """Raised when a blackboard state key does not exist or has expired."""


class LeaseHeldError(OrbitError):
    """Raised when attempting to acquire a lease held by another active task (retryable)."""


class LeaseRequiredError(OrbitError):
    """Raised when mutating an `exclusive_lock` key without holding an active lease (retryable)."""


class LeaseNotFoundError(OrbitError):
    """Raised when renewing or releasing an unknown resource lease."""


class LeaseNotHeldError(OrbitError):
    """Raised when renewing or releasing a lease not currently held by the caller."""


class MailboxRateLimitedError(OrbitError):
    """Raised when a recipient mailbox exceeds its sliding-window rate limit (HTTP 429)."""


class MessageSchemaInvalidError(OrbitError):
    """Raised when a mailbox/pub-sub message fails JSON schema validation (HTTP 400)."""


class MessageNotFoundError(OrbitError):
    """Raised when acknowledging/nacking a non-existent message ID."""


class MessageNotDeliverableError(OrbitError):
    """Raised when delivering/acking an already acked, expired, or dead-lettered message."""


class InvalidTopicOrMailboxError(OrbitError):
    """Raised when a topic or mailbox identifier fails validation."""


class ModelNotFoundError(OrbitError):
    """Raised when a referenced model is not registered in the catalog."""


class NoEligibleModelError(OrbitError):
    """Raised when no registered model matches routing constraints and capabilities."""


class SilentDowngradeForbiddenError(OrbitError):
    """Raised when fallback would violate `allow_tier_downgrade = false`."""


class PlanNotFoundError(OrbitError):
    """Raised when a requested execution plan does not exist."""


class PlanSchemaInvalidError(OrbitError):
    """Raised when a planner LLM output is not valid JSON or violates the plan schema."""


class PlanValidationFailedError(OrbitError):
    """Raised when an untrusted execution plan fails kernel validation."""


class PlanCapabilityEscalationError(OrbitError):
    """Raised when an untrusted plan requests capabilities outside the caller ceiling."""


class PlanBudgetExceededError(OrbitError):
    """Raised when an untrusted plan's estimated cost exceeds its budget limit."""


class PlanReplanLimitExceededError(OrbitError):
    """Raised when a workflow has exhausted its bounded `max_replans` limit."""


class PlanInvalidStateError(OrbitError):
    """Raised when a plan lifecycle operation is invalid in the plan's current status."""


class VerificationFailedError(OrbitError):
    """Raised when a verification check or policy fails."""


class ContextAssemblyFailedError(OrbitError):
    """Raised when cross-model context assembly fails."""


class UnauthenticatedError(OrbitError):
    """Raised when credentials are missing, expired, or invalid."""


class PermissionDeniedError(OrbitError):
    """Raised when the caller lacks the required RBAC role."""


class TenantAccessDeniedError(OrbitError):
    """Raised when a caller attempts to access another tenant's resources."""


class TenantSuspendedError(OrbitError):
    """Raised when a tenant is suspended."""


class MutatingToolNotAllowedInBatchError(OrbitError):
    """Raised when a mutating tool is included in a parallel read-only batch (`INV-05`)."""


class InvalidToolBatchError(OrbitError):
    """Raised when a tool batch fails structural or safety validation."""


_ERROR_MAP: dict[str, type[OrbitError]] = {
    "BACKPRESSURE": BackpressureError,
    "DAG_CYCLE_DETECTED": DagCycleDetectedError,
    "DAG_INVALID_REFERENCE": DagInvalidReferenceError,
    "CAPABILITY_ESCALATION_DENIED": CapabilityEscalationDeniedError,
    "CAPABILITY_ESCALATION": CapabilityEscalationDeniedError,
    "BARRIER_INVALID_QUORUM": BarrierInvalidQuorumError,
    "STALE_EPOCH": StaleEpochError,
    "INVALID_EPOCH": StaleEpochError,
    "BUDGET_EXCEEDED": BudgetExceededError,
    "CAPABILITY_DENIED": CapabilityDeniedError,
    "CAPABILITY_CEILING_EXCEEDED": CapabilityDeniedError,
    "CAPABILITY_EXPIRED": CapabilityDeniedError,
    "CAPABILITY_REVOKED": CapabilityDeniedError,
    "BLIND_RETRY_FORBIDDEN": BlindRetryForbiddenError,
    "IDEMPOTENCY_CONFLICT": IdempotencyConflictError,
    "INVALID_TRANSITION": InvalidTransitionError,
    "INVALID_EFFECT_TRANSITION": InvalidTransitionError,
    "CHECKPOINT_INCOMPATIBLE": CheckpointError,
    "CHECKPOINT_CORRUPT": CheckpointError,
    "REPLAY_RECORDING_MISSING": ReplayRecordingMissingError,
    "REPLAY_DIVERGENCE": ReplayDivergenceError,
    "REPLAY_NETWORK_FORBIDDEN": ReplayNetworkForbiddenError,
    "REPLAY_FORK_POINT_NOT_FOUND": ReplayForkPointNotFoundError,
    "TOOL_DEFINITION_DRIFT": ToolDefinitionDriftError,
    "TOOL_QUARANTINED": ToolQuarantinedError,
    "TAINT_POLICY_BLOCKED": TaintPolicyBlockedError,
    "TOOL_NOT_FOUND": ToolNotFoundError,
    "TOOL_SCHEMA_VALIDATION_FAILED": ToolSchemaValidationError,
    "TOOL_TIMEOUT": ToolTimeoutError,
    "MUTATING_TOOL_NOT_ALLOWED_IN_BATCH": MutatingToolNotAllowedInBatchError,
    "INVALID_TOOL_BATCH": InvalidToolBatchError,
    "VELOCITY_WATCHDOG_TRIPPED": VelocityWatchdogTrippedError,
    "CONFLICT_STALE_VERSION": StateConflictError,
    "STATE_ACCESS_DENIED": StateAccessDeniedError,
    "STATE_NOT_FOUND": StateNotFoundError,
    "LEASE_HELD": LeaseHeldError,
    "LEASE_REQUIRED": LeaseRequiredError,
    "LEASE_NOT_FOUND": LeaseNotFoundError,
    "LEASE_NOT_HELD": LeaseNotHeldError,
    "MAILBOX_RATE_LIMITED": MailboxRateLimitedError,
    "MESSAGE_SCHEMA_INVALID": MessageSchemaInvalidError,
    "MESSAGE_NOT_FOUND": MessageNotFoundError,
    "MESSAGE_NOT_DELIVERABLE": MessageNotDeliverableError,
    "INVALID_TOPIC_OR_MAILBOX": InvalidTopicOrMailboxError,
    "MODEL_NOT_FOUND": ModelNotFoundError,
    "NO_ELIGIBLE_MODEL": NoEligibleModelError,
    "SILENT_DOWNGRADE_FORBIDDEN": SilentDowngradeForbiddenError,
    "PLAN_NOT_FOUND": PlanNotFoundError,
    "PLAN_SCHEMA_INVALID": PlanSchemaInvalidError,
    "PLAN_VALIDATION_FAILED": PlanValidationFailedError,
    "PLAN_CAPABILITY_ESCALATION": PlanCapabilityEscalationError,
    "PLAN_BUDGET_EXCEEDED": PlanBudgetExceededError,
    "PLAN_REPLAN_LIMIT_EXCEEDED": PlanReplanLimitExceededError,
    "PLAN_INVALID_STATE": PlanInvalidStateError,
    "VERIFICATION_FAILED": VerificationFailedError,
    "CONTEXT_ASSEMBLY_FAILED": ContextAssemblyFailedError,
    "UNAUTHENTICATED": UnauthenticatedError,
    "API_KEY_INVALID": UnauthenticatedError,
    "PERMISSION_DENIED": PermissionDeniedError,
    "TENANT_ACCESS_DENIED": TenantAccessDeniedError,
    "TENANT_SUSPENDED": TenantSuspendedError,
}


def error_from_api(err: ApiErrorResponse) -> OrbitError:
    """Maps a wire [`ApiErrorResponse`] into the corresponding [`OrbitError`] subclass."""
    cls = _ERROR_MAP.get(err.code, OrbitError)
    return cls(
        code=err.code,
        message=err.message,
        retryable=err.retryable,
        request_id=err.request_id,
        details=err.details,
    )
