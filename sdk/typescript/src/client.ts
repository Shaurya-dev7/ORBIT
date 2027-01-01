import { createHmac, timingSafeEqual } from "node:crypto";
import { OrbitError, errorFromApi, isApiErrorResponse } from "./errors.js";
import type {
  AgentResponse,
  ApiErrorResponse,
  ApiKeyDto,
  AuditExportResponse,
  BuildContextRequest,
  ChatCompletionChunk,
  ChatCompletionRequest,
  CheckpointDto,
  ClearSteeringResponse,
  CompactContextRequest,
  CompactContextResponse,
  ContextBundleResponse,
  ExecutionEventsResponse,
  ExecutionResponse,
  HealthResponse,
  InvokeToolRequest,
  InvokeToolResponse,
  ListAgentsResponse,
  ListContextBundlesResponse,
  ListProvidersResponse,
  ListSteeringResponse,
  ListVerificationsResponse,
  MetricsSnapshotResponse,
  ProviderResponse,
  PutStateRequest,
  QuarantinedExtractRequest,
  QuarantinedExtractResponse,
  RegisterAgentRequest,
  RunVerificationRequest,
  SearchStateRequest,
  SearchStateResponse,
  StateEntryResponse,
  StateScope,
  StateSummaryDto,
  StateTxRequest,
  StateTxResponse,
  SteerTaskRequest,
  SteeringDirectiveDto,
  SubmitDagRequest,
  SubmitDagResponse,
  SubmitTaskRequest,
  TaskResponse,
  TenantRecord,
  ToolBatchRequest,
  ToolBatchResponse,
  ToolSearchRequest,
  ToolSearchResponse,
  VerificationResponse,
} from "./types.js";

/**
 * Verifies `X-Orbit-Signature: sha256=<hex>` from an `http_push` dispatch in constant time.
 */
export function verifyOrbitWebhookSignature(
  secret: string,
  rawBody: string | Uint8Array,
  signatureHeader: string,
): boolean {
  if (!signatureHeader || signatureHeader.trim().length === 0) {
    return false;
  }
  let providedHex = signatureHeader.trim();
  if (providedHex.toLowerCase().startsWith("sha256=")) {
    providedHex = providedHex.slice(7);
  }
  if (!/^[0-9a-fA-F]{64}$/.test(providedHex)) {
    return false;
  }
  const bodyBuf =
    typeof rawBody === "string" ? Buffer.from(rawBody, "utf8") : Buffer.from(rawBody);
  const expectedHex = createHmac("sha256", secret).update(bodyBuf).digest("hex");
  const a = Buffer.from(expectedHex, "hex");
  const b = Buffer.from(providedHex.toLowerCase(), "hex");
  if (a.length !== b.length) {
    return false;
  }
  return timingSafeEqual(a, b);
}

export interface OrbitClientOptions {
  baseUrl?: string;
  apiKey?: string;
  timeoutMs?: number;
}

export class OrbitClient {
  private readonly baseUrl: string;
  private readonly apiKey?: string;
  private readonly timeoutMs: number;

  constructor(options: OrbitClientOptions = {}) {
    this.baseUrl = (options.baseUrl ?? "http://127.0.0.1:8080").replace(/\/+$/, "");
    this.apiKey = options.apiKey;
    this.timeoutMs = options.timeoutMs ?? 15_000;
  }

  private async requestJson<T>(
    method: string,
    path: string,
    body?: unknown,
    extraHeaders?: Record<string, string>,
  ): Promise<T> {
    const headers: Record<string, string> = {};
    if (body !== undefined) {
      headers["content-type"] = "application/json";
    }
    if (this.apiKey) {
      headers.authorization = `Bearer ${this.apiKey}`;
    }
    if (extraHeaders) {
      Object.assign(headers, extraHeaders);
    }
    const resp = await fetch(`${this.baseUrl}${path}`, {
      method,
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
      signal: AbortSignal.timeout(this.timeoutMs),
    });
    const text = await resp.text();
    let parsed: unknown = undefined;
    if (text.length > 0) {
      try {
        parsed = JSON.parse(text) as unknown;
      } catch {
        parsed = undefined;
      }
    }
    if (!resp.ok) {
      if (isApiErrorResponse(parsed)) {
        throw errorFromApi(parsed);
      }
      const fallback: ApiErrorResponse = {
        code: `HTTP_${resp.status}`,
        message: text || resp.statusText,
        retryable: resp.status >= 500 || resp.status === 429,
      };
      throw new OrbitError(fallback);
    }
    return parsed as T;
  }

  async health(): Promise<HealthResponse> {
    return this.requestJson<HealthResponse>("GET", "/v1/health");
  }

  async registerAgent(req: RegisterAgentRequest): Promise<AgentResponse> {
    return this.requestJson<AgentResponse>("POST", "/v1/agents", req);
  }

  async listAgents(): Promise<AgentResponse[]> {
    const res = await this.requestJson<ListAgentsResponse>("GET", "/v1/agents");
    return res.agents;
  }

  async getAgent(agentId: string): Promise<ListAgentsResponse> {
    return this.requestJson<ListAgentsResponse>("GET", `/v1/agents/${agentId}`);
  }

  async submitTask(req: SubmitTaskRequest): Promise<TaskResponse> {
    return this.requestJson<TaskResponse>("POST", "/v1/tasks", req);
  }

  async getTask(taskId: string): Promise<TaskResponse> {
    return this.requestJson<TaskResponse>("GET", `/v1/tasks/${taskId}`);
  }

  async cancelTask(
    taskId: string,
    reason: string,
    force = false,
  ): Promise<TaskResponse> {
    return this.requestJson<TaskResponse>("POST", `/v1/tasks/${taskId}/cancel`, {
      reason,
      force,
    });
  }

  async getExecution(executionId: string): Promise<ExecutionResponse> {
    return this.requestJson<ExecutionResponse>("GET", `/v1/executions/${executionId}`);
  }

  async getEvents(executionId: string): Promise<ExecutionEventsResponse> {
    return this.requestJson<ExecutionEventsResponse>(
      "GET",
      `/v1/executions/${executionId}/events`,
    );
  }

  async getCheckpoints(executionId: string): Promise<CheckpointDto[]> {
    return this.requestJson<CheckpointDto[]>(
      "GET",
      `/v1/executions/${executionId}/checkpoints`,
    );
  }

  async submitDag(req: SubmitDagRequest): Promise<SubmitDagResponse> {
    return this.requestJson<SubmitDagResponse>("POST", "/v1/workflows/dag", req);
  }

  async getWorkflow(workflowId: string): Promise<Record<string, unknown>> {
    return this.requestJson<Record<string, unknown>>(
      "GET",
      `/v1/workflows/${workflowId}`,
    );
  }

  async listState(params?: {
    scope?: StateScope;
    scopeId?: string;
  }): Promise<StateSummaryDto[]> {
    const qs = new URLSearchParams();
    if (params?.scope) qs.set("scope_kind", params.scope);
    if (params?.scopeId) qs.set("scope_id", params.scopeId);
    const suffix = qs.size > 0 ? `?${qs.toString()}` : "";
    return this.requestJson<StateSummaryDto[]>("GET", `/v1/state${suffix}`);
  }

  async searchState(req: SearchStateRequest): Promise<SearchStateResponse> {
    return this.requestJson<SearchStateResponse>("POST", "/v1/state/search", req);
  }

  async writeState(
    scope: StateScope,
    scopeId: string,
    key: string,
    req: PutStateRequest,
    extraHeaders?: Record<string, string>,
  ): Promise<StateEntryResponse> {
    return this.requestJson<StateEntryResponse>(
      "PUT",
      `/v1/state/${scope}/${scopeId}/${key}`,
      req,
      extraHeaders,
    );
  }

  async readState(
    scope: StateScope,
    scopeId: string,
    key: string,
    extraHeaders?: Record<string, string>,
  ): Promise<StateEntryResponse> {
    return this.requestJson<StateEntryResponse>(
      "GET",
      `/v1/state/${scope}/${scopeId}/${key}`,
      undefined,
      extraHeaders,
    );
  }

  async stateTx(req: StateTxRequest): Promise<StateTxResponse> {
    return this.requestJson<StateTxResponse>("POST", "/v1/state/tx", req);
  }

  async steerTask(
    taskId: string,
    req: SteerTaskRequest,
  ): Promise<SteeringDirectiveDto> {
    return this.requestJson<SteeringDirectiveDto>(
      "POST",
      `/v1/tasks/${taskId}/steer`,
      req,
    );
  }

  async listSteering(taskId: string): Promise<ListSteeringResponse> {
    return this.requestJson<ListSteeringResponse>(
      "GET",
      `/v1/tasks/${taskId}/steering`,
    );
  }

  async clearSteeringDirective(
    taskId: string,
    directiveId: string,
  ): Promise<ClearSteeringResponse> {
    return this.requestJson<ClearSteeringResponse>(
      "DELETE",
      `/v1/tasks/${taskId}/steer/${directiveId}`,
    );
  }

  async buildContext(req: BuildContextRequest): Promise<ContextBundleResponse> {
    return this.requestJson<ContextBundleResponse>(
      "POST",
      "/v1/context/build",
      req,
    );
  }

  async listContextBundles(
    workflowId: string,
  ): Promise<ListContextBundlesResponse> {
    return this.requestJson<ListContextBundlesResponse>(
      "GET",
      `/v1/workflows/${workflowId}/context-bundles`,
    );
  }

  async runVerification(
    req: RunVerificationRequest,
  ): Promise<VerificationResponse> {
    return this.requestJson<VerificationResponse>(
      "POST",
      "/v1/verifications/run",
      req,
    );
  }

  async listVerifications(
    workflowId: string,
  ): Promise<ListVerificationsResponse> {
    return this.requestJson<ListVerificationsResponse>(
      "GET",
      `/v1/workflows/${workflowId}/verifications`,
    );
  }

  async chatCompletions(
    req: ChatCompletionRequest,
    extraHeaders?: Record<string, string>,
  ): Promise<Record<string, unknown>> {
    return this.requestJson<Record<string, unknown>>(
      "POST",
      "/v1/chat/completions",
      { ...req, stream: false },
      extraHeaders,
    );
  }

  async responsesCreate(
    req: Record<string, unknown>,
    extraHeaders?: Record<string, string>,
  ): Promise<Record<string, unknown>> {
    return this.requestJson<Record<string, unknown>>(
      "POST",
      "/v1/responses",
      { ...req, stream: false },
      extraHeaders,
    );
  }

  async createEmbeddings(
    req: Record<string, unknown>,
    extraHeaders?: Record<string, string>,
  ): Promise<Record<string, unknown>> {
    return this.requestJson<Record<string, unknown>>(
      "POST",
      "/v1/embeddings",
      req,
      extraHeaders,
    );
  }

  async *streamChatCompletions(
    req: ChatCompletionRequest,
    extraHeaders?: Record<string, string>,
  ): AsyncGenerator<ChatCompletionChunk> {
    const headers: Record<string, string> = {
      "content-type": "application/json",
      accept: "text/event-stream",
    };
    if (this.apiKey) {
      headers.authorization = `Bearer ${this.apiKey}`;
    }
    if (extraHeaders) {
      Object.assign(headers, extraHeaders);
    }
    const resp = await fetch(`${this.baseUrl}/v1/chat/completions`, {
      method: "POST",
      headers,
      body: JSON.stringify({ ...req, stream: true }),
      signal: AbortSignal.timeout(Math.max(this.timeoutMs, 180_000)),
    });
    if (!resp.ok || !resp.body) {
      const text = await resp.text();
      let parsed: unknown;
      try {
        parsed = text.length > 0 ? JSON.parse(text) : undefined;
      } catch {
        parsed = undefined;
      }
      if (isApiErrorResponse(parsed)) {
        throw errorFromApi(parsed);
      }
      throw new OrbitError({
        code: `HTTP_${resp.status}`,
        message: text || resp.statusText,
        retryable: resp.status >= 500 || resp.status === 429,
      });
    }

    const reader = resp.body.getReader();
    const decoder = new TextDecoder("utf-8");
    let buffer = "";

    const parseLines = function* (block: string): Generator<ChatCompletionChunk> {
      const lines = block.split(/\r?\n/);
      const dataLines: string[] = [];
      for (const line of lines) {
        if (line.startsWith("data:")) {
          dataLines.push(line.slice(5).trimStart());
        }
      }
      if (dataLines.length === 0) return;
      const payload = dataLines.join("\n").trim();
      if (!payload || payload === "[DONE]") return;
      yield JSON.parse(payload) as ChatCompletionChunk;
    };

    try {
      while (true) {
        const { value, done } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });
        for (;;) {
          const lfIdx = buffer.indexOf("\n\n");
          const crlfIdx = buffer.indexOf("\r\n\r\n");
          let sepIdx = -1;
          let sepLen = 0;
          if (lfIdx !== -1 && (crlfIdx === -1 || lfIdx < crlfIdx)) {
            sepIdx = lfIdx;
            sepLen = 2;
          } else if (crlfIdx !== -1) {
            sepIdx = crlfIdx;
            sepLen = 4;
          }
          if (sepIdx === -1) break;
          const block = buffer.slice(0, sepIdx);
          buffer = buffer.slice(sepIdx + sepLen);
          yield* parseLines(block);
        }
      }
      buffer += decoder.decode();
      if (buffer.trim().length > 0) {
        yield* parseLines(buffer);
      }
    } finally {
      await reader.cancel().catch(() => {});
      reader.releaseLock();
    }
  }

  async listProviders(): Promise<ProviderResponse[]> {
    const res = await this.requestJson<ListProvidersResponse>(
      "GET",
      "/v1/providers",
    );
    return res.providers;
  }

  async searchTools(req: ToolSearchRequest): Promise<ToolSearchResponse> {
    return this.requestJson<ToolSearchResponse>("POST", "/v1/tools/search", req);
  }

  async invokeTool(
    req: InvokeToolRequest,
    extraHeaders?: Record<string, string>,
  ): Promise<InvokeToolResponse> {
    return this.requestJson<InvokeToolResponse>(
      "POST",
      "/v1/tools/invoke",
      req,
      extraHeaders,
    );
  }

  async invokeToolBatch(req: ToolBatchRequest): Promise<ToolBatchResponse> {
    return this.requestJson<ToolBatchResponse>("POST", "/v1/tools/batch", req);
  }

  async compactContext(
    req: CompactContextRequest,
  ): Promise<CompactContextResponse> {
    return this.requestJson<CompactContextResponse>(
      "POST",
      "/v1/context/compact",
      req,
    );
  }

  async quarantinedExtract(
    req: QuarantinedExtractRequest,
  ): Promise<QuarantinedExtractResponse> {
    return this.requestJson<QuarantinedExtractResponse>(
      "POST",
      "/v1/quarantine/extract",
      req,
    );
  }

  async workerComplete(
    taskId: string,
    attemptEpoch: number,
    output: unknown,
    taskToken?: string,
  ): Promise<TaskResponse> {
    const extra: Record<string, string> = {
      "x-orbit-task-id": taskId,
      "x-orbit-attempt-epoch": String(attemptEpoch),
    };
    if (taskToken) {
      extra.authorization = `Bearer ${taskToken}`;
    }
    return this.requestJson<TaskResponse>(
      "POST",
      `/v1/tasks/${taskId}/worker-complete`,
      { attempt_epoch: attemptEpoch, output },
      extra,
    );
  }

  async workerFail(
    taskId: string,
    attemptEpoch: number,
    error: string,
    retryable = false,
    taskToken?: string,
  ): Promise<TaskResponse> {
    const extra: Record<string, string> = {
      "x-orbit-task-id": taskId,
      "x-orbit-attempt-epoch": String(attemptEpoch),
    };
    if (taskToken) {
      extra.authorization = `Bearer ${taskToken}`;
    }
    return this.requestJson<TaskResponse>(
      "POST",
      `/v1/tasks/${taskId}/worker-fail`,
      { attempt_epoch: attemptEpoch, error, retryable },
      extra,
    );
  }

  async createTenant(req: {
    tenant_id: string;
    display_name: string;
    quota?: Record<string, unknown>;
  }): Promise<TenantRecord> {
    const res = await this.requestJson<{ tenant: TenantRecord }>(
      "POST",
      "/v1/tenants",
      req,
    );
    return res.tenant;
  }

  async listTenants(): Promise<TenantRecord[]> {
    const res = await this.requestJson<{ tenants: TenantRecord[] }>(
      "GET",
      "/v1/tenants",
    );
    return res.tenants;
  }

  async createApiKey(
    tenantId: string,
    req: { name: string; roles: string[]; expires_in_seconds?: number },
  ): Promise<{ key: ApiKeyDto; plaintext_key: string }> {
    return this.requestJson<{ key: ApiKeyDto; plaintext_key: string }>(
      "POST",
      "/v1/auth/keys",
      { tenant_id: tenantId, ...req },
    );
  }

  async exportAudit(params?: {
    since?: string;
    limit?: number;
  }): Promise<AuditExportResponse> {
    const qs = new URLSearchParams();
    if (params?.since) qs.set("since", params.since);
    if (params?.limit !== undefined) qs.set("limit", String(params.limit));
    const suffix = qs.size > 0 ? `?${qs.toString()}` : "";
    return this.requestJson<AuditExportResponse>(
      "GET",
      `/v1/audit/export${suffix}`,
    );
  }

  async upsertProviderKey(
    provider: string,
    apiKey: string,
  ): Promise<Record<string, unknown>> {
    return this.requestJson<Record<string, unknown>>(
      "PUT",
      `/v1/tenant/provider-keys/${encodeURIComponent(provider)}`,
      { api_key: apiKey },
    );
  }

  async listProviderKeys(): Promise<{ keys: Array<Record<string, unknown>> }> {
    return this.requestJson<{ keys: Array<Record<string, unknown>> }>(
      "GET",
      "/v1/tenant/provider-keys",
    );
  }

  async deleteProviderKey(
    provider: string,
  ): Promise<{ provider: string; deleted: boolean }> {
    return this.requestJson<{ provider: string; deleted: boolean }>(
      "DELETE",
      `/v1/tenant/provider-keys/${encodeURIComponent(provider)}`,
    );
  }

  async getCredits(): Promise<Record<string, unknown>> {
    return this.requestJson<Record<string, unknown>>(
      "GET",
      "/v1/tenant/credits",
    );
  }

  async topupTenantCredits(
    tenantId: string,
    req: {
      amount_nano_usd: number;
      external_ref?: string;
      kind?: string;
      description?: string;
      enforce_credits?: boolean;
    },
  ): Promise<Record<string, unknown>> {
    return this.requestJson<Record<string, unknown>>(
      "POST",
      `/v1/tenants/${encodeURIComponent(tenantId)}/credits/topup`,
      req,
    );
  }

  async getGuardrails(): Promise<Record<string, unknown>> {
    return this.requestJson<Record<string, unknown>>(
      "GET",
      "/v1/tenant/guardrails",
    );
  }

  async updateGuardrails(req: {
    pii_mode?: string;
    pii_preset?: string;
    daily_spend_cap_nano_usd?: number;
    enforce_loop_healing?: boolean;
    enforce_disclosed_tool_surface?: boolean;
  }): Promise<Record<string, unknown>> {
    return this.requestJson<Record<string, unknown>>(
      "PUT",
      "/v1/tenant/guardrails",
      req,
    );
  }

  async declassifyProvenance(
    taskId: string,
    req: { value_ref: string; sink_tool_name: string; reason?: string },
  ): Promise<{
    task_id: string;
    value_ref: string;
    sink_tool_name: string;
    declassified: boolean;
  }> {
    return this.requestJson(
      "POST",
      `/v1/tasks/${encodeURIComponent(taskId)}/provenance/declassify`,
      req,
    );
  }

  async getMetrics(): Promise<MetricsSnapshotResponse> {
    return this.requestJson<MetricsSnapshotResponse>("GET", "/v1/metrics");
  }

  // ------------------------------------------------------------------
  // Feature 1 (F1.1–F1.3): Workspaces, Quarantine, Receipts & Recovery
  // ------------------------------------------------------------------

  async registerWorkspace(req: {
    name: string;
    root_path: string;
    project_id?: string | null;
    enforcement_policy?: "strict_os_enforced" | "allow_dev_fallback";
  }): Promise<import("./types.js").WorkspaceDto> {
    return this.requestJson("POST", "/v1/workspaces", req);
  }

  async listWorkspaces(): Promise<import("./types.js").ListWorkspacesResponse> {
    return this.requestJson("GET", "/v1/workspaces");
  }

  async listWorkspaceFiles(
    workspaceId: string,
  ): Promise<import("./types.js").ListWorkspaceFilesResponse> {
    return this.requestJson(
      "GET",
      `/v1/workspaces/${encodeURIComponent(workspaceId)}/files`,
    );
  }

  async listWorkspaceLeases(
    workspaceId: string,
  ): Promise<import("./types.js").ListWorkspaceLeasesResponse> {
    return this.requestJson(
      "GET",
      `/v1/workspaces/${encodeURIComponent(workspaceId)}/leases`,
    );
  }

  async workspaceRead(
    workspaceId: string,
    req: { rel_path: string; attempt_epoch?: number; task_id?: string },
    extraHeaders?: Record<string, string>,
  ): Promise<import("./types.js").WorkspaceReadResponse> {
    const headers: Record<string, string> = { ...(extraHeaders ?? {}) };
    if (req.task_id) headers["x-orbit-task-id"] = req.task_id;
    if (req.attempt_epoch !== undefined) {
      headers["x-orbit-attempt-epoch"] = String(req.attempt_epoch);
    }
    return this.requestJson(
      "POST",
      `/v1/workspaces/${encodeURIComponent(workspaceId)}/read`,
      req,
      Object.keys(headers).length > 0 ? headers : undefined,
    );
  }

  async workspaceCommit(
    workspaceId: string,
    req: {
      attempt_epoch: number;
      task_id?: string;
      sandbox_enforcement_tier: string;
      ops: Array<Record<string, unknown>>;
      base_tree_sha?: string;
      post_tree_sha?: string;
      diff_text?: string;
      reservation_ttl_secs?: number;
    },
    extraHeaders?: Record<string, string>,
  ): Promise<import("./types.js").WorkspaceCommitResponse> {
    const headers: Record<string, string> = { ...(extraHeaders ?? {}) };
    if (req.task_id) headers["x-orbit-task-id"] = req.task_id;
    headers["x-orbit-attempt-epoch"] = String(req.attempt_epoch);
    return this.requestJson(
      "POST",
      `/v1/workspaces/${encodeURIComponent(workspaceId)}/commit`,
      req,
      headers,
    );
  }

  async quarantineTask(
    taskId: string,
    reason: string,
  ): Promise<Record<string, unknown>> {
    return this.requestJson(
      "POST",
      `/v1/tasks/${encodeURIComponent(taskId)}/quarantine`,
      { reason },
    );
  }

  async clearTaskQuarantine(taskId: string): Promise<Record<string, unknown>> {
    return this.requestJson(
      "POST",
      `/v1/tasks/${encodeURIComponent(taskId)}/quarantine/clear`,
      {},
    );
  }

  async listReceipts(taskId?: string): Promise<Record<string, unknown>> {
    const q = taskId ? `?task_id=${encodeURIComponent(taskId)}` : "";
    return this.requestJson("GET", `/v1/receipts${q}`);
  }

  async getReceipt(receiptId: string): Promise<Record<string, unknown>> {
    return this.requestJson(
      "GET",
      `/v1/receipts/${encodeURIComponent(receiptId)}`,
    );
  }

  async verifyReceipt(
    receiptId: string,
    strictRejectRevoked = false,
  ): Promise<import("./types.js").VerifyReceiptResponse> {
    return this.requestJson(
      "POST",
      `/v1/receipts/${encodeURIComponent(receiptId)}/verify`,
      { strict_reject_revoked: strictRejectRevoked },
    );
  }

  async listReceiptKeys(): Promise<import("./types.js").ReceiptKeyringResponse> {
    return this.requestJson("GET", "/v1/keys/receipts");
  }

  async rotateReceiptKey(): Promise<Record<string, unknown>> {
    return this.requestJson("POST", "/v1/keys/receipts/rotate");
  }

  async revokeReceiptKey(
    kid: string,
    reason: string,
  ): Promise<import("./types.js").SigningKeyRecord> {
    return this.requestJson(
      "POST",
      `/v1/keys/receipts/${encodeURIComponent(kid)}/revoke`,
      { reason },
    );
  }

  async listActionOutcomeEvidence(
    taskId?: string,
    limit = 100,
  ): Promise<Record<string, unknown>> {
    const params = new URLSearchParams({ limit: String(limit) });
    if (taskId) params.set("task_id", taskId);
    return this.requestJson(
      "GET",
      `/v1/evidence/action-outcomes?${params.toString()}`,
    );
  }

  async previewRecovery(
    workspaceId: string,
    req: {
      target_task_id: string;
      scope: import("./types.js").RecoveryScope;
      acknowledge_irreversible_effects?: boolean;
    },
  ): Promise<import("./types.js").RecoveryPreviewResponse> {
    return this.requestJson(
      "POST",
      `/v1/workspaces/${encodeURIComponent(workspaceId)}/recover/preview`,
      {
        target_task_id: req.target_task_id,
        scope: req.scope,
        acknowledge_irreversible_effects:
          req.acknowledge_irreversible_effects ?? false,
      },
    );
  }

  async executeRecovery(
    workspaceId: string,
    req: {
      target_task_id: string;
      scope: import("./types.js").RecoveryScope;
      acknowledge_irreversible_effects?: boolean;
      skip_conflicted_files?: boolean;
      run_saga_compensations?: boolean;
    },
  ): Promise<import("./types.js").ExecuteRecoveryResponse> {
    return this.requestJson(
      "POST",
      `/v1/workspaces/${encodeURIComponent(workspaceId)}/recover/revert`,
      {
        target_task_id: req.target_task_id,
        scope: req.scope,
        acknowledge_irreversible_effects:
          req.acknowledge_irreversible_effects ?? false,
        skip_conflicted_files: req.skip_conflicted_files ?? false,
        run_saga_compensations: req.run_saga_compensations ?? false,
      },
    );
  }

  async honestReplay(
    taskId: string,
    req: {
      mode: import("./types.js").HonestReplayMode;
      workspace_id?: string;
      fork_after_step?: string;
      expected_base_tree_sha?: string;
    },
  ): Promise<import("./types.js").HonestReplayResponse> {
    return this.requestJson(
      "POST",
      `/v1/tasks/${encodeURIComponent(taskId)}/replay/honest`,
      req,
    );
  }

  async registerSagaCompensator(
    toolId: string,
    req: {
      compensator_tool_id: string;
      arg_mapping_json?: Record<string, unknown>;
      reversibility_class?: string;
    },
  ): Promise<import("./types.js").SagaCompensatorDto> {
    return this.requestJson(
      "POST",
      `/v1/tools/${encodeURIComponent(toolId)}/compensator`,
      req,
    );
  }

  async listRecoveryExecutions(
    workspaceId?: string,
    limit = 100,
  ): Promise<import("./types.js").ListRecoveryExecutionsResponse> {
    const params = new URLSearchParams({ limit: String(limit) });
    if (workspaceId) params.set("workspace_id", workspaceId);
    return this.requestJson("GET", `/v1/recovery/executions?${params.toString()}`);
  }

  // ------------------------------------------------------------------
  // Feature 2 (F2.1–F2.3): Worker Cards, Gatekeeper & Earned Autonomy
  // ------------------------------------------------------------------

  async registerWorkerCard(req: {
    manifest?: Record<string, unknown>;
    manifest_yaml?: string;
  }): Promise<Record<string, unknown>> {
    return this.requestJson("POST", "/v1/worker-cards", req);
  }

  async validateWorkerCard(req: {
    manifest?: Record<string, unknown>;
    manifest_yaml?: string;
  }): Promise<Record<string, unknown>> {
    return this.requestJson("POST", "/v1/worker-cards/validate", req);
  }

  async listWorkerCards(opts?: {
    slug?: string;
    status?: string;
    limit?: number;
  }): Promise<Record<string, unknown>> {
    const params = new URLSearchParams();
    if (opts?.slug) params.set("slug", opts.slug);
    if (opts?.status) params.set("status", opts.status);
    if (opts?.limit) params.set("limit", String(opts.limit));
    const qs = params.toString() ? `?${params.toString()}` : "";
    return this.requestJson("GET", `/v1/worker-cards${qs}`);
  }

  async getWorkerCard(cardId: string): Promise<Record<string, unknown>> {
    return this.requestJson("GET", `/v1/worker-cards/${encodeURIComponent(cardId)}`);
  }

  async revokeWorkerCard(
    cardId: string,
    reason: string,
  ): Promise<Record<string, unknown>> {
    return this.requestJson(
      "POST",
      `/v1/worker-cards/${encodeURIComponent(cardId)}/revoke`,
      { reason },
    );
  }

  async getWorkerCardA2a(cardId: string): Promise<Record<string, unknown>> {
    return this.requestJson(
      "GET",
      `/v1/worker-cards/${encodeURIComponent(cardId)}/a2a-card`,
    );
  }

  async evaluateGatekeeper(
    req: Record<string, unknown>,
  ): Promise<Record<string, unknown>> {
    return this.requestJson("POST", "/v1/gatekeeper/evaluate", req);
  }

  async getCardAutonomy(cardId: string): Promise<Record<string, unknown>> {
    return this.requestJson(
      "GET",
      `/v1/worker-cards/${encodeURIComponent(cardId)}/autonomy`,
    );
  }

  async requestTrustPromotion(
    cardId: string,
    req: Record<string, unknown>,
  ): Promise<Record<string, unknown>> {
    return this.requestJson(
      "POST",
      `/v1/worker-cards/${encodeURIComponent(cardId)}/promotions`,
      req,
    );
  }

  async listTrustPromotions(status?: string): Promise<Record<string, unknown>> {
    const qs = status ? `?status=${encodeURIComponent(status)}` : "";
    return this.requestJson("GET", `/v1/autonomy/promotions${qs}`);
  }

  async decideTrustPromotion(
    requestId: string,
    approve: boolean,
    note = "",
  ): Promise<Record<string, unknown>> {
    return this.requestJson(
      "POST",
      `/v1/autonomy/promotions/${encodeURIComponent(requestId)}/decide`,
      { approve, note },
    );
  }

  async evaluateCardDrift(
    cardId: string,
    req: Record<string, unknown> = {},
  ): Promise<Record<string, unknown>> {
    return this.requestJson(
      "POST",
      `/v1/worker-cards/${encodeURIComponent(cardId)}/evaluate-drift`,
      req,
    );
  }

  async listCardAuditLog(cardId: string): Promise<Record<string, unknown>> {
    return this.requestJson(
      "GET",
      `/v1/worker-cards/${encodeURIComponent(cardId)}/audit-log`,
    );
  }

  async listCardSchedules(): Promise<Record<string, unknown>> {
    return this.requestJson("GET", "/v1/schedules");
  }

  async triggerCardSchedule(
    scheduleId: string,
  ): Promise<Record<string, unknown>> {
    return this.requestJson(
      "POST",
      `/v1/schedules/${encodeURIComponent(scheduleId)}/trigger`,
    );
  }
}
