import type {
  ApiKeyDto,
  AuditExportResponse,
  DashboardSummaryResponse,
  EffectResponse,
  EventItemDto,
  PendingApprovalsResponse,
  TaskDto,
  TenantDto,
  WorkerDto,
} from "./types";

const TOKEN_KEY = "orbit_ops_token";

export class ApiError extends Error {
  readonly code: string;
  readonly retryable: boolean;
  readonly status: number;

  constructor(code: string, message: string, retryable: boolean, status: number) {
    super(`[${code}] ${message}`);
    this.code = code;
    this.retryable = retryable;
    this.status = status;
  }
}

export function getApiBaseUrl(): string {
  const envUrl = import.meta.env.VITE_ORBIT_API_URL as string | undefined;
  return envUrl ? envUrl.replace(/\/$/, "") : "";
}

export function getStoredToken(): string {
  return sessionStorage.getItem(TOKEN_KEY) ?? "";
}

export function setStoredToken(token: string): void {
  const trimmed = token.trim();
  if (trimmed) {
    sessionStorage.setItem(TOKEN_KEY, trimmed);
  } else {
    sessionStorage.removeItem(TOKEN_KEY);
  }
}

export function authHeaders(): Record<string, string> {
  const token = getStoredToken();
  return token ? { Authorization: `Bearer ${token}` } : {};
}

async function requestJson<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(`${getApiBaseUrl()}${path}`, {
    ...init,
    headers: {
      "Content-Type": "application/json",
      ...authHeaders(),
      ...(init?.headers ?? {}),
    },
  });
  if (!res.ok) {
    const text = await res.text();
    try {
      const parsed = JSON.parse(text) as {
        code?: string;
        message?: string;
        retryable?: boolean;
      };
      throw new ApiError(
        parsed.code ?? `HTTP_${res.status}`,
        parsed.message ?? text,
        Boolean(parsed.retryable),
        res.status
      );
    } catch (e) {
      if (e instanceof ApiError) throw e;
      throw new ApiError(`HTTP_${res.status}`, text, res.status >= 500, res.status);
    }
  }
  return (await res.json()) as T;
}

export const orbitApi = {
  dashboardSummary: () => requestJson<DashboardSummaryResponse>("/v1/dashboard/summary"),
  listTasks: (status?: string) =>
    requestJson<{ tasks: TaskDto[] }>(
      status ? `/v1/tasks?status=${encodeURIComponent(status)}` : "/v1/tasks"
    ),
  getTask: (taskId: string) => requestJson<TaskDto>(`/v1/tasks/${taskId}`),
  getExecutionEvents: (taskId: string) =>
    requestJson<{ events: EventItemDto[] }>(`/v1/executions/${taskId}/events`),
  getExecutionEffects: (taskId: string) =>
    requestJson<{ effects: EffectResponse[] }>(`/v1/executions/${taskId}/effects`),
  cancelTask: (taskId: string, reason: string) =>
    requestJson<TaskDto>(`/v1/tasks/${taskId}/cancel`, {
      method: "POST",
      body: JSON.stringify({ reason }),
    }),
  pendingApprovals: () => requestJson<PendingApprovalsResponse>("/v1/approvals/pending"),
  resolveEffect: (effectId: string, target: "succeeded" | "failed", actor: string, note: string) =>
    requestJson<EffectResponse>(`/v1/effects/${effectId}/resolve`, {
      method: "POST",
      body: JSON.stringify({ target, actor, note }),
    }),
  approvePlan: (planId: string) =>
    requestJson<unknown>(`/v1/plans/${planId}/approve`, { method: "POST" }),
  approveToolPin: (toolId: string) =>
    requestJson<unknown>(`/v1/tools/${toolId}/approve-pin`, {
      method: "POST",
      body: JSON.stringify({}),
    }),
  listWorkers: () => requestJson<{ workers: WorkerDto[] }>("/v1/workers"),
  drainWorker: (workerId: string, draining: boolean) =>
    requestJson<WorkerDto>(`/v1/workers/${workerId}/drain`, {
      method: "POST",
      body: JSON.stringify({ draining }),
    }),
  listTenants: () => requestJson<{ tenants: TenantDto[] }>("/v1/tenants"),
  listApiKeys: () => requestJson<{ keys: ApiKeyDto[] }>("/v1/auth/keys"),
  createApiKey: (tenantId: string, name: string, roles: string[]) =>
    requestJson<{ key: ApiKeyDto; plaintext_key: string }>("/v1/auth/keys", {
      method: "POST",
      body: JSON.stringify({ tenant_id: tenantId, name, roles }),
    }),
  revokeApiKey: (keyId: string) =>
    requestJson<ApiKeyDto>(`/v1/auth/keys/${keyId}`, { method: "DELETE" }),
  exportAudit: (limit = 200) =>
    requestJson<AuditExportResponse>(`/v1/audit/export?limit=${limit}`),
};
