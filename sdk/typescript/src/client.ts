import { OrbitError, isApiErrorResponse } from "./errors.js";
import type {
  AgentResponse,
  ApiErrorResponse,
  CheckpointDto,
  ExecutionEventsResponse,
  ExecutionResponse,
  HealthResponse,
  ListAgentsResponse,
  MetricsSnapshotResponse,
  RegisterAgentRequest,
  StateEntryResponse,
  StateScope,
  StateSummaryDto,
  SubmitDagRequest,
  SubmitDagResponse,
  SubmitTaskRequest,
  TaskResponse,
} from "./types.js";

export interface OrbitClientOptions {
  baseUrl?: string;
  apiKey?: string;
}

export class OrbitClient {
  private readonly baseUrl: string;
  private readonly apiKey?: string;

  constructor(options: OrbitClientOptions = {}) {
    this.baseUrl = (options.baseUrl ?? "http://127.0.0.1:8080").replace(/\/+$/, "");
    this.apiKey = options.apiKey;
  }

  private async requestJson<T>(
    method: string,
    path: string,
    body?: unknown,
  ): Promise<T> {
    const headers: Record<string, string> = {};
    if (body !== undefined) {
      headers["content-type"] = "application/json";
    }
    if (this.apiKey) {
      headers.authorization = `Bearer ${this.apiKey}`;
    }
    const resp = await fetch(`${this.baseUrl}${path}`, {
      method,
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const text = await resp.text();
    const parsed = text.length > 0 ? (JSON.parse(text) as unknown) : undefined;
    if (!resp.ok) {
      if (isApiErrorResponse(parsed)) {
        throw new OrbitError(parsed);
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

  async getAgent(agentId: string): Promise<AgentResponse> {
    return this.requestJson<AgentResponse>("GET", `/v1/agents/${agentId}`);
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
      `/v1/tasks/${executionId}/checkpoints`,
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

  async getState(
    scope: StateScope,
    scopeId: string,
    key: string,
  ): Promise<StateEntryResponse> {
    return this.requestJson<StateEntryResponse>(
      "GET",
      `/v1/state/${scope}/${scopeId}/${key}`,
    );
  }

  async getMetrics(): Promise<MetricsSnapshotResponse> {
    return this.requestJson<MetricsSnapshotResponse>("GET", "/v1/metrics");
  }
}
