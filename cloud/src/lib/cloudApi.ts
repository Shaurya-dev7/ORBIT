import { fetchJwtFromTokenEndpoint } from "./neonAuth";
import { CircuitBreaker, retryWithBackoff } from "./resilience";

export class ApiClientError extends Error {
  status: number;
  code: string;
  retryAfter: string | null;

  constructor(status: number, code: string, message: string, retryAfter: string | null = null) {
    super(message);
    this.name = "ApiClientError";
    this.status = status;
    this.code = code;
    this.retryAfter = retryAfter;
  }
}

export interface CloudApiClientOptions {
  getJwt: () => string;
  setJwt: (nextJwt: string) => void;
  getDevEmail?: () => string;
  getWorkspaceTenant?: () => string;
  neonAuthBaseUrl?: string;
  onSessionExpired?: () => void;
  onTransientReconnect?: (reconnecting: boolean) => void;
  circuitBreaker?: CircuitBreaker;
  fetchImpl?: typeof fetch;
}

function generateTraceparent(): string {
  const bytes = new Uint8Array(24);
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i++) {
      bytes[i] = Math.floor(Math.random() * 256);
    }
  }
  const hex = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  return `00-${hex.slice(0, 32)}-${hex.slice(32, 48)}-01`;
}

export function createCloudApi(opts: CloudApiClientOptions) {
  const fetchFn = opts.fetchImpl ?? fetch;
  const authBase = opts.neonAuthBaseUrl || "/api/neon-auth";
  const breaker = opts.circuitBreaker ?? new CircuitBreaker({ failureThreshold: 3, cooldownMs: 8000 });
  const inFlightGets = new Map<string, Promise<unknown>>();

  async function executeAttempt<T>(path: string, init: RequestInit, signal?: AbortSignal): Promise<T> {
    const traceparent = generateTraceparent();
    const buildHeaders = (jwt: string): Record<string, string> => {
      const h: Record<string, string> = {
        "content-type": "application/json",
        traceparent,
        ...(init.headers as Record<string, string> | undefined),
      };
      const devEmail = opts.getDevEmail?.();
      if (jwt) {
        h["authorization"] = `Bearer ${jwt}`;
      } else if (devEmail) {
        h["x-orbit-dev-user"] = devEmail;
      }
      const ws = opts.getWorkspaceTenant?.();
      if (ws) {
        h["x-orbit-workspace-tenant"] = ws;
      }
      return h;
    };

    let jwt = opts.getJwt();
    let res = await fetchFn(path, { ...init, signal: signal ?? init.signal, headers: buildHeaders(jwt) });

    if (res.status === 401 && !opts.getDevEmail?.()) {
      let refreshed: string | null = null;
      if (opts.fetchImpl) {
        try {
          const tokRes = await opts.fetchImpl(`${authBase.replace(/\/+$/, "")}/token`, {
            credentials: "include",
            signal: signal ?? init.signal,
          });
          if (tokRes.ok) {
            const tokData = (await tokRes.json().catch(() => ({}))) as { token?: string };
            refreshed = tokData.token || null;
          }
        } catch {
          refreshed = null;
        }
      } else {
        refreshed = await fetchJwtFromTokenEndpoint(authBase);
      }
      if (refreshed) {
        jwt = refreshed;
        opts.setJwt(refreshed);
        res = await fetchFn(path, { ...init, signal: signal ?? init.signal, headers: buildHeaders(refreshed) });
      } else {
        opts.onSessionExpired?.();
        throw new ApiClientError(401, "SESSION_EXPIRED", "Your session expired. Please sign in again.");
      }
    }

    const body = (await res.json().catch(() => ({}))) as {
      code?: string;
      error?: string | { code?: string; message?: string };
      message?: string;
      detail?: string;
    };

    if (!res.ok) {
      const nestedErr = typeof body.error === "object" && body.error !== null ? body.error : null;
      const code =
        body.code ||
        nestedErr?.code ||
        (typeof body.error === "string" ? body.error : undefined) ||
        `HTTP_${res.status}`;
      const serverMsg = body.message || nestedErr?.message || body.detail;
      const msg =
        res.status >= 502
          ? "ORBIT Cloud backend is temporarily unreachable. Please retry in a moment."
          : serverMsg
            ? `${serverMsg} (${code})`
            : `Request failed (${res.status})`;
      throw new ApiClientError(res.status, code, msg, res.headers?.get?.("retry-after") ?? null);
    }

    return body as T;
  }

  async function request<T>(
    path: string,
    init: RequestInit = {},
    reqOpts: { retry?: boolean; timeoutMs?: number } = {},
  ): Promise<T> {
    const method = (init.method ?? "GET").toUpperCase();
    const dedupeKey =
      method === "GET" && !init.signal
        ? `GET:${path}:${opts.getWorkspaceTenant?.() || ""}`
        : null;

    if (dedupeKey && inFlightGets.has(dedupeKey)) {
      return inFlightGets.get(dedupeKey) as Promise<T>;
    }

    const execute = async (): Promise<T> => {
      const shouldRetry = reqOpts.retry ?? (method === "GET" || path === "/api/cloud/bootstrap");
      if (!shouldRetry) {
        return executeAttempt<T>(path, init, init.signal ?? undefined);
      }

      try {
        const result = await retryWithBackoff<T>(
          ({ signal }) => executeAttempt<T>(path, init, signal),
          {
            maxRetries: 4,
            timeoutMs: reqOpts.timeoutMs ?? 12_000,
            signal: init.signal ?? undefined,
            circuitBreaker: breaker,
          },
        );
        opts.onTransientReconnect?.(false);
        return result;
      } catch (err) {
        if (err instanceof ApiClientError && err.status >= 500) {
          opts.onTransientReconnect?.(true);
        }
        throw err;
      }
    };

    if (!dedupeKey) {
      return execute();
    }

    const p = execute().finally(() => {
      inFlightGets.delete(dedupeKey);
    });
    inFlightGets.set(dedupeKey, p);
    return p;
  }

  return {
    request,
    circuitBreaker: breaker,
    bootstrap: <T = Record<string, unknown>>(signal?: AbortSignal) =>
      request<T>("/api/cloud/bootstrap", { method: "POST", signal }),
    getProfile: <T = Record<string, unknown>>(signal?: AbortSignal) =>
      request<T>("/api/cloud/profile", { method: "GET", signal }),
    upsertProfile: <T = Record<string, unknown>>(
      payload: Record<string, unknown>,
      idempotencyKey?: string,
    ) =>
      request<T>("/api/cloud/profile", {
        method: "PUT",
        headers: idempotencyKey ? { "idempotency-key": idempotencyKey } : undefined,
        body: JSON.stringify(payload),
      }),
    getGuardrails: <T = Record<string, unknown>>(signal?: AbortSignal) =>
      request<T>("/api/cloud/guardrails", { method: "GET", signal }),
    getWorkspaces: <T = Record<string, unknown>>(signal?: AbortSignal) =>
      request<T>("/api/cloud/workspaces", { method: "GET", signal }),
    getTeam: <T = Record<string, unknown>>(signal?: AbortSignal) =>
      request<T>("/api/cloud/team", { method: "GET", signal }),
    getActivation: <T = Record<string, unknown>>(signal?: AbortSignal) =>
      request<T>("/api/cloud/activation", { method: "GET", signal }),
    exportPrivacyData: <T = Record<string, unknown>>(signal?: AbortSignal) =>
      request<T>("/api/cloud/privacy/export", { method: "GET", signal }),
    withdrawConsent: <T = Record<string, unknown>>(reason?: string, idempotencyKey?: string) =>
      request<T>("/api/cloud/privacy/withdraw-consent", {
        method: "POST",
        headers: idempotencyKey ? { "idempotency-key": idempotencyKey } : undefined,
        body: JSON.stringify({ reason }),
      }),
    deleteWorkspace: <T = Record<string, unknown>>(confirmation: string, idempotencyKey?: string) =>
      request<T>("/api/cloud/privacy/delete-workspace", {
        method: "POST",
        headers: idempotencyKey ? { "idempotency-key": idempotencyKey } : undefined,
        body: JSON.stringify({ confirmation }),
      }),
    getPendingApprovals: <T = Record<string, unknown>>(signal?: AbortSignal) =>
      request<T>("/api/cloud/approvals/pending", { method: "GET", signal }),
    resolveEffect: <T = Record<string, unknown>>(
      effectId: string,
      payload: { source: string; resolved_status: "succeeded" | "failed_safe"; receipt_ref?: unknown },
      idempotencyKey?: string,
    ) =>
      request<T>(`/api/cloud/effects/${encodeURIComponent(effectId)}/resolve`, {
        method: "POST",
        headers: idempotencyKey ? { "idempotency-key": idempotencyKey } : undefined,
        body: JSON.stringify(payload),
      }),
    approvePlan: <T = Record<string, unknown>>(
      planId: string,
      payload: { approved?: boolean; reason?: string } = { approved: true },
      idempotencyKey?: string,
    ) =>
      request<T>(`/api/cloud/plans/${encodeURIComponent(planId)}/approve`, {
        method: "POST",
        headers: idempotencyKey ? { "idempotency-key": idempotencyKey } : undefined,
        body: JSON.stringify(payload),
      }),
    approveToolPin: <T = Record<string, unknown>>(
      toolId: string,
      pinnedDefinitionDigest: string,
      idempotencyKey?: string,
    ) =>
      request<T>(`/api/cloud/tools/${encodeURIComponent(toolId)}/approve-pin`, {
        method: "POST",
        headers: idempotencyKey ? { "idempotency-key": idempotencyKey } : undefined,
        body: JSON.stringify({ pinned_definition_digest: pinnedDefinitionDigest }),
      }),
    listWorkflows: <T = Record<string, unknown>>(
      params?: { status?: string; limit?: number },
      signal?: AbortSignal,
    ) => {
      const qs = new URLSearchParams();
      if (params?.status) qs.set("status", params.status);
      if (params?.limit) qs.set("limit", String(params.limit));
      const suffix = qs.toString() ? `?${qs.toString()}` : "";
      return request<T>(`/api/cloud/workflows${suffix}`, { method: "GET", signal });
    },
    revealApiKey: <T = { key_id: string; api_key: string; masked_key: string }>(keyId: string) =>
      request<T>(`/api/cloud/api-keys/${encodeURIComponent(keyId)}/reveal`, { method: "POST" }),
    rotateApiKey: <T = Record<string, unknown>>(
      keyId: string,
      opts: { revoke_old?: boolean; name?: string } = { revoke_old: true },
    ) =>
      request<T>(`/api/cloud/api-keys/${encodeURIComponent(keyId)}/rotate`, {
        method: "POST",
        body: JSON.stringify({ revoke_old: opts.revoke_old ?? true, name: opts.name }),
      }),
    listProjectLogs: <T = Record<string, unknown>>(
      projectId: string,
      params?: { severity?: string; api_key_id?: string; search?: string; limit?: number },
      signal?: AbortSignal,
    ) => {
      const qs = new URLSearchParams();
      if (params?.severity && params.severity !== "all") qs.set("severity", params.severity);
      if (params?.api_key_id && params.api_key_id !== "all") qs.set("api_key_id", params.api_key_id);
      if (params?.search?.trim()) qs.set("search", params.search.trim());
      if (params?.limit) qs.set("limit", String(params.limit));
      const suffix = qs.toString() ? `?${qs.toString()}` : "";
      return request<T>(`/api/cloud/projects/${encodeURIComponent(projectId)}/logs${suffix}`, {
        method: "GET",
        signal,
      });
    },
    listGatewayRuns: <T = Record<string, unknown>>(
      params?: { project_id?: string; limit?: number },
      signal?: AbortSignal,
    ) => {
      const qs = new URLSearchParams();
      if (params?.project_id && params.project_id !== "all") {
        qs.set("project_id", params.project_id);
      }
      if (params?.limit) qs.set("limit", String(params.limit));
      const suffix = qs.toString() ? `?${qs.toString()}` : "";
      return request<T>(`/api/cloud/gateway-runs${suffix}`, { method: "GET", signal });
    },
    getGatewayRun: <T = Record<string, unknown>>(runId: string, signal?: AbortSignal) =>
      request<T>(`/api/cloud/gateway-runs/${encodeURIComponent(runId)}`, {
        method: "GET",
        signal,
      }),
    getWorkflow: <T = Record<string, unknown>>(workflowId: string, signal?: AbortSignal) =>
      request<T>(`/api/cloud/workflows/${encodeURIComponent(workflowId)}`, { method: "GET", signal }),
    getExecutionEvents: <T = Record<string, unknown>>(executionId: string, signal?: AbortSignal) =>
      request<T>(`/api/cloud/executions/${encodeURIComponent(executionId)}/events`, {
        method: "GET",
        signal,
      }),
    replayExecution: <T = Record<string, unknown>>(
      executionId: string,
      idempotencyKey?: string,
      mode: "recorded_replay" | "hybrid_fork" | "live" = "recorded_replay",
    ) =>
      request<T>(`/api/cloud/executions/${encodeURIComponent(executionId)}/replay`, {
        method: "POST",
        headers: idempotencyKey ? { "idempotency-key": idempotencyKey } : undefined,
        body: JSON.stringify({ mode }),
      }),
    steerTask: <T = Record<string, unknown>>(
      taskId: string,
      directive: { message: string; priority?: string; persistent?: boolean },
      idempotencyKey?: string,
    ) =>
      request<T>(`/api/cloud/tasks/${encodeURIComponent(taskId)}/steer`, {
        method: "POST",
        headers: idempotencyKey ? { "idempotency-key": idempotencyKey } : undefined,
        body: JSON.stringify(directive),
      }),
    cancelTask: <T = Record<string, unknown>>(
      taskId: string,
      idempotencyKey?: string,
      reason = "Cancelled by operator from ORBIT Cloud",
    ) =>
      request<T>(`/api/cloud/tasks/${encodeURIComponent(taskId)}/cancel`, {
        method: "POST",
        headers: idempotencyKey ? { "idempotency-key": idempotencyKey } : undefined,
        body: JSON.stringify({ reason, force: false }),
      }),
    exportAuditLog: <
      T = {
        tenant_id: string;
        exported_at: string;
        event_count: number;
        sha256_digest: string;
        events_jsonl: string;
      },
    >(
      params?: { since?: string; until?: string; limit?: number },
      signal?: AbortSignal,
    ) => {
      const qs = new URLSearchParams();
      if (params?.since) qs.set("since", params.since);
      if (params?.until) qs.set("until", params.until);
      if (params?.limit) qs.set("limit", String(params.limit));
      const suffix = qs.toString() ? `?${qs.toString()}` : "";
      return request<T>(`/api/cloud/audit/export${suffix}`, { method: "GET", signal });
    },
  };
}
