import type {
  AgentDto,
  AnalyticsTimeseriesResponse,
  ApiKeyDto,
  AuditExportResponse,
  CheckpointDto,
  DashboardSummaryResponse,
  DemoSimulationResponse,
  EffectResponse,
  EventItemDto,
  ListWorkflowsResponse,
  ModelResponse,
  PendingApprovalsResponse,
  ProviderResponse,
  TaskDto,
  TenantDto,
  WorkerDto,
} from "./types";

const STORAGE_TOKEN_KEY = "orbit_api_token";

export function getApiBaseUrl(): string {
  const configured = import.meta.env.VITE_ORBIT_API_BASE as string | undefined;
  if (configured && configured.trim().length > 0) {
    return configured.replace(/\/$/, "");
  }
  return "";
}

export function getStoredToken(): string {
  if (typeof window === "undefined") return "";
  try {
    if (typeof window.localStorage?.getItem !== "function") return "";
    return window.localStorage.getItem(STORAGE_TOKEN_KEY) ?? "";
  } catch {
    return "";
  }
}

export function setStoredToken(token: string): void {
  if (typeof window === "undefined") return;
  try {
    if (typeof window.localStorage?.setItem !== "function") return;
    if (token.trim().length === 0) {
      window.localStorage.removeItem(STORAGE_TOKEN_KEY);
    } else {
      window.localStorage.setItem(STORAGE_TOKEN_KEY, token.trim());
    }
  } catch {
    // Ignore storage errors in restricted contexts
  }
}

export function authHeaders(): Record<string, string> {
  const token = getStoredToken();
  if (!token) return {};
  return { Authorization: `Bearer ${token}` };
}

export class ApiError extends Error {
  status: number;
  code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

async function requestJson<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
    ...authHeaders(),
    ...((init.headers as Record<string, string>) ?? {}),
  };

  const resp = await fetch(`${getApiBaseUrl()}${path}`, {
    ...init,
    headers,
  });

  if (!resp.ok) {
    let code = `HTTP_${resp.status}`;
    let message = resp.statusText;
    try {
      const errBody = (await resp.json()) as { code?: string; message?: string };
      if (errBody.code) code = errBody.code;
      if (errBody.message) message = errBody.message;
    } catch {
      // Ignore non-JSON error body
    }
    throw new ApiError(resp.status, code, message);
  }

  return (await resp.json()) as T;
}

export const orbitApi = {
  dashboardSummary: () => requestJson<DashboardSummaryResponse>("/v1/dashboard/summary"),
  listWorkflows: (limit = 50) =>
    requestJson<ListWorkflowsResponse>(`/v1/workflows?limit=${limit}`),
  getAnalyticsTimeseries: (range: "1h" | "24h" | "7d" = "24h") =>
    requestJson<AnalyticsTimeseriesResponse>(`/v1/analytics/timeseries?range=${range}`),
  simulateDemo: () =>
    requestJson<DemoSimulationResponse>("/v1/demo/simulate", {
      method: "POST",
      body: JSON.stringify({}),
    }),
  listAgents: () => requestJson<{ agents: AgentDto[] }>("/v1/agents"),
  listTasks: (status?: string) =>
    requestJson<{ tasks: TaskDto[] }>(
      status ? `/v1/tasks?status=${encodeURIComponent(status)}` : "/v1/tasks"
    ),
  getTask: (taskId: string) => requestJson<TaskDto>(`/v1/tasks/${taskId}`),
  submitTask: (payload: {
    agent_id: string;
    agent_version: string;
    workflow_id?: string;
    input?: Record<string, unknown>;
    priority?: string;
  }) =>
    requestJson<TaskDto>("/v1/tasks", {
      method: "POST",
      body: JSON.stringify(payload),
    }),
  getExecutionEvents: (taskId: string) =>
    requestJson<{ events: EventItemDto[] }>(`/v1/executions/${taskId}/events`),
  getExecutionEffects: (taskId: string) =>
    requestJson<{ effects: EffectResponse[] }>(`/v1/executions/${taskId}/effects`),
  getTaskCheckpoints: (taskId: string) =>
    requestJson<{ checkpoints: CheckpointDto[] }>(`/v1/tasks/${taskId}/checkpoints`),
  cancelTask: (taskId: string, reason: string) =>
    requestJson<TaskDto>(`/v1/tasks/${taskId}/cancel`, {
      method: "POST",
      body: JSON.stringify({ reason }),
    }),
  preemptTask: (taskId: string, reason = "operator_preempt") =>
    requestJson<TaskDto>(`/v1/tasks/${taskId}/preempt`, {
      method: "POST",
      body: JSON.stringify({ reason }),
    }),
  replayTask: (taskId: string, mode: "recorded_replay" | "hybrid_fork" = "recorded_replay") =>
    requestJson<TaskDto>(`/v1/tasks/${taskId}/replay`, {
      method: "POST",
      body: JSON.stringify({ mode }),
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
  listProviders: () => requestJson<{ providers: ProviderResponse[] }>("/v1/providers"),
  registerProvider: (payload: {
    provider_id: string;
    display_name: string;
    protocol: string;
    base_url: string;
    default_rpm?: number;
    default_tpm?: number;
  }) =>
    requestJson<ProviderResponse>("/v1/providers", {
      method: "POST",
      body: JSON.stringify(payload),
    }),
  listModels: () => requestJson<{ models: ModelResponse[] }>("/v1/models"),
  listTenants: () => requestJson<{ tenants: TenantDto[] }>("/v1/tenants"),
  createTenant: (tenantId: string, displayName: string) =>
    requestJson<TenantDto>("/v1/tenants", {
      method: "POST",
      body: JSON.stringify({ tenant_id: tenantId, display_name: displayName }),
    }),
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
