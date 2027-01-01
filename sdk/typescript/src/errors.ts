import type { ApiErrorResponse } from "./types.js";

export class OrbitError extends Error {
  public readonly code: string;
  public readonly retryable: boolean;
  public readonly requestId?: string | null;
  public readonly details?: unknown;

  constructor(err: ApiErrorResponse) {
    super(`[${err.code}] ${err.message}`);
    this.name = "OrbitError";
    this.code = err.code;
    this.retryable = err.retryable;
    this.requestId = err.request_id ?? null;
    this.details = err.details;
  }
}

export class StaleEpochError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "StaleEpochError";
  }
}

export class BudgetExceededError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "BudgetExceededError";
  }
}

export class CapabilityDeniedError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "CapabilityDeniedError";
  }
}

export class ParameterBindingViolationError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "ParameterBindingViolationError";
  }
}

export class TaintPolicyBlockedError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "TaintPolicyBlockedError";
  }
}

export class PiiPolicyBlockedError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "PiiPolicyBlockedError";
  }
}

export class BlindRetryForbiddenError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "BlindRetryForbiddenError";
  }
}

export class BackpressureError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "BackpressureError";
  }
}

export class VerificationFailedError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "VerificationFailedError";
  }
}

export class ToolQuarantinedError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "ToolQuarantinedError";
  }
}

export class ToolDescriptionPoisonedError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "ToolDescriptionPoisonedError";
  }
}

export class ProvenancePolicyViolationError extends OrbitError {
  constructor(err: ApiErrorResponse) {
    super(err);
    this.name = "ProvenancePolicyViolationError";
  }
}

export function isApiErrorResponse(value: unknown): value is ApiErrorResponse {
  if (typeof value !== "object" || value === null) return false;
  const v = value as Record<string, unknown>;
  return (
    typeof v.code === "string" &&
    typeof v.message === "string" &&
    typeof v.retryable === "boolean"
  );
}

const ERROR_CODE_MAP: Record<string, new (err: ApiErrorResponse) => OrbitError> = {
  STALE_EPOCH: StaleEpochError,
  BUDGET_EXCEEDED: BudgetExceededError,
  CAPABILITY_DENIED: CapabilityDeniedError,
  CAPABILITY_EXPIRED: CapabilityDeniedError,
  PARAMETER_BINDING_VIOLATION: ParameterBindingViolationError,
  TAINT_POLICY_BLOCKED: TaintPolicyBlockedError,
  PII_POLICY_BLOCKED: PiiPolicyBlockedError,
  BLIND_RETRY_FORBIDDEN: BlindRetryForbiddenError,
  BACKPRESSURE: BackpressureError,
  VERIFICATION_FAILED: VerificationFailedError,
  TOOL_QUARANTINED: ToolQuarantinedError,
  TOOL_DESCRIPTION_POISONED: ToolDescriptionPoisonedError,
  PROVENANCE_POLICY_VIOLATION: ProvenancePolicyViolationError,
};

export function errorFromApi(err: ApiErrorResponse): OrbitError {
  const Cls = ERROR_CODE_MAP[err.code];
  return Cls ? new Cls(err) : new OrbitError(err);
}
