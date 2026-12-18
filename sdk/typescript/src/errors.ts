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

export function isApiErrorResponse(value: unknown): value is ApiErrorResponse {
  if (typeof value !== "object" || value === null) return false;
  const v = value as Record<string, unknown>;
  return (
    typeof v.code === "string" &&
    typeof v.message === "string" &&
    typeof v.retryable === "boolean"
  );
}

export function errorFromApi(err: ApiErrorResponse): OrbitError {
  return new OrbitError(err);
}
