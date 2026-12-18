export const PROTOCOL_VERSION = "v1" as const;
export const MAX_IPC_FRAME_BYTES = 4 * 1024 * 1024;

export type TaskState =
  | "created"
  | "queued"
  | "running"
  | "waiting_sync"
  | "paused"
  | "recovering"
  | "completed"
  | "failed"
  | "cancelled";

export type TaskPriority = "critical" | "high" | "normal" | "low";

export type ExecutionMode = "live" | "recorded_replay" | "hybrid_fork";

export type CheckpointKind = "step" | "llm_response" | "tool_response";

export type EffectOutcomeKind = "succeeded" | "failed_safe" | "outcome_unknown";

export type DagFailurePolicy = "fail_fast" | "cancel_downstream" | "continue_with_error";

export type StateScope = "private_agent" | "task" | "workflow" | "shared_project";

export type ConflictPolicy =
  | "reject_stale"
  | "serialize_queue"
  | "exclusive_lock"
  | "structured_merge"
  | "escalate";

export type Capability =
  | { kind: "llm"; model: string }
  | { kind: "mcp_tool"; server: string; tool: string }
  | { kind: "fs_read"; path_prefix: string }
  | { kind: "fs_write"; path_prefix: string }
  | { kind: "net_egress"; host: string }
  | { kind: "state_read"; namespace: string }
  | { kind: "state_write"; namespace: string };

export interface CapabilityGrantDto {
  grant_id: string;
  capability: Capability;
  expires_at: string;
}

export interface BudgetLimits {
  cost_nano_usd?: number | null;
  input_tokens?: number | null;
  output_tokens?: number | null;
  model_calls?: number | null;
  tool_calls?: number | null;
  runtime_seconds?: number | null;
}

export interface BudgetDelta {
  cost_nano_usd: number;
  input_tokens: number;
  output_tokens: number;
  model_calls: number;
  tool_calls: number;
  runtime_seconds: number;
}

export type PayloadRef =
  | { storage: "inline"; media_type: string; body: string }
  | { storage: "blob"; digest: string; media_type: string; byte_len: number };

export interface ApiErrorResponse {
  code: string;
  message: string;
  retryable: boolean;
  request_id?: string | null;
  details?: unknown;
}

export interface HealthResponse {
  status: string;
  sqlite_version: string;
  sqlite_min_supported: string;
  sqlite_journal_mode: string;
  sqlite_synchronous: string;
  storage_status: string;
  active_tasks: number;
  queued_tasks: number;
  max_concurrency: number;
}

export interface RegisterAgentRequest {
  agent_id: string;
  version: string;
  name: string;
  runtime: string;
  entrypoint: string;
  capability_ceiling: CapabilityGrantDto[];
  default_budget: BudgetLimits;
  checkpoint_schema_version: number;
}

export interface AgentResponse {
  agent_id: string;
  version: string;
  name: string;
  runtime: string;
  entrypoint: string;
  status: "active" | "paused" | "deprecated" | "deregistered";
  checkpoint_schema_version: number;
  created_at: string;
}

export interface ListAgentsResponse {
  agents: AgentResponse[];
}

export interface SubmitTaskRequest {
  workflow_id: string;
  agent_id: string;
  agent_version: string;
  idempotency_key: string;
  priority?: TaskPriority;
  input: unknown;
  requested_capabilities?: CapabilityGrantDto[];
  budget_override?: BudgetLimits;
  deadline_at?: string;
  required_tags?: string[];
  supervision_policy?: Record<string, unknown>;
}

export interface TaskResponse {
  task_id: string;
  workflow_id: string;
  agent_id: string;
  agent_version: string;
  state: TaskState;
  attempt_epoch: number;
  priority: TaskPriority;
  budget_usage: BudgetDelta;
  output?: unknown;
  deadline_at?: string | null;
  required_tags?: string[];
  parent_task_id?: string | null;
  dag_node_key?: string | null;
  supervision_restarts?: number;
  created_at: string;
  updated_at: string;
}

export interface ExecutionResponse {
  execution_id: string;
  task_id: string;
  attempt_epoch: number;
  state: TaskState;
  execution_mode: ExecutionMode;
}

export interface EventItemDto {
  seq_id: number;
  ts: string;
  workflow_id: string;
  task_id?: string | null;
  attempt_epoch?: number | null;
  execution_mode: ExecutionMode;
  kind: string;
  detail: unknown;
}

export interface ExecutionEventsResponse {
  execution_id: string;
  events: EventItemDto[];
}

export interface CheckpointDto {
  task_id: string;
  step_key: string;
  attempt_epoch: number;
  schema_version: number;
  kind: CheckpointKind;
  payload_ref: PayloadRef;
  payload_digest: string;
  request_digest?: string | null;
  cost_nano_usd: number;
  created_at: string;
}

export interface DagNodeSpec {
  node_key: string;
  agent_id: string;
  agent_version: string;
  priority?: TaskPriority;
  input: unknown;
  depends_on?: string[];
  requested_capabilities?: CapabilityGrantDto[];
  budget_override?: BudgetLimits;
  deadline_at?: string;
  required_tags?: string[];
}

export interface SubmitDagRequest {
  workflow_id: string;
  failure_policy?: DagFailurePolicy;
  supervision_policy?: Record<string, unknown>;
  nodes: DagNodeSpec[];
}

export interface SubmitDagResponse {
  workflow_id: string;
  task_ids_by_node: Record<string, string>;
  root_task_ids: string[];
  waiting_task_ids: string[];
}

export interface StateSummaryDto {
  scope: StateScope;
  scope_id: string;
  key: string;
  version: number;
  conflict_policy: ConflictPolicy;
  offloaded: boolean;
  expires_at?: string | null;
  updated_at: string;
}

export interface StateEntryResponse {
  scope: StateScope;
  scope_id: string;
  key: string;
  version: number;
  value: unknown;
  acl: { owner: string; readers: string[]; writers: string[] };
  conflict_policy: ConflictPolicy;
  taint_state: Record<string, unknown>;
  offloaded: boolean;
  payload_ref?: PayloadRef | null;
  expires_at?: string | null;
  updated_by_task_id?: string | null;
  updated_at: string;
}

export interface MetricsSnapshotResponse {
  tasks_total: number;
  tasks_completed: number;
  tasks_failed: number;
  tasks_paused: number;
  task_success_rate: number;
  measured_input_tokens: number;
  measured_output_tokens: number;
  measured_cost_nano_usd: number;
  llm_calls_total: number;
  tool_calls_total: number;
  state_conflicts_total: number;
  queue_depth: number;
  active_workers: number;
}

export type IpcMessage =
  | {
      type: "worker_register";
      worker_id: string;
      runtime: string;
      pid: number;
      capabilities: string[];
      max_concurrent_tasks: number;
      capabilities_tags: string[];
    }
  | {
      type: "worker_shutdown";
      reason: string;
    }
  | {
      type: "worker_heartbeat";
      worker_id: string;
      active_tasks: string[];
    }
  | {
      type: "task_dispatch";
      task_id: string;
      attempt_epoch: number;
      entrypoint: string;
      input: unknown;
      checkpoints?: CheckpointDto[];
      execution_mode?: ExecutionMode;
      fork_after_step?: string | null;
      dependency_outputs?: unknown;
      barrier_results?: unknown;
    }
  | {
      type: "task_cancel";
      task_id: string;
      attempt_epoch: number;
      reason: string;
      grace_ms: number;
    }
  | {
      type: "checkpoint_commit";
      step_key: string;
      schema_version: number;
      kind: CheckpointKind;
      payload_ref: PayloadRef;
      payload_digest: string;
      request_digest?: string | null;
      cost_nano_usd: number;
    }
  | {
      type: "effect_begin";
      effect_id: string;
      capability: Capability;
      idempotency_key: string;
      request_digest: string;
    }
  | {
      type: "effect_complete";
      effect_id: string;
      outcome: EffectOutcomeKind;
      receipt_ref?: PayloadRef | null;
    }
  | {
      type: "task_complete";
      output: unknown;
    }
  | {
      type: "task_fail";
      code: string;
      message: string;
      retryable: boolean;
    }
  | {
      type: "ack";
      acked_request_id: string;
    }
  | {
      type: "error";
      error: ApiErrorResponse;
    };

export interface IpcEnvelope {
  protocol_version: string;
  request_id: string;
  correlation_id: string;
  task_id?: string | null;
  attempt_epoch?: number | null;
  traceparent?: string | null;
  sent_at: string;
  payload: IpcMessage;
}
