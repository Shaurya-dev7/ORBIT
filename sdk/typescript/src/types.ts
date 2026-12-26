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
  bound_params?: Record<string, unknown>;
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
  auto_steer_topics?: string[];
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
  auto_steer_topics?: string[];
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
  summary?: string | null;
  tags?: string[];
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
  summary?: string | null;
  tags?: string[];
  expires_at?: string | null;
  updated_by_task_id?: string | null;
  updated_at: string;
}

export interface PutStateRequest {
  value: unknown;
  expected_version?: number;
  conflict_policy?: ConflictPolicy;
  summary?: string | null;
  tags?: string[];
  embedding?: number[] | null;
  embedding_model?: string | null;
  ttl_seconds?: number | null;
  acl?: Record<string, unknown> | null;
}

export interface StateTxOp {
  op: "put" | "delete";
  scope: StateScope;
  scope_id: string;
  key: string;
  value?: unknown;
  expected_version?: number;
  conflict_policy?: ConflictPolicy;
  summary?: string | null;
  tags?: string[];
  embedding?: number[] | null;
  embedding_model?: string | null;
  ttl_seconds?: number | null;
}

export interface StateTxRequest {
  operations: StateTxOp[];
}

export interface StateTxResponse {
  committed_entries: StateEntryResponse[];
}

export interface SearchStateRequest {
  query: string;
  scope?: StateScope | null;
  scope_kind?: StateScope | null;
  scope_id?: string | null;
  tags?: string[];
  limit?: number | null;
  hydrate_top_k?: number | null;
  max_hydrated_bytes?: number | null;
  query_embedding?: number[] | null;
  rrf_k?: number | null;
}

export interface StateSearchHitDto {
  scope: StateScope;
  scope_id: string;
  key: string;
  version: number;
  summary: string;
  tags: string[];
  snippet: string;
  score: number;
  bm25_score?: number | null;
  vector_score?: number | null;
  match_mode?: string | null;
  offloaded: boolean;
  artifact_ref?: string | null;
  hydrated_value?: unknown;
  hydrated_truncated?: boolean | null;
  taint_state: Record<string, unknown>;
  updated_at: string;
}

export interface SearchStateResponse {
  query: string;
  total_hits: number;
  hits: StateSearchHitDto[];
  tainted_by_results: boolean;
  taint_sources: string[];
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
      task_token?: string | null;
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

// ── Phase U1–U4.1 Parity Wire Contracts ──────────────────────────────────────

export interface SteerTaskRequest {
  message: string;
  priority?: string | null;
  persistent?: boolean;
}

export interface SteeringDirectiveDto {
  directive_id: string;
  task_id: string;
  source: string;
  actor: string;
  message: string;
  status: string;
  persistent?: boolean;
  created_at: string;
  consumed_at?: string | null;
  consumed_attempt_epoch?: number | null;
}

export interface ListSteeringResponse {
  task_id: string;
  directives: SteeringDirectiveDto[];
}

export interface ClearSteeringResponse {
  task_id: string;
  directive_id: string;
  cleared: boolean;
}

export interface BuildContextRequest {
  workflow_id: string;
  target_task_id: string;
  target_model_id?: string | null;
  upstream_task_ids?: string[];
  blackboard_keys?: Array<{ scope: StateScope; scope_id: string; key: string }>;
  artifact_refs?: string[];
  budget_config?: Record<string, unknown>;
}

export interface ContextBundleResponse {
  bundle: Record<string, unknown>;
}

export interface ListContextBundlesResponse {
  bundles: Array<Record<string, unknown>>;
}

export type VerificationCheckSpec =
  | { kind: "json_schema"; schema: Record<string, unknown> }
  | { kind: "required_keywords"; keywords: string[]; case_sensitive?: boolean }
  | { kind: "numeric_range"; field: string; min?: number; max?: number }
  | { kind: "llm_judge"; model?: string; rubric: string; pass_threshold?: number }
  | { kind: "inventory_grounding"; allowed_ids: string[]; strict?: boolean }
  | { kind: "atomic_claims"; claims_field?: string; evidence_corpus: string[] };

export interface AtomicClaimVerdict {
  claim: string;
  entailed: boolean;
  evidence_quote?: string | null;
  confidence?: number;
}

export interface SurgicalRepairDirective {
  target_span?: string | null;
  instruction: string;
  claims?: AtomicClaimVerdict[];
}

export interface RunVerificationRequest {
  workflow_id: string;
  target_output: unknown;
  policy: {
    checks: VerificationCheckSpec[];
    on_failure?: string;
    max_repair_attempts?: number;
  };
  plan_id?: string | null;
  task_id?: string | null;
}

export interface VerificationResponse {
  verification_id: string;
  workflow_id: string;
  verdict: string;
  checks: Array<Record<string, unknown>>;
  surgical_repair?: SurgicalRepairDirective | null;
  created_at: string;
}

export interface ListVerificationsResponse {
  verifications: VerificationResponse[];
}

export interface ChatCompletionRequest {
  model: string;
  messages: Array<Record<string, unknown>>;
  stream?: boolean;
  max_tokens?: number;
  temperature?: number;
  step_key?: string;
  routing_policy?: Record<string, unknown>;
  cache_policy?: Record<string, unknown>;
  [extra: string]: unknown;
}

export interface ChatCompletionChunk {
  id?: string;
  model?: string;
  choices?: Array<{
    index?: number;
    delta?: { role?: string; content?: string; reasoning_content?: string };
    finish_reason?: string | null;
  }>;
  usage?: Record<string, unknown>;
  [extra: string]: unknown;
}

export interface ProviderHealthDto {
  circuit_state: string;
  ewma_latency_ms: number;
  ewma_ttft_ms?: number | null;
  ewma_tpot_ms?: number | null;
  error_rate: number;
  in_flight: number;
  cooldown_remaining_secs: number;
  remaining_requests?: number | null;
  remaining_tokens?: number | null;
  total_requests: number;
  total_failures: number;
  total_rate_limits: number;
  peak_ewma_score: number;
}

export interface ProviderResponse {
  provider_id: string;
  display_name: string;
  protocol: string;
  base_url: string;
  enabled: boolean;
  configured?: boolean;
  health?: ProviderHealthDto | null;
}

export interface ListProvidersResponse {
  providers: ProviderResponse[];
}

export interface ToolSearchRequest {
  task_id: string;
  attempt_epoch: number;
  query: string;
  max_results?: number;
  include_schemas?: boolean;
  side_effect_filter?: "read_only" | "mutating";
}

export interface ToolSearchResponse {
  query: string;
  matches: Array<Record<string, unknown>>;
}

export interface InvokeToolRequest {
  tool_name: string;
  step_key?: string | null;
  idempotency_key?: string | null;
  arguments: Record<string, unknown>;
  observed_definition_digest?: string | null;
  approved_taint_override?: boolean;
}

export interface InvokeToolResponse {
  output: unknown;
  replayed?: boolean;
  taint_state?: Record<string, unknown>;
}

export interface ToolBatchRequest {
  task_id: string;
  attempt_epoch: number;
  calls: Array<{
    tool_name: string;
    step_key?: string;
    arguments: Record<string, unknown>;
  }>;
  max_concurrency?: number;
}

export interface ToolBatchResponse {
  results: Array<Record<string, unknown>>;
  wall_time_ms: number;
}

export interface CompactContextRequest {
  task_id: string;
  attempt_epoch: number;
  messages: Array<Record<string, unknown>>;
  context_window_tokens?: number;
  preserve_recent_turns?: number;
}

export interface CompactContextResponse {
  messages: Array<Record<string, unknown>>;
  stage: string;
  tokens_saved: number;
  artifact_refs?: string[];
}

export interface QuarantinedExtractPolicy {
  max_input_bytes?: number;
  max_string_field_chars?: number;
  max_fields?: number;
  require_enum_or_primitive?: boolean;
}

export interface QuarantinedExtractRequest {
  task_id: string;
  attempt_epoch: number;
  untrusted_text: string;
  extraction_goal: string;
  output_schema: Record<string, unknown>;
  model?: string | null;
  routing_policy?: Record<string, unknown> | null;
  policy?: QuarantinedExtractPolicy | null;
}

export interface QuarantinedExtractResponse {
  extracted: Record<string, unknown>;
  have_enough_information: boolean;
  model_id: string;
  provider_id: string;
  token_usage: Record<string, unknown>;
}

export interface HttpPushDispatchPayload {
  task_id: string;
  workflow_id: string;
  agent_id: string;
  attempt_epoch: number;
  input: unknown;
  checkpoints: CheckpointDto[];
  control_plane_http_url?: string | null;
  task_token?: string | null;
}

export interface WorkerCompleteRequest {
  attempt_epoch: number;
  output: unknown;
}

export interface WorkerFailRequest {
  attempt_epoch: number;
  error: string;
  retryable?: boolean;
}

export interface TenantRecord {
  tenant_id: string;
  display_name: string;
  status: string;
  quota?: Record<string, unknown>;
  created_at?: string;
}

export interface ApiKeyDto {
  key_id: string;
  tenant_id: string;
  name: string;
  key_prefix: string;
  roles: string[];
  expires_at?: string | null;
  revoked_at?: string | null;
  created_at: string;
}

export interface AuditExportResponse {
  tenant_id: string;
  exported_at: string;
  event_count: number;
  bundle_digest: string;
  events: Array<Record<string, unknown>>;
}
