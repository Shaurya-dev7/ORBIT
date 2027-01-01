export interface StorageHealthDto {
  status: string;
  sqlite_version: string;
  journal_mode: string;
  reader_pool_ok: boolean;
  writer_pool_ok: boolean;
  integrity_ok: boolean;
  artifact_store_ok: boolean;
  backend?: string;
  server_version?: string;
  artifact_backend?: string;
}

export interface HealthResponse {
  status: string;
  version: string;
  sqlite_version: string;
  wal_enabled: boolean;
  active_concurrency: number;
  queued_count: number;
  storage?: StorageHealthDto;
  grpc_enabled?: boolean;
  remote_workers_connected?: number;
  wasm_sandbox_enabled?: boolean;
  oci_sandbox_available?: boolean;
  auth_mode?: string;
  ui_enabled?: boolean;
}

export interface MetricsSnapshotResponse {
  tasks_total: number;
  tasks_completed: number;
  tasks_failed: number;
  tasks_paused: number;
  task_success_rate: number;
  recoveries_total: number;
  recovery_success_rate: number;
  measured_cost_nano_usd: number;
  estimated_cost_nano_usd: number;
  replay_avoided_cost_nano_usd: number;
  llm_calls_total: number;
  llm_calls_replayed: number;
  tool_calls_total: number;
  tool_calls_replayed: number;
}

export interface EventItemDto {
  seq_id: number;
  ts: string;
  workflow_id: string;
  task_id?: string | null;
  attempt_epoch?: number | null;
  execution_mode: string;
  kind: string;
  detail: Record<string, unknown>;
}

export interface DashboardSummaryResponse {
  tenant_id: string;
  auth_mode: string;
  health: HealthResponse;
  metrics: MetricsSnapshotResponse;
  active_tasks_count: number;
  queued_tasks_count: number;
  paused_tasks_count: number;
  completed_tasks_count: number;
  failed_tasks_count: number;
  pending_approvals_count: number;
  workers_online: number;
  workers_draining: number;
  workers_remote: number;
  recent_events: EventItemDto[];
}

export interface ActiveAgentRunDto {
  task_id: string;
  agent_id: string;
  worker_id?: string | null;
  attempt_epoch: number;
  provider?: string | null;
  model?: string | null;
  current_step?: string | null;
  state: string;
  elapsed_ms: number;
}

export interface WorkflowProgressDto {
  workflow_id: string;
  status: "running" | "paused" | "completed" | "failed" | "queued" | string;
  total_tasks: number;
  completed_tasks: number;
  running_tasks: number;
  paused_tasks: number;
  failed_tasks: number;
  progress_pct: number;
  started_at: string;
  elapsed_ms: number;
  eta_ms?: number | null;
  active_agents: ActiveAgentRunDto[];
  spent_nano_usd: number;
  saved_nano_usd: number;
  input_tokens: number;
  output_tokens: number;
  replayed_calls: number;
  cache_hits: number;
}

export interface ListWorkflowsResponse {
  workflows: WorkflowProgressDto[];
}

export interface AnalyticsTotalsDto {
  spent_measured_nano_usd: number;
  spent_estimated_nano_usd: number;
  saved_replay_nano_usd: number;
  saved_cache_nano_usd: number;
  total_saved_nano_usd: number;
  input_tokens: number;
  output_tokens: number;
  cached_tokens: number;
  tokens_per_sec_recent: number;
  cost_per_completed_task_nano_usd: number;
  context_offloaded_bytes: number;
  tasks_completed: number;
  tasks_failed: number;
  compactions_triggered?: number;
  compaction_tokens_saved?: number;
  tool_batches_executed?: number;
  tool_batch_items_executed?: number;
}

export interface SafetyShieldDto {
  crashes_recovered: number;
  outcome_unknown_paused: number;
  watchdog_loops_stopped: number;
  taint_blocks: number;
  mcp_rugpulls_quarantined: number;
  capability_denials: number;
  provider_failovers: number;
  loops_healed?: number;
  steering_interventions?: number;
}

export interface AnalyticsBucketDto {
  bucket_start: string;
  spent_nano_usd: number;
  saved_nano_usd: number;
  input_tokens: number;
  output_tokens: number;
  tasks_completed: number;
  tasks_failed: number;
}

export interface ProviderUsageDto {
  provider: string;
  calls: number;
  fallbacks: number;
  input_tokens: number;
  output_tokens: number;
  spent_nano_usd: number;
  avg_latency_ms: number;
}

export interface ModelUsageDto {
  model: string;
  provider: string;
  calls: number;
  input_tokens: number;
  output_tokens: number;
  spent_nano_usd: number;
  cache_hits: number;
  replayed_calls: number;
}

export interface AnalyticsTimeseriesResponse {
  range: string;
  totals: AnalyticsTotalsDto;
  safety_shield: SafetyShieldDto;
  buckets: AnalyticsBucketDto[];
  by_provider: ProviderUsageDto[];
  by_model: ModelUsageDto[];
}

export interface DemoSimulationResponse {
  workflow_id: string;
  task_ids: string[];
  message: string;
}

export interface TaskDto {
  task_id: string;
  workflow_id: string;
  agent_id: string;
  agent_version: string;
  priority: string;
  state: string;
  attempt_epoch: number;
  execution_mode: string;
  required_tags: string[];
  created_at: string;
  updated_at: string;
  output?: unknown;
}

export type PayloadRef =
  | { storage: "inline"; media_type: string; body: string }
  | { storage: "blob"; digest: string; media_type: string; byte_len: number };

export interface CheckpointDto {
  task_id: string;
  step_key: string;
  attempt_epoch: number;
  schema_version: number;
  kind: "step" | "llm_response" | "tool_response" | string;
  payload_ref: PayloadRef;
  payload_digest: string;
  request_digest?: string | null;
  cost_nano_usd: number;
  created_at: string;
}

export interface ReplayTaskResponse {
  replay_task_id: string;
  source_task_id: string;
  mode: string;
  status: string;
}

export interface SubmitTaskPayload {
  agent_id: string;
  agent_version: string;
  workflow_id?: string;
  idempotency_key?: string;
  input?: unknown;
  priority?: string;
  requested_capabilities?: unknown[];
}

export type EffectResolutionSource =
  | { source: "provider_reconciler" }
  | { source: "human_approval"; actor: string; note: string };

export type ResolvedEffectTarget = "succeeded" | "failed_safe";

export interface ResolveEffectRequest {
  source: EffectResolutionSource;
  resolved_status: ResolvedEffectTarget;
  receipt_ref?: PayloadRef;
}

export interface ApproveToolPinRequest {
  pinned_definition_digest: string;
}

export interface EffectResponse {
  effect_id: string;
  task_id: string;
  attempt_epoch: number;
  status: string;
  idempotency_key: string;
  receipt_ref?: PayloadRef | null;
  updated_at: string;
}

export interface ExecutionPlanResponse {
  plan_id: string;
  workflow_id: string;
  goal: string;
  status: string;
  created_at: string;
}

export interface ToolResponse {
  tool_id: string;
  name: string;
  kind: string;
  description?: string;
  pinned_definition_digest?: string;
  trust_level: string;
  side_effect_class: string;
  quarantined: boolean;
}

export interface PendingApprovalsResponse {
  outcome_unknown_effects: EffectResponse[];
  pending_plans: ExecutionPlanResponse[];
  quarantined_tools: ToolResponse[];
}

export interface WorkerDto {
  worker_id: string;
  runtime: string;
  status: string;
  is_remote: boolean;
  draining: boolean;
  active_tasks: number;
  max_concurrency: number;
  capabilities_tags: string[];
  last_heartbeat_at: string;
}

export interface ProviderAuthSchemeDto {
  kind: "bearer" | "api_key_header" | "none" | string;
  header_name?: string;
}

export interface ProviderHealthDto {
  circuit_state: "closed" | "open" | "half_open" | string;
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
  protocol: "open_ai_compatible" | "anthropic_messages" | string;
  base_url: string;
  env_api_key_names: string[];
  auth_scheme: ProviderAuthSchemeDto;
  default_headers: Record<string, string>;
  default_rpm?: number | null;
  default_tpm?: number | null;
  enabled: boolean;
  builtin: boolean;
  configured?: boolean;
  credential_configured?: boolean;
  health?: ProviderHealthDto | null;
}

export interface ModelResponse {
  model_id: string;
  provider: string;
  display_name: string;
  capabilities: string[];
  context_window_tokens: number;
  cost_tier: string;
  input_nano_usd_per_token: number;
  output_nano_usd_per_token: number;
  expected_latency_ms: number;
  health: string;
  enabled: boolean;
}

export interface AgentDto {
  agent_id: string;
  version: string;
  name: string;
  runtime: string;
  entrypoint: string;
  status: string;
}

export interface TenantDto {
  tenant_id: string;
  display_name: string;
  status: "active" | "suspended";
  created_at: string;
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
  events: EventItemDto[];
}

export interface SteeringDirectiveDto {
  directive_id: string;
  task_id: string;
  source: string;
  actor: string;
  message: string;
  status: "pending" | "consumed" | string;
  created_at: string;
  consumed_at?: string | null;
  consumed_attempt_epoch?: number | null;
}

export interface ListSteeringResponse {
  task_id: string;
  directives: SteeringDirectiveDto[];
}

export interface SearchStateRequest {
  query: string;
  scope?: string | null;
  scope_kind?: string | null;
  scope_id?: string | null;
  tags?: string[];
  limit?: number | null;
  hydrate_top_k?: number | null;
  max_hydrated_bytes?: number | null;
  query_embedding?: number[] | null;
  rrf_k?: number | null;
}

export interface StateSearchHitDto {
  scope_kind: string;
  scope_id: string;
  key: string;
  version: number;
  summary: string;
  tags: string[];
  snippet?: string | null;
  score: number;
  byte_len: number;
  vector_score?: number | null;
  match_mode?: string | null;
  artifact_ref?: string | null;
  hydrated_value?: unknown;
  hydrated_truncated?: boolean;
  taint_state: Record<string, unknown>;
  updated_at: string;
}

export interface SearchStateResponse {
  query: string;
  total_hits: number;
  task_taint?: Record<string, unknown> | null;
  hits: StateSearchHitDto[];
}

// ---------------------------------------------------------------------------
// Feature 1 (F1.1–F1.3): Workspaces, Signed Run Receipts & Scoped Recovery
// ---------------------------------------------------------------------------

export interface WorkspaceDto {
  workspace_id: string;
  tenant_id?: string;
  project_id?: string | null;
  name: string;
  root_path: string;
  enforcement_policy: "strict_os_enforced" | "allow_dev_fallback" | string;
  created_at?: string;
}

export interface WorkspaceFileDto {
  workspace_id: string;
  rel_path: string;
  file_version: number;
  content_sha256: string;
  byte_len?: number;
  updated_by_task_id?: string | null;
  updated_at?: string;
}

export interface WorkspaceLeaseDto {
  resource_key: string;
  holder_task_id: string;
  attempt_epoch: number;
  fencing_token?: number;
  expires_at: string;
}

export interface RunReceiptEnvelopeDto {
  schema_version?: string;
  payload_type?: string;
  payload_b64?: string;
  kid?: string;
  signer_kid?: string;
  signer_seq?: number;
  signature_hex: string;
  payload?: Record<string, unknown>;
}

export interface ReceiptRecordDto {
  receipt_id?: string;
  task_id?: string;
  signer_kid?: string;
  signer_seq?: number;
  payload?: Record<string, unknown>;
  envelope: RunReceiptEnvelopeDto;
  verification?: ReceiptVerificationResultDto;
  created_at?: string;
}

export interface ReceiptVerificationResultDto {
  valid: boolean;
  status: string | { status: string; [key: string]: unknown };
  detail: string;
  signer_kid?: string | null;
  signer_trust_tier?: string | null;
}

export interface VerifyReceiptResponseDto {
  receipt_id?: string | null;
  result: ReceiptVerificationResultDto;
}

export interface ActionOutcomeEvidenceDto {
  outcome_id?: string;
  task_id?: string;
  action_kind?: string;
  reversibility_class?: string;
  status?: string;
  detail?: string;
  created_at?: string;
}

export type RecoveryScope = "full" | "local_workspace_only";

export interface RecoveryFileActionDto {
  action: "restore_content" | "delete_created_file" | "dependency_conflict" | string;
  rel_path: string;
  restore_to_sha256?: string | null;
  conflicting_task_ids?: string[];
  reason?: string;
}

export interface RecoverySagaStepDto {
  effect_id: string;
  step_seq: number;
  compensator_tool_id: string;
  status?: string;
  compensator_args?: Record<string, unknown>;
}

export interface IrreversibleEffectNoticeDto {
  effect_id: string;
  capability: string;
  status: string;
  honest_notice?: string;
}

export interface RecoveryPreviewDto {
  target_task_id: string;
  workspace_id: string;
  scope: RecoveryScope | string;
  status: string;
  file_actions: RecoveryFileActionDto[];
  saga_compensations: RecoverySagaStepDto[];
  irreversible_effects: IrreversibleEffectNoticeDto[];
}

export interface ExecuteRecoveryResponseDto {
  recovery_id: string;
  workspace_id: string;
  target_task_id: string;
  status: string;
  reverted_local_files?: Array<Record<string, unknown>>;
  reverted_files?: Array<Record<string, unknown>>;
  skipped_dependency_conflicts: Array<Record<string, unknown>>;
  compensated_sagas: RecoverySagaStepDto[];
  untouched_irreversible_effects: IrreversibleEffectNoticeDto[];
  badges: string[];
}

export type HonestReplayMode =
  | "forensic_inspect"
  | "recorded_replay"
  | "hybrid_fork";

export interface HonestReplayResponseDto {
  mode: HonestReplayMode | string;
  source_task_id: string;
  forked_task_id?: string | null;
  base_tree_sha?: string | null;
  receipt_summary?: Record<string, unknown> | null;
  replayed_steps: string[];
  skipped_committed_effects: Array<{
    effect_id?: string;
    capability?: string;
    idempotency_key?: string;
    status?: string;
  }>;
  zero_external_io: boolean;
}
