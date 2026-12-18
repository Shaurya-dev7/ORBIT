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

export interface EffectResponse {
  effect_id: string;
  task_id: string;
  attempt_epoch: number;
  status: string;
  idempotency_key: string;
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
