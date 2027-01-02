import type {
  AgentDto,
  AnalyticsTimeseriesResponse,
  ApiKeyDto,
  ApproveToolPinRequest,
  AuditExportResponse,
  CheckpointDto,
  DashboardSummaryResponse,
  DemoSimulationResponse,
  EffectResponse,
  EventItemDto,
  ListSteeringResponse,
  ListWorkflowsResponse,
  ModelResponse,
  PayloadRef,
  PendingApprovalsResponse,
  ProviderResponse,
  ReplayTaskResponse,
  ResolveEffectRequest,
  ResolvedEffectTarget,
  SteeringDirectiveDto,
  SubmitTaskPayload,
  TaskDto,
  TenantDto,
  ToolResponse,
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
    window.dispatchEvent(new Event("orbit-auth-changed"));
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
    signal: init.signal ?? AbortSignal.timeout(15_000),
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

  if (resp.status === 204) {
    return undefined as T;
  }
  if (typeof resp.text === "function") {
    const text = await resp.text();
    if (!text) {
      return undefined as T;
    }
    return JSON.parse(text) as T;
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
  submitTask: (payload: SubmitTaskPayload) => {
    const body = {
      workflow_id:
        payload.workflow_id && payload.workflow_id.trim().length > 0
          ? payload.workflow_id.trim()
          : crypto.randomUUID(),
      agent_id: payload.agent_id,
      agent_version: payload.agent_version,
      idempotency_key:
        payload.idempotency_key && payload.idempotency_key.trim().length > 0
          ? payload.idempotency_key.trim()
          : `web-${crypto.randomUUID()}`,
      priority: payload.priority ?? "normal",
      input: payload.input ?? {},
      requested_capabilities: payload.requested_capabilities ?? [],
    };
    return requestJson<TaskDto>("/v1/tasks", {
      method: "POST",
      body: JSON.stringify(body),
    });
  },
  getExecutionEvents: (executionId: string) =>
    requestJson<{ events: EventItemDto[] }>(`/v1/executions/${executionId}/events`),
  getExecutionEffects: (executionId: string) =>
    requestJson<{ effects: EffectResponse[] }>(`/v1/executions/${executionId}/effects`),
  getTaskCheckpoints: (executionId: string) =>
    requestJson<CheckpointDto[]>(`/v1/executions/${executionId}/checkpoints`),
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
  replayTask: (executionId: string, mode: "recorded_replay" | "hybrid_fork" = "recorded_replay") =>
    requestJson<ReplayTaskResponse>(`/v1/executions/${executionId}/replay`, {
      method: "POST",
      body: JSON.stringify({ mode }),
    }),
  steerTask: (taskId: string, message: string) =>
    requestJson<SteeringDirectiveDto>(`/v1/tasks/${taskId}/steer`, {
      method: "POST",
      body: JSON.stringify({ message }),
    }),
  listSteering: (taskId: string) =>
    requestJson<ListSteeringResponse>(`/v1/tasks/${taskId}/steering`),
  pendingApprovals: () => requestJson<PendingApprovalsResponse>("/v1/approvals/pending"),
  resolveEffect: (
    effectId: string,
    resolvedStatus: ResolvedEffectTarget,
    actor: string,
    note: string,
    receiptRef?: PayloadRef
  ) => {
    const body: ResolveEffectRequest = {
      source: { source: "human_approval", actor, note },
      resolved_status: resolvedStatus,
      ...(receiptRef ? { receipt_ref: receiptRef } : {}),
    };
    return requestJson<EffectResponse>(`/v1/effects/${effectId}/resolve`, {
      method: "POST",
      body: JSON.stringify(body),
    });
  },
  approvePlan: (planId: string) =>
    requestJson<unknown>(`/v1/plans/${planId}/approve`, { method: "POST" }),
  approveToolPin: (toolId: string, pinnedDefinitionDigest: string) => {
    const body: ApproveToolPinRequest = {
      pinned_definition_digest: pinnedDefinitionDigest,
    };
    return requestJson<ToolResponse>(`/v1/tools/${toolId}/approve-pin`, {
      method: "POST",
      body: JSON.stringify(body),
    });
  },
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
    requestJson<{ tenant: TenantDto }>("/v1/tenants", {
      method: "POST",
      body: JSON.stringify({ tenant_id: tenantId, display_name: displayName }),
    }).then((res) => res.tenant),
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
  searchState: (req: import("./types").SearchStateRequest) =>
    requestJson<import("./types").SearchStateResponse>("/v1/state/search", {
      method: "POST",
      body: JSON.stringify(req),
    }),
  // Feature 1 (F1.1–F1.3): Workspaces, Quarantine, Receipts & Scoped Recovery
  listWorkspaces: () =>
    requestJson<{ workspaces: import("./types").WorkspaceDto[] }>(
      "/v1/workspaces",
    ),
  listWorkspaceFiles: (workspaceId: string) =>
    requestJson<{ files: import("./types").WorkspaceFileDto[] }>(
      `/v1/workspaces/${encodeURIComponent(workspaceId)}/files`,
    ),
  listWorkspaceLeases: (workspaceId: string) =>
    requestJson<{ leases: import("./types").WorkspaceLeaseDto[] }>(
      `/v1/workspaces/${encodeURIComponent(workspaceId)}/leases`,
    ),
  quarantineTask: (taskId: string, reason: string) =>
    requestJson<Record<string, unknown>>(
      `/v1/tasks/${encodeURIComponent(taskId)}/quarantine`,
      { method: "POST", body: JSON.stringify({ reason }) },
    ),
  clearTaskQuarantine: (taskId: string) =>
    requestJson<Record<string, unknown>>(
      `/v1/tasks/${encodeURIComponent(taskId)}/quarantine/clear`,
      { method: "POST", body: JSON.stringify({}) },
    ),
  listReceipts: (taskId?: string) =>
    requestJson<{ receipts: import("./types").ReceiptRecordDto[] }>(
      taskId
        ? `/v1/receipts?task_id=${encodeURIComponent(taskId)}`
        : "/v1/receipts",
    ),
  verifyReceipt: (receiptId: string, strictRejectRevoked = false) =>
    requestJson<import("./types").VerifyReceiptResponseDto>(
      `/v1/receipts/${encodeURIComponent(receiptId)}/verify`,
      {
        method: "POST",
        body: JSON.stringify({ strict_reject_revoked: strictRejectRevoked }),
      },
    ),
  listActionOutcomeEvidence: (taskId?: string, limit = 100) =>
    requestJson<{ evidence: import("./types").ActionOutcomeEvidenceDto[] }>(
      taskId
        ? `/v1/evidence/action-outcomes?task_id=${encodeURIComponent(taskId)}&limit=${limit}`
        : `/v1/evidence/action-outcomes?limit=${limit}`,
    ),
  previewRecovery: (
    workspaceId: string,
    payload: {
      target_task_id: string;
      scope: import("./types").RecoveryScope;
      acknowledge_irreversible_effects?: boolean;
    },
  ) =>
    requestJson<{ preview: import("./types").RecoveryPreviewDto }>(
      `/v1/workspaces/${encodeURIComponent(workspaceId)}/recover/preview`,
      { method: "POST", body: JSON.stringify(payload) },
    ),
  executeRecovery: (
    workspaceId: string,
    payload: {
      target_task_id: string;
      scope: import("./types").RecoveryScope;
      acknowledge_irreversible_effects?: boolean;
      skip_conflicted_files?: boolean;
      run_saga_compensations?: boolean;
    },
  ) =>
    requestJson<import("./types").ExecuteRecoveryResponseDto>(
      `/v1/workspaces/${encodeURIComponent(workspaceId)}/recover/revert`,
      { method: "POST", body: JSON.stringify(payload) },
    ),
  honestReplay: (
    taskId: string,
    payload: {
      mode: import("./types").HonestReplayMode;
      workspace_id?: string;
      fork_after_step?: string;
      expected_base_tree_sha?: string;
    },
  ) =>
    requestJson<import("./types").HonestReplayResponseDto>(
      `/v1/tasks/${encodeURIComponent(taskId)}/replay/honest`,
      { method: "POST", body: JSON.stringify(payload) },
    ),

  // Feature 2: Worker Cards, Gatekeeper & Earned Autonomy
  listWorkerCards: (opts?: { slug?: string; status?: string; limit?: number }) => {
    const params = new URLSearchParams();
    if (opts?.slug) params.set("slug", opts.slug);
    if (opts?.status) params.set("status", opts.status);
    if (opts?.limit) params.set("limit", String(opts.limit));
    const qs = params.toString() ? `?${params.toString()}` : "";
    return requestJson<{ worker_cards: Array<Record<string, unknown>> }>(
      `/v1/worker-cards${qs}`,
    );
  },
  getWorkerCard: (cardId: string) =>
    requestJson<Record<string, unknown>>(
      `/v1/worker-cards/${encodeURIComponent(cardId)}`,
    ),
  revokeWorkerCard: (cardId: string, reason: string) =>
    requestJson<Record<string, unknown>>(
      `/v1/worker-cards/${encodeURIComponent(cardId)}/revoke`,
      { method: "POST", body: JSON.stringify({ reason }) },
    ),
  getWorkerCardA2a: (cardId: string) =>
    requestJson<Record<string, unknown>>(
      `/v1/worker-cards/${encodeURIComponent(cardId)}/a2a-card`,
    ),
  getCardAutonomy: (cardId: string, statisticalGovernance = false) =>
    requestJson<Record<string, unknown>>(
      `/v1/worker-cards/${encodeURIComponent(cardId)}/autonomy${
        statisticalGovernance ? "?statistical_governance=true" : ""
      }`,
    ),
  listTrustPromotions: (status?: string) =>
    requestJson<{ promotions: Array<Record<string, unknown>> }>(
      `/v1/autonomy/promotions${status ? `?status=${encodeURIComponent(status)}` : ""}`,
    ),
  decideTrustPromotion: (requestId: string, approve: boolean, note = "") =>
    requestJson<Record<string, unknown>>(
      `/v1/autonomy/promotions/${encodeURIComponent(requestId)}/decide`,
      { method: "POST", body: JSON.stringify({ approve, note }) },
    ),
  evaluateCardDrift: (cardId: string) =>
    requestJson<Record<string, unknown>>(
      `/v1/worker-cards/${encodeURIComponent(cardId)}/evaluate-drift`,
      { method: "POST", body: JSON.stringify({}) },
    ),
  listCardAuditLog: (cardId: string) =>
    requestJson<{ entries: Array<Record<string, unknown>> }>(
      `/v1/worker-cards/${encodeURIComponent(cardId)}/audit-log`,
    ),
  listCardSchedules: () =>
    requestJson<{ schedules: Array<Record<string, unknown>> }>(`/v1/schedules`),
  triggerCardSchedule: (scheduleId: string) =>
    requestJson<Record<string, unknown>>(
      `/v1/schedules/${encodeURIComponent(scheduleId)}/trigger`,
      { method: "POST", body: JSON.stringify({}) },
    ),
};
