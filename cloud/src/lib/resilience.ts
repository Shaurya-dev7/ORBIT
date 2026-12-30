export type CircuitState = "closed" | "open" | "half-open";

export interface CircuitBreakerOptions {
  failureThreshold?: number;
  cooldownMs?: number;
  now?: () => number;
}

const TRANSIENT_HTTP_STATUSES = new Set([429, 502, 503, 504]);
const TRANSIENT_ERROR_CODES = new Set(["LOCAL_BFF_STARTING", "BAD_GATEWAY"]);
const DEFAULT_BACKOFF_SCHEDULE_MS = [300, 800, 1800, 4000] as const;
const DEFAULT_TIMEOUT_MS = 12_000;
const SWR_KEY_PREFIX = "orbit.swr.v1:";

/**
 * Determines whether a failed request is transient and safe to retry.
 * Never treats an intentional caller-initiated abort as transient.
 */
export function isTransientFailure(
  status: number,
  code?: string,
  err?: unknown,
  callerSignal?: AbortSignal,
): boolean {
  if (callerSignal?.aborted) {
    return false;
  }

  if (TRANSIENT_HTTP_STATUSES.has(status)) {
    return true;
  }

  if (code && TRANSIENT_ERROR_CODES.has(code)) {
    return true;
  }

  if (err instanceof TypeError) {
    return true;
  }

  if (
    typeof err === "object" &&
    err !== null &&
    "name" in err &&
    (err as { name?: unknown }).name === "AbortError"
  ) {
    return true;
  }

  return false;
}

/**
 * Lightweight client-side circuit breaker (Closed -> Open -> Half-Open).
 */
export class CircuitBreaker {
  private readonly failureThreshold: number;
  private readonly cooldownMs: number;
  private readonly now: () => number;

  private state: CircuitState = "closed";
  private consecutiveFailures = 0;
  private openedAt = 0;
  private halfOpenProbeInFlight = false;

  constructor(opts: CircuitBreakerOptions = {}) {
    this.failureThreshold = Math.max(1, opts.failureThreshold ?? 3);
    this.cooldownMs = Math.max(100, opts.cooldownMs ?? 8000);
    this.now = opts.now ?? (() => Date.now());
  }

  getState(): CircuitState {
    if (this.state === "open" && this.now() - this.openedAt >= this.cooldownMs) {
      this.state = "half-open";
      this.halfOpenProbeInFlight = false;
    }
    return this.state;
  }

  canAttempt(): boolean {
    const current = this.getState();
    if (current === "closed") {
      return true;
    }
    if (current === "half-open") {
      if (this.halfOpenProbeInFlight) {
        return false;
      }
      this.halfOpenProbeInFlight = true;
      return true;
    }
    return false;
  }

  recordSuccess(): void {
    this.state = "closed";
    this.consecutiveFailures = 0;
    this.openedAt = 0;
    this.halfOpenProbeInFlight = false;
  }

  recordFailure(): void {
    this.halfOpenProbeInFlight = false;
    this.consecutiveFailures += 1;
    if (this.state === "half-open" || this.consecutiveFailures >= this.failureThreshold) {
      this.state = "open";
      this.openedAt = this.now();
    }
  }

  reset(): void {
    this.state = "closed";
    this.consecutiveFailures = 0;
    this.openedAt = 0;
    this.halfOpenProbeInFlight = false;
  }
}

export interface RetryOptions {
  maxRetries?: number;
  baseDelaysMs?: readonly number[];
  timeoutMs?: number;
  signal?: AbortSignal;
  circuitBreaker?: CircuitBreaker;
  shouldRetry?: (err: unknown, attempt: number) => boolean;
}

function parseRetryAfterMs(err: unknown): number | null {
  if (typeof err !== "object" || err === null) {
    return null;
  }

  const record = err as Record<string, unknown>;
  if (typeof record.retryAfterMs === "number" && Number.isFinite(record.retryAfterMs)) {
    return Math.max(0, record.retryAfterMs);
  }

  let rawHeader: string | null = null;
  if (typeof record.retryAfter === "string") {
    rawHeader = record.retryAfter;
  } else if (typeof record.retryAfter === "number" && Number.isFinite(record.retryAfter)) {
    return Math.max(0, record.retryAfter * 1000);
  } else if (
    record.headers &&
    typeof (record.headers as { get?: unknown }).get === "function"
  ) {
    rawHeader = (record.headers as { get: (name: string) => string | null }).get("retry-after");
  }

  if (!rawHeader) {
    return null;
  }

  const seconds = Number(rawHeader);
  if (Number.isFinite(seconds) && seconds >= 0) {
    return Math.round(seconds * 1000);
  }

  const dateMs = Date.parse(rawHeader);
  if (!Number.isNaN(dateMs)) {
    return Math.max(0, dateMs - Date.now());
  }

  return null;
}

function extractStatusAndCode(err: unknown): { status: number; code?: string } {
  if (typeof err !== "object" || err === null) {
    return { status: 0 };
  }
  const record = err as Record<string, unknown>;
  const status = typeof record.status === "number" ? record.status : 0;
  const code =
    typeof record.code === "string"
      ? record.code
      : typeof record.error === "string"
        ? record.error
        : undefined;
  return { status, code };
}

function createAbortError(message = "Aborted"): Error {
  if (typeof DOMException !== "undefined") {
    return new DOMException(message, "AbortError");
  }
  const err = new Error(message);
  err.name = "AbortError";
  return err;
}

function sleepWithAbort(ms: number, signal?: AbortSignal): Promise<void> {
  if (signal?.aborted) {
    return Promise.reject(createAbortError("Caller aborted retry wait"));
  }
  return new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => {
      cleanup();
      resolve();
    }, ms);

    const onAbort = () => {
      clearTimeout(timer);
      cleanup();
      reject(createAbortError("Caller aborted retry wait"));
    };

    const cleanup = () => {
      signal?.removeEventListener("abort", onAbort);
    };

    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

/**
 * Retries transient failures up to maxRetries (default 4) with full-jitter backoff,
 * honoring Retry-After headers, caller AbortSignal, and per-attempt timeoutMs (default 12000ms).
 */
export async function retryWithBackoff<T>(
  fn: (ctx: { signal: AbortSignal; attempt: number }) => Promise<T>,
  opts: RetryOptions = {},
): Promise<T> {
  const maxRetries = Math.max(0, opts.maxRetries ?? 4);
  const delays = opts.baseDelaysMs && opts.baseDelaysMs.length > 0
    ? opts.baseDelaysMs
    : DEFAULT_BACKOFF_SCHEDULE_MS;
  const timeoutMs = Math.max(100, opts.timeoutMs ?? DEFAULT_TIMEOUT_MS);
  const callerSignal = opts.signal;

  for (let attempt = 0; attempt <= maxRetries; attempt++) {
    if (callerSignal?.aborted) {
      throw createAbortError("Request aborted by caller");
    }

    if (opts.circuitBreaker && !opts.circuitBreaker.canAttempt()) {
      const openErr = new Error("Circuit breaker is open") as Error & {
        status?: number;
        code?: string;
      };
      openErr.status = 503;
      openErr.code = "CIRCUIT_OPEN";
      throw openErr;
    }

    const attemptController = new AbortController();
    const onCallerAbort = () => attemptController.abort(callerSignal?.reason);
    callerSignal?.addEventListener("abort", onCallerAbort, { once: true });
    const timeoutId = setTimeout(() => attemptController.abort("timeout"), timeoutMs);

    try {
      const result = await fn({ signal: attemptController.signal, attempt });
      opts.circuitBreaker?.recordSuccess();
      return result;
    } catch (err) {
      if (callerSignal?.aborted) {
        throw err;
      }

      // Do not amplify per-attempt request timeouts into ~67s hangs (5 x 12s + backoff).
      if (attemptController.signal.aborted && attemptController.signal.reason === "timeout") {
        throw err;
      }

      const { status, code } = extractStatusAndCode(err);
      const transient = opts.shouldRetry
        ? opts.shouldRetry(err, attempt)
        : isTransientFailure(status, code, err, callerSignal);

      if (transient) {
        opts.circuitBreaker?.recordFailure();
      }

      if (!transient || attempt >= maxRetries) {
        throw err;
      }

      const baseDelay = delays[Math.min(attempt, delays.length - 1)] ?? 4000;
      const jitteredDelay = Math.floor(Math.random() * baseDelay);
      const retryAfterMs = parseRetryAfterMs(err);
      const waitMs = Math.max(jitteredDelay, retryAfterMs ?? 0);

      await sleepWithAbort(waitMs, callerSignal);
    } finally {
      clearTimeout(timeoutId);
      callerSignal?.removeEventListener("abort", onCallerAbort);
    }
  }

  throw new Error("retryWithBackoff exhausted without returning or throwing");
}

export interface SwrWorkspaceSummary {
  tenant_id: string;
  name?: string;
  role?: string;
  account_type?: string;
}

export interface SwrSnapshot {
  onboarding_completed?: boolean;
  tenant_id?: string;
  email?: string;
  display_name?: string;
  workspace_name?: string;
  account_type?: string;
  workspaces?: SwrWorkspaceSummary[];
  last_route?: string;
  cached_at: number;
}

function getSessionStorage(): Storage | null {
  try {
    if (typeof window !== "undefined" && window.sessionStorage) {
      return window.sessionStorage;
    }
  } catch {
    // Storage unavailable
  }
  return null;
}

function sanitizeSnapshot(
  raw: Omit<SwrSnapshot, "cached_at"> & { cached_at?: number },
): SwrSnapshot {
  const safe: SwrSnapshot = {
    cached_at: typeof raw.cached_at === "number" ? raw.cached_at : Date.now(),
  };

  if (typeof raw.onboarding_completed === "boolean") {
    safe.onboarding_completed = raw.onboarding_completed;
  }
  if (typeof raw.tenant_id === "string") {
    safe.tenant_id = raw.tenant_id;
  }
  if (typeof raw.email === "string") {
    safe.email = raw.email;
  }
  if (typeof raw.display_name === "string") {
    safe.display_name = raw.display_name;
  }
  if (typeof raw.workspace_name === "string") {
    safe.workspace_name = raw.workspace_name;
  }
  if (typeof raw.account_type === "string") {
    safe.account_type = raw.account_type;
  }
  if (typeof raw.last_route === "string") {
    safe.last_route = raw.last_route;
  }
  if (Array.isArray(raw.workspaces)) {
    safe.workspaces = raw.workspaces
      .filter((w): w is SwrWorkspaceSummary => Boolean(w && typeof w.tenant_id === "string"))
      .map((w) => ({
        tenant_id: w.tenant_id,
        ...(typeof w.name === "string" ? { name: w.name } : {}),
        ...(typeof w.role === "string" ? { role: w.role } : {}),
        ...(typeof w.account_type === "string" ? { account_type: w.account_type } : {}),
      }));
  }

  return safe;
}

/**
 * Reads non-secret UI SWR metadata for a user from sessionStorage.
 */
export function readSwrSnapshot(userSub: string): SwrSnapshot | null {
  if (!userSub) return null;
  const storage = getSessionStorage();
  if (!storage) return null;

  try {
    const raw = storage.getItem(`${SWR_KEY_PREFIX}${userSub}`);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as SwrSnapshot;
    if (!parsed || typeof parsed !== "object") return null;
    return sanitizeSnapshot(parsed);
  } catch {
    return null;
  }
}

/**
 * Writes ONLY non-secret UI metadata to sessionStorage.
 * Never persists JWTs, orb_* API keys, or BYOK provider keys.
 */
export function writeSwrSnapshot(
  userSub: string,
  snapshot: Omit<SwrSnapshot, "cached_at"> & { cached_at?: number },
): void {
  if (!userSub) return;
  const storage = getSessionStorage();
  if (!storage) return;

  try {
    const safe = sanitizeSnapshot(snapshot);
    storage.setItem(`${SWR_KEY_PREFIX}${userSub}`, JSON.stringify(safe));
  } catch {
    // Ignore storage quota or serialization errors
  }
}

/**
 * Clears cached SWR UI metadata for one user or all users.
 */
export function clearSwrSnapshot(userSub?: string): void {
  const storage = getSessionStorage();
  if (!storage) return;

  try {
    if (userSub) {
      storage.removeItem(`${SWR_KEY_PREFIX}${userSub}`);
      return;
    }
    const keysToRemove: string[] = [];
    for (let i = 0; i < storage.length; i++) {
      const key = storage.key(i);
      if (key && key.startsWith(SWR_KEY_PREFIX)) {
        keysToRemove.push(key);
      }
    }
    for (const key of keysToRemove) {
      storage.removeItem(key);
    }
  } catch {
    // Ignore storage errors
  }
}

export interface LocalServicesHealth {
  bffReachable: boolean;
  kernelReachable: boolean;
  detail?: string;
}

/**
 * Probes /api/public/status with a short timeout (3500ms) to distinguish
 * Worker BFF availability (8787) from orbitd kernel availability (8080).
 */
export async function probeLocalServicesHealth(
  fetchImpl: typeof fetch = fetch,
  timeoutMs = 3500,
): Promise<LocalServicesHealth> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort("probe-timeout"), timeoutMs);

  try {
    const res = await fetchImpl("/api/public/status", {
      method: "GET",
      signal: controller.signal,
      headers: { accept: "application/json" },
    });

    const body = (await res.json().catch(() => ({}))) as {
      error?: string;
      message?: string;
    };

    if (res.status === 503 && body.error === "LOCAL_BFF_STARTING") {
      return {
        bffReachable: false,
        kernelReachable: false,
        detail: body.message || "Cloud Worker BFF is starting on 127.0.0.1:8787",
      };
    }

    if (res.ok) {
      return { bffReachable: true, kernelReachable: true };
    }

    return {
      bffReachable: true,
      kernelReachable: false,
      detail: body.message || body.error || `HTTP ${res.status}`,
    };
  } catch (err) {
    return {
      bffReachable: false,
      kernelReachable: false,
      detail: err instanceof Error ? err.message : "Health probe failed",
    };
  } finally {
    clearTimeout(timer);
  }
}
