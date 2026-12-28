import { retryWithBackoff } from "./resilience";

export interface NamedProviderKey {
  key_id: string;
  name: string;
  provider: string;
  key_hint: string;
  key_version: number;
  priority_rank: number;
  enabled: boolean;
  role_tags: string[];
  starting_balance_nano_usd?: number | null;
  provider_reported_remaining_nano_usd?: number | null;
  last_health_status?: string | null;
  last_health_http_status?: number | null;
  last_health_message?: string | null;
  last_health_checked_at?: string | null;
  created_at: string;
  updated_at: string;
}

export interface NamedOrbitApiKey {
  key_id: string;
  tenant_id: string;
  name: string;
  project_id?: string | null;
  key_prefix: string;
  masked_key?: string;
  retrievable?: boolean;
  roles: string[];
  expires_at?: string | null;
  revoked_at?: string | null;
  last_used_at?: string | null;
  total_requests?: number;
  created_at: string;
}

export interface ProjectLogEntry {
  log_id: string;
  timestamp: string;
  severity: "critical" | "warning" | "info" | string;
  event_type: string;
  code?: string | null;
  api_key_id?: string | null;
  api_key_name?: string | null;
  model?: string | null;
  provider_key_name?: string | null;
  http_status?: number | null;
  latency_ms: number;
  cost_nano_usd: number;
  message: string;
  details: Record<string, unknown>;
}

export interface ListProjectLogsResponse {
  project_id: string;
  project_slug: string;
  critical_count: number;
  warning_count: number;
  total_count: number;
  logs: ProjectLogEntry[];
}

export interface ConsoleProject {
  project_id: string;
  tenant_id: string;
  slug: string;
  name: string;
  description?: string | null;
  daily_budget_nano_usd?: number | null;
  daily_spent_nano_usd: number;
  budget_day_utc: string;
  protection_enabled: boolean;
  pii_preset_override?: string | null;
  routing_mode: string;
  pinned_provider_key_ids?: string[] | null;
  default_model?: string | null;
  routing_config_json?: string | null;
  status: string;
  created_at: string;
  updated_at: string;
}

export interface ConsoleAlert {
  code: string;
  severity: "warning" | "error";
  title: string;
  message: string;
}

export interface ConsoleSummary {
  wallet: {
    balance_nano_usd?: number;
    enforced?: boolean;
  };
  provider_keys: NamedProviderKey[];
  api_keys: NamedOrbitApiKey[];
  projects: ConsoleProject[];
  active_alerts: ConsoleAlert[];
  onboarding_checklist: Record<string, unknown>;
}

export interface ProjectConnectKit {
  project_id: string;
  slug: string;
  name: string;
  api_base_url: string;
  mcp_url: string;
  prompt: string;
  python_snippet: string;
  typescript_snippet: string;
  mcp_json: {
    mcpServers: {
      orbit: {
        url: string;
        headers: Record<string, string>;
      };
    };
  };
}

export interface RoleRouteTarget {
  provider_key_id: string;
  default_model?: string | null;
  fallback_key_ids?: string[];
}

export interface ProjectRoutingConfig {
  role_routes: Record<string, RoleRouteTarget>;
  allow_model_override: boolean;
}

export function parseProjectRoutingConfig(raw?: string | null): ProjectRoutingConfig {
  if (!raw) {
    return { role_routes: {}, allow_model_override: false };
  }
  try {
    const parsed = JSON.parse(raw) as Partial<ProjectRoutingConfig>;
    return {
      role_routes:
        parsed.role_routes && typeof parsed.role_routes === "object"
          ? parsed.role_routes
          : {},
      allow_model_override: Boolean(parsed.allow_model_override),
    };
  } catch {
    return { role_routes: {}, allow_model_override: false };
  }
}

export interface GatewayErrorDetails {
  requested_model: string;
  resolved_provider: string;
  project?: string | null;
  available_providers: string[];
  available_key_names: string[];
  pinned_key_names: string[];
  configured_roles: string[];
  suggested_fixes: string[];
  docs_url: string;
}

export interface ParsedOrbitGatewayError {
  code: string;
  message: string;
  retryable: boolean;
  details: GatewayErrorDetails;
}

const KNOWN_GATEWAY_ERROR_CODES = new Set([
  "PROVIDER_KEY_MISSING",
  "PROJECT_KEY_NOT_PINNED",
  "PROJECT_SCOPE_MISMATCH",
  "ROLE_NOT_MAPPED",
  "TENANT_BYOK_REQUIRED",
  "HANDOFF_RUN_NOT_FOUND",
  "HANDOFF_SCOPE_MISMATCH",
  "HANDOFF_EXPIRED",
]);

export function parseOrbitGatewayError(payload: unknown): ParsedOrbitGatewayError | null {
  if (!payload || typeof payload !== "object") return null;
  const obj = payload as Record<string, unknown>;
  const inner =
    obj.error && typeof obj.error === "object"
      ? (obj.error as Record<string, unknown>)
      : obj;
  const code = typeof inner.code === "string" ? inner.code : "";
  const detailsRaw =
    inner.details && typeof inner.details === "object"
      ? (inner.details as Record<string, unknown>)
      : null;
  if (!code || (!detailsRaw && !KNOWN_GATEWAY_ERROR_CODES.has(code))) {
    return null;
  }
  const asStrings = (v: unknown): string[] =>
    Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
  return {
    code,
    message: typeof inner.message === "string" ? inner.message : code,
    retryable: Boolean(inner.retryable),
    details: {
      requested_model:
        typeof detailsRaw?.requested_model === "string" ? detailsRaw.requested_model : "",
      resolved_provider:
        typeof detailsRaw?.resolved_provider === "string" ? detailsRaw.resolved_provider : "",
      project: typeof detailsRaw?.project === "string" ? detailsRaw.project : null,
      available_providers: asStrings(detailsRaw?.available_providers),
      available_key_names: asStrings(detailsRaw?.available_key_names),
      pinned_key_names: asStrings(detailsRaw?.pinned_key_names),
      configured_roles: asStrings(detailsRaw?.configured_roles),
      suggested_fixes: asStrings(detailsRaw?.suggested_fixes),
      docs_url:
        typeof detailsRaw?.docs_url === "string"
          ? detailsRaw.docs_url
          : `/docs/errors/#${code}`,
    },
  };
}

export interface GatewayRunRecord {
  run_id: string;
  tenant_id: string;
  project_id?: string | null;
  role?: string | null;
  selected_key_name?: string | null;
  selected_provider: string;
  selected_model: string;
  parent_run_ids: string[];
  summary_text: string;
  artifact_digest?: string | null;
  payload_bytes: number;
  taint_state: { kind?: string; sources?: string[] } | string;
  created_at: string;
  expires_at: string;
}

export class ConsoleApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly gatewayError?: ParsedOrbitGatewayError;

  constructor(
    status: number,
    code: string,
    message: string,
    gatewayError?: ParsedOrbitGatewayError,
  ) {
    super(message);
    this.name = "ConsoleApiError";
    this.status = status;
    this.code = code;
    this.gatewayError = gatewayError;
  }
}

type HeadersProvider = () => Record<string, string>;

async function parseJsonOrThrow<T>(res: Response): Promise<T> {
  const payload = (await res.json().catch(() => ({}))) as {
    code?: string;
    error?: string | Record<string, unknown>;
    message?: string;
  } & T;
  if (!res.ok) {
    const gwErr = parseOrbitGatewayError(payload);
    if (gwErr) {
      throw new ConsoleApiError(res.status, gwErr.code, gwErr.message, gwErr);
    }
    const errCode =
      payload.code ??
      (typeof payload.error === "string" ? payload.error : "REQUEST_FAILED");
    throw new ConsoleApiError(
      res.status,
      errCode,
      payload.message ?? `Request failed (${res.status})`,
    );
  }
  return payload as T;
}

export interface ConsoleApiOptions {
  refreshJwt?: () => Promise<string | null>;
}

export function createConsoleApi(getHeaders: HeadersProvider, opts?: ConsoleApiOptions) {
  async function rawConsoleFetch(path: string, init: RequestInit): Promise<Response> {
    const res = await fetch(path, {
      ...init,
      headers: { ...getHeaders(), ...(init.headers as Record<string, string> | undefined) },
    });
    if (res.status === 401 && opts?.refreshJwt) {
      const fresh = await opts.refreshJwt();
      if (fresh) {
        const retryHeaders = {
          ...getHeaders(),
          ...(init.headers as Record<string, string> | undefined),
          authorization: `Bearer ${fresh}`,
        };
        return fetch(path, { ...init, headers: retryHeaders });
      }
    }
    return res;
  }

  async function consoleFetch(path: string, init: RequestInit): Promise<Response> {
    const method = (init.method ?? "GET").toUpperCase();
    if (method !== "GET") {
      return rawConsoleFetch(path, init);
    }
    return retryWithBackoff<Response>(
      async ({ signal }) => {
        const res = await rawConsoleFetch(path, { ...init, signal });
        if (res.status === 502 || res.status === 503 || res.status === 504 || res.status === 429) {
          const err = new Error(`Transient HTTP ${res.status}`) as Error & {
            status: number;
            retryAfter: string | null;
          };
          err.status = res.status;
          err.retryAfter = res.headers?.get?.("retry-after") ?? null;
          throw err;
        }
        return res;
      },
      { maxRetries: 3, timeoutMs: 12_000, signal: init.signal ?? undefined },
    );
  }

  return {
    async getSummary(signal?: AbortSignal): Promise<ConsoleSummary> {
      const res = await consoleFetch("/api/cloud/console/summary", { method: "GET", signal });
      return parseJsonOrThrow<ConsoleSummary>(res);
    },

    async addProviderKey(input: {
      name: string;
      provider: string;
      api_key: string;
      enabled?: boolean;
      role_tags?: string[];
      starting_balance_usd?: number | null;
      verify?: boolean;
    }): Promise<NamedProviderKey> {
      const res = await consoleFetch("/api/cloud/provider-keys", {
        method: "POST",
        body: JSON.stringify(input),
      });
      return parseJsonOrThrow<NamedProviderKey>(res);
    },

    async updateProviderKey(
      keyId: string,
      patch: Partial<{
        name: string;
        api_key: string;
        enabled: boolean;
        role_tags: string[];
        priority_rank: number;
        starting_balance_usd: number | null;
      }>,
    ): Promise<NamedProviderKey> {
      const res = await consoleFetch(`/api/cloud/provider-keys/${encodeURIComponent(keyId)}`, {
        method: "PATCH",
        body: JSON.stringify(patch),
      });
      return parseJsonOrThrow<NamedProviderKey>(res);
    },

    async renameProviderKey(keyId: string, name: string): Promise<NamedProviderKey> {
      const res = await consoleFetch(`/api/cloud/provider-keys/${encodeURIComponent(keyId)}`, {
        method: "PATCH",
        body: JSON.stringify({ name }),
      });
      return parseJsonOrThrow<NamedProviderKey>(res);
    },

    async toggleProviderKey(keyId: string, enabled: boolean): Promise<NamedProviderKey> {
      const res = await consoleFetch(`/api/cloud/provider-keys/${encodeURIComponent(keyId)}`, {
        method: "PATCH",
        body: JSON.stringify({ enabled }),
      });
      return parseJsonOrThrow<NamedProviderKey>(res);
    },

    async reorderProviderKeys(keyIds: string[]): Promise<{ keys: NamedProviderKey[] }> {
      const res = await consoleFetch("/api/cloud/provider-keys/order", {
        method: "PUT",
        body: JSON.stringify({ key_ids: keyIds }),
      });
      return parseJsonOrThrow<{ keys: NamedProviderKey[] }>(res);
    },

    async deleteProviderKey(keyId: string): Promise<{ key_id: string; deleted: boolean }> {
      const res = await consoleFetch(`/api/cloud/provider-keys/${encodeURIComponent(keyId)}`, {
        method: "DELETE",
      });
      return parseJsonOrThrow<{ key_id: string; deleted: boolean }>(res);
    },

    async verifyProviderKey(keyId: string): Promise<{
      key_id: string;
      provider: string;
      ok: boolean;
      status: string;
      http_status?: number | null;
      latency_ms: number;
      message: string;
      checked_at: string;
      provider_reported_remaining_nano_usd?: number | null;
    }> {
      const res = await consoleFetch(`/api/cloud/provider-keys/${encodeURIComponent(keyId)}/verify`, {
        method: "POST",
      });
      return parseJsonOrThrow(res);
    },

    async createOrbitApiKey(input: {
      name: string;
      project_id?: string | null;
      roles?: string[];
    }): Promise<{ key: NamedOrbitApiKey; plaintext_key: string }> {
      const res = await consoleFetch("/api/cloud/api-keys", {
        method: "POST",
        body: JSON.stringify(input),
      });
      return parseJsonOrThrow(res);
    },

    async renameOrbitApiKey(keyId: string, name: string): Promise<NamedOrbitApiKey> {
      const res = await consoleFetch(`/api/cloud/api-keys/${encodeURIComponent(keyId)}`, {
        method: "PATCH",
        body: JSON.stringify({ name }),
      });
      return parseJsonOrThrow<NamedOrbitApiKey>(res);
    },

    async revokeOrbitApiKey(keyId: string): Promise<NamedOrbitApiKey> {
      const res = await consoleFetch(`/api/cloud/api-keys/${encodeURIComponent(keyId)}/revoke`, {
        method: "POST",
      });
      return parseJsonOrThrow<NamedOrbitApiKey>(res);
    },

    async revealApiKey(
      keyId: string,
    ): Promise<{ key_id: string; api_key: string; masked_key: string }> {
      const res = await consoleFetch(`/api/cloud/api-keys/${encodeURIComponent(keyId)}/reveal`, {
        method: "POST",
      });
      return parseJsonOrThrow<{ key_id: string; api_key: string; masked_key: string }>(res);
    },

    async rotateApiKey(
      keyId: string,
      opts: { revoke_old?: boolean; name?: string } = { revoke_old: true },
    ): Promise<{ key: NamedOrbitApiKey; plaintext_key: string }> {
      const res = await consoleFetch(`/api/cloud/api-keys/${encodeURIComponent(keyId)}/rotate`, {
        method: "POST",
        body: JSON.stringify({ revoke_old: opts.revoke_old ?? true, name: opts.name }),
      });
      return parseJsonOrThrow<{ key: NamedOrbitApiKey; plaintext_key: string }>(res);
    },

    async listProjectLogs(
      projectId: string,
      params?: {
        severity?: "all" | "critical" | "warning" | "info";
        api_key_id?: string;
        search?: string;
        limit?: number;
      },
      signal?: AbortSignal,
    ): Promise<ListProjectLogsResponse> {
      const qs = new URLSearchParams();
      if (params?.severity && params.severity !== "all") qs.set("severity", params.severity);
      if (params?.api_key_id && params.api_key_id !== "all") qs.set("api_key_id", params.api_key_id);
      if (params?.search?.trim()) qs.set("search", params.search.trim());
      if (params?.limit) qs.set("limit", String(params.limit));
      const suffix = qs.toString() ? `?${qs.toString()}` : "";
      const res = await consoleFetch(
        `/api/cloud/projects/${encodeURIComponent(projectId)}/logs${suffix}`,
        { method: "GET", signal },
      );
      return parseJsonOrThrow<ListProjectLogsResponse>(res);
    },

    async createProject(input: {
      slug: string;
      name: string;
      description?: string;
      daily_budget_nano_usd?: number | null;
      protection_enabled?: boolean;
      pii_preset_override?: string | null;
      routing_mode?: "simple_auto_failover" | "advanced_role_routing";
      pinned_provider_key_ids?: string[] | null;
      allowed_provider_key_ids?: string[] | null;
      default_model?: string | null;
      routing_config_json?: string | null;
      role_routes?: Record<string, RoleRouteTarget>;
      allow_model_override?: boolean;
    }): Promise<ConsoleProject> {
      const res = await consoleFetch("/api/cloud/projects", {
        method: "POST",
        body: JSON.stringify(input),
      });
      return parseJsonOrThrow<ConsoleProject>(res);
    },

    async updateProject(
      projectId: string,
      patch: Partial<{
        name: string;
        description: string | null;
        daily_budget_nano_usd: number | null;
        protection_enabled: boolean;
        pii_preset_override: string | null;
        routing_mode: "simple_auto_failover" | "advanced_role_routing";
        pinned_provider_key_ids: string[] | null;
        allowed_provider_key_ids: string[] | null;
        default_model: string | null;
        routing_config_json: string | null;
        role_routes: Record<string, RoleRouteTarget>;
        allow_model_override: boolean;
        status: "active" | "paused" | "archived";
      }>,
    ): Promise<ConsoleProject> {
      const res = await consoleFetch(`/api/cloud/projects/${encodeURIComponent(projectId)}`, {
        method: "PATCH",
        body: JSON.stringify(patch),
      });
      return parseJsonOrThrow<ConsoleProject>(res);
    },

    async listGatewayRuns(
      params?: { project_id?: string; limit?: number },
      signal?: AbortSignal,
    ): Promise<{ runs: GatewayRunRecord[] }> {
      const qs = new URLSearchParams();
      if (params?.project_id && params.project_id !== "all") {
        qs.set("project_id", params.project_id);
      }
      if (params?.limit) qs.set("limit", String(params.limit));
      const suffix = qs.toString() ? `?${qs.toString()}` : "";
      const res = await consoleFetch(`/api/cloud/gateway-runs${suffix}`, {
        method: "GET",
        signal,
      });
      return parseJsonOrThrow<{ runs: GatewayRunRecord[] }>(res);
    },

    async getGatewayRun(runId: string, signal?: AbortSignal): Promise<GatewayRunRecord> {
      const res = await consoleFetch(`/api/cloud/gateway-runs/${encodeURIComponent(runId)}`, {
        method: "GET",
        signal,
      });
      return parseJsonOrThrow<GatewayRunRecord>(res);
    },

    async deleteProject(
      projectId: string,
      force = false,
    ): Promise<{ project_id: string; deleted: boolean }> {
      const qs = force ? "?force=true" : "";
      const res = await consoleFetch(`/api/cloud/projects/${encodeURIComponent(projectId)}${qs}`, {
        method: "DELETE",
      });
      return parseJsonOrThrow(res);
    },

    async listProjectMemory(projectId: string): Promise<{
      project_id: string;
      slug: string;
      entries: Array<{
        scope: string;
        scope_id: string;
        key: string;
        summary?: string | null;
        value_preview?: string | null;
        version?: number | null;
        tags: string[];
        updated_at: string;
      }>;
      total_count: number;
    }> {
      const res = await consoleFetch(
        `/api/cloud/projects/${encodeURIComponent(projectId)}/memory`,
        { method: "GET" },
      );
      return parseJsonOrThrow(res);
    },

    async upsertProjectMemory(
      projectId: string,
      payload: { key: string; value: string | Record<string, unknown>; pinned?: boolean },
    ): Promise<{
      scope: string;
      scope_id: string;
      key: string;
      summary?: string | null;
      value_preview?: string | null;
      version?: number | null;
      tags: string[];
      updated_at: string;
    }> {
      const res = await consoleFetch(
        `/api/cloud/projects/${encodeURIComponent(projectId)}/memory`,
        {
          method: "POST",
          body: JSON.stringify(payload),
        },
      );
      return parseJsonOrThrow(res);
    },

    async deleteProjectMemoryKey(
      projectId: string,
      key: string,
    ): Promise<{ project_id: string; slug: string; key: string; deleted: boolean }> {
      const res = await consoleFetch(
        `/api/cloud/projects/${encodeURIComponent(projectId)}/memory/${encodeURIComponent(key)}`,
        { method: "DELETE" },
      );
      return parseJsonOrThrow(res);
    },

    async clearProjectMemory(projectId: string): Promise<{
      project_id: string;
      slug: string;
      deleted_count: number;
    }> {
      const res = await consoleFetch(
        `/api/cloud/projects/${encodeURIComponent(projectId)}/memory`,
        { method: "DELETE" },
      );
      return parseJsonOrThrow(res);
    },

    async getConnectKit(projectId: string, signal?: AbortSignal): Promise<ProjectConnectKit> {
      const res = await consoleFetch(
        `/api/cloud/projects/${encodeURIComponent(projectId)}/connect-kit`,
        { method: "GET", signal },
      );
      return parseJsonOrThrow<ProjectConnectKit>(res);
    },

    async getDashboard(
      params?: {
        range?: "today" | "7d" | "30d" | "custom";
        from?: string;
        to?: string;
        project_id?: string;
        bustCache?: boolean;
      },
      signal?: AbortSignal,
    ): Promise<TenantDashboardData> {
      const qs = new URLSearchParams();
      if (params?.range) qs.set("range", params.range);
      if (params?.from) qs.set("from", params.from);
      if (params?.to) qs.set("to", params.to);
      if (params?.project_id && params.project_id !== "all") {
        qs.set("project_id", params.project_id);
      }
      if (params?.bustCache) {
        qs.set("_t", String(Date.now()));
      }
      const suffix = qs.toString() ? `?${qs.toString()}` : "";
      const res = await consoleFetch(`/api/cloud/dashboard${suffix}`, {
        method: "GET",
        cache: params?.bustCache ? "no-store" : undefined,
        signal,
      });
      return parseJsonOrThrow<TenantDashboardData>(res);
    },

    async downloadLedgerCsv(
      params?: {
        range?: "today" | "7d" | "30d" | "custom";
        project_id?: string;
      },
      signal?: AbortSignal,
    ): Promise<string> {
      const qs = new URLSearchParams();
      if (params?.range) qs.set("range", params.range);
      if (params?.project_id && params.project_id !== "all") {
        qs.set("project_id", params.project_id);
      }
      const suffix = qs.toString() ? `?${qs.toString()}` : "";
      const res = await consoleFetch(`/api/cloud/dashboard/ledger.csv${suffix}`, {
        method: "GET",
        signal,
      });
      if (!res.ok) {
        throw new Error(`CSV export failed (${res.status})`);
      }
      return res.text();
    },
  };
}

export interface TenantDashboardData {
  tenant_id: string;
  range: string;
  from_ts: string;
  to_ts: string;
  kpis: {
    orbit_balance_nano_usd: number;
    enforce_credits: boolean;
    approx_provider_bill_nano_usd: number;
    tokens_in: number;
    tokens_out: number;
    tokens_cached: number;
    tokens_exact_ratio: number;
    total_requests: number;
    total_runs: number;
    success_rate_pct: number;
    p50_latency_ms: number;
    crashes_recovered: number;
    failovers_recovered: number;
    duplicates_prevented: number;
    loops_stopped: number;
    pii_masked_count: number;
    estimated_saved_nano_usd: number;
  };
  timeseries: Array<{
    bucket_ts: string;
    requests: number;
    tokens_in: number;
    tokens_out: number;
    tokens_cached: number;
    approx_provider_bill_nano_usd: number;
    orbit_deducted_nano_usd: number;
    crashes_recovered: number;
    failovers: number;
    loops_stopped: number;
    pii_masked: number;
    outcome_unknown_paused: number;
  }>;
  orbit_deduction_breakdown: {
    gateway_calls: number;
    durable_steps: number;
    security_checks: number;
    sandbox_compute: number;
    storage_gb_day: number;
  };
  provider_key_stats: Array<{
    key_id: string;
    name: string;
    provider: string;
    key_hint: string;
    priority_rank: number;
    enabled: boolean;
    requests: number;
    traffic_share_pct: number;
    succeeded: number;
    rate_limited_429: number;
    upstream_errors_5xx: number;
    auth_quota_errors: number;
    failovers_away: number;
    tokens_in: number;
    tokens_out: number;
    tokens_cached: number;
    p50_ms: number;
    p95_ms: number;
    approx_cost_nano_usd: number;
    starting_balance_nano_usd?: number | null;
    provider_reported_remaining_nano_usd?: number | null;
    estimated_remaining_nano_usd?: number | null;
    health_status?: string | null;
    last_active_at?: string | null;
  }>;
  orbit_api_key_stats: Array<{
    key_id: string;
    name: string;
    role: string;
    project_id?: string | null;
    project_name?: string | null;
    requests: number;
    projects_touched: number;
    last_used_at?: string | null;
    revoked: boolean;
  }>;
  model_bill_breakdown: Array<{
    provider: string;
    model: string;
    tokens_in: number;
    tokens_out: number;
    tokens_cached: number;
    input_rate_per_1m_usd: number;
    output_rate_per_1m_usd: number;
    tokens_exact: boolean;
    approx_cost_nano_usd: number;
  }>;
  project_summaries: Array<{
    project_id: string;
    slug: string;
    name: string;
    daily_budget_nano_usd?: number | null;
    daily_spent_nano_usd: number;
    total_tokens: number;
    requests: number;
    status: string;
  }>;
  incident_feed: Array<{
    ts: string;
    project_name?: string | null;
    category: string;
    provider_key_name?: string | null;
    fallback_key_name?: string | null;
    plain_summary: string;
    saved_nano_usd: number;
    raw_error_code?: string | null;
    task_id?: string | null;
    attempt_epoch?: number | null;
  }>;
  ledger: Array<{
    entry_id: string;
    ts: string;
    entry_type: string;
    operation: string;
    project_name?: string | null;
    task_or_ref?: string | null;
    quantity: number;
    unit_rate_label: string;
    delta_nano_usd: number;
    balance_after_nano_usd: number;
  }>;
}
