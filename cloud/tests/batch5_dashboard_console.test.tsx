import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ConsoleCommandCenter } from "../src/components/ConsoleCommandCenter";
import { DashboardView } from "../src/components/DashboardView";
import type { ConsoleSummary, TenantDashboardData } from "../src/lib/consoleApi";

const MOCK_DASH: TenantDashboardData = {
  kpis: {
    orbit_balance_nano_usd: 99_000_000_000,
    enforce_credits: true,
    approx_provider_bill_nano_usd: 2_500_000_000,
    estimated_saved_nano_usd: 0,
    tokens_in: 12000,
    tokens_out: 4000,
    tokens_cached: 0,
    tokens_exact_ratio: 1,
    loops_stopped: 0,
    pii_masked_count: 0,
    total_requests: 40,
    total_runs: 12,
    success_rate_pct: 95,
    p50_latency_ms: 180,
    crashes_recovered: 0,
    failovers_recovered: 0,
  },
  timeseries: [],
  provider_key_stats: [],
  orbit_api_key_stats: [],
  model_bill_breakdown: [
    {
      provider: "nvidia",
      model: "nvidia/nemotron-3.5-lightning-30b-a3b",
      tokens_in: 10000,
      tokens_out: 3000,
      tokens_cached: 0,
      input_rate_per_1m_usd: 0.2,
      output_rate_per_1m_usd: 0.5,
      approx_cost_nano_usd: 2_500_000_000,
      tokens_exact: true,
    },
    {
      provider: "unknown",
      model: "unused-zero-model",
      tokens_in: 0,
      tokens_out: 0,
      tokens_cached: 0,
      input_rate_per_1m_usd: 0,
      output_rate_per_1m_usd: 0,
      approx_cost_nano_usd: 0,
      tokens_exact: false,
    },
  ],
  incident_feed: Array.from({ length: 10 }, (_, i) => ({
    ts: `2026-12-27T15:0${i % 10}:00Z`,
    category: "failover",
    plain_summary: `Request ended with 403 (#${i + 1})`,
    raw_error_code: "PROVIDER_KEY_MISSING",
    saved_nano_usd: 0,
    task_id: `t_${i}`,
    attempt_epoch: 1,
  })),
  project_summaries: [
    {
      project_id: "proj_ev",
      name: "project EV",
      slug: "project-ev",
      daily_spent_nano_usd: 1_200_000_000,
      daily_budget_nano_usd: 5_000_000_000,
    },
  ],
  ledger: Array.from({ length: 12 }, (_, i) => ({
    entry_id: `led_${i}`,
    ts: `2026-12-27T15:0${i % 10}:00Z`,
    entry_type: i === 0 ? "recharge" : "deduction",
    operation: i === 0 ? "refund" : "usage_debit",
    unit_rate_label: `POST /v1/chat/completions (#${i + 1})`,
    task_or_ref: `ref_${i}`,
    delta_nano_usd: i === 0 ? 500_000 : -500_000,
    balance_after_nano_usd: 99_000_000_000 - i * 500_000,
  })),
  orbit_deduction_breakdown: {
    gateway_calls: 0,
    durable_steps: 0,
    security_checks: 0,
    sandbox_compute: 0,
    storage_gb_day: 0,
  },
} as unknown as TenantDashboardData;

const MOCK_SUMMARY: ConsoleSummary = {
  wallet: { balance_nano_usd: 50_000_000_000, enforce_credits: true },
  projects: [
    {
      project_id: "proj_ev",
      tenant_id: "u_1",
      slug: "project-ev",
      name: "project EV",
      daily_budget_nano_usd: null,
      daily_spent_nano_usd: 0,
      budget_day_utc: "2026-12-28",
      protection_enabled: true,
      routing_mode: "auto_failover",
      pinned_provider_key_ids: [],
      status: "active",
      created_at: "2026-12-27T00:00:00Z",
      updated_at: "2026-12-27T00:00:00Z",
    },
  ],
  provider_keys: [
    {
      key_id: "pk_1",
      tenant_id: "u_1",
      name: "Stress NVIDIA",
      provider: "nvidia",
      key_hint: "nvapi-•••123",
      enabled: true,
      priority_rank: 0,
      role_tags: [],
      last_health_status: "verified",
      created_at: "2026-12-27T00:00:00Z",
    },
    {
      key_id: "pk_2",
      tenant_id: "u_1",
      name: "Bad OpenAI",
      provider: "openai",
      key_hint: "sk-•••999",
      enabled: true,
      priority_rank: 1,
      role_tags: [],
      last_health_status: "invalid_key",
      created_at: "2026-12-27T00:00:00Z",
    },
  ],
  api_keys: [
    {
      key_id: "ak_1",
      tenant_id: "u_1",
      name: "ev-default",
      key_prefix: "orb_proj_abcd",
      masked_key: "orb_proj_abcd••••••••ef12",
      retrievable: true,
      project_id: "proj_ev",
      roles: ["operator"],
      created_at: "2026-12-27T00:00:00Z",
    },
  ],
  recent_runs: [],
} as unknown as ConsoleSummary;

describe("Batch 5: Lower Dashboard Panels & Console Command Center", () => {
  it("paginates incidents at 8/page with plain-English codes, hides unused models, and paginates ledger at 10/page", () => {
    const html = renderToStaticMarkup(
      <DashboardView
        data={MOCK_DASH}
        loading={false}
        error={null}
        advancedMode={false}
        unit="coins"
        onUnitChange={vi.fn()}
        inrPerUsd={92.83}
        range="7d"
        onRangeChange={vi.fn()}
        customFrom=""
        customTo=""
        onCustomDatesChange={vi.fn()}
        projectId="all"
        onProjectChange={vi.fn()}
        onRefresh={vi.fn()}
        onOpenRecharge={vi.fn()}
        onOpenProject={vi.fn()}
        onNavigate={vi.fn()}
        onVerifyKey={vi.fn(async () => {})}
        onRenameKey={vi.fn(async () => {})}
        onRenameOrbitKey={vi.fn(async () => {})}
        onRevokeOrbitKey={vi.fn(async () => {})}
        onExportCsv={vi.fn(async () => {})}
      />,
    );

    expect(html).toContain("No active provider key matched this request");
    expect(html).toContain("Showing 1–8 of 10");
    expect(html).toContain("Show unused models (1)");
    expect(html).not.toContain("unused-zero-model");
    expect(html).toContain("Showing 1–10 of 12");
    expect(html).toContain("View full credits");
    expect(html).toContain("Refund");
    expect(html).toContain("Usage");
  });

  it("renders ConsoleCommandCenter with 4 readiness cards, live test call, quick connect, and zero 127.0.0.1:8080", () => {
    const html = renderToStaticMarkup(
      <ConsoleCommandCenter
        summary={MOCK_SUMMARY}
        unit="coins"
        inrPerUsd={92.83}
        apiBaseUrl="https://app.orbitkernel.dev/api/v1"
        mcpUrl="https://app.orbitkernel.dev/api/mcp"
        guardrailsLabel="HIPAA · Mask"
        guardrailsCapLabel="$25/day cap"
        onNavigate={vi.fn()}
        onOpenProject={vi.fn()}
      />,
    );

    expect(html).toContain(">Console</h1>");
    expect(html).toContain("Provider vault");
    expect(html).toContain("1 invalid (401)");
    expect(html).toContain("Projects");
    expect(html).toContain("API keys");
    expect(html).toContain("Guardrails");
    expect(html).toContain("HIPAA · Mask");
    expect(html).toContain("Run diagnostic check");
    expect(html).toContain("Workspace activation");
    expect(html).toContain('role="tablist"');
    expect(html).toContain("Copy snippet");
    expect(html).toContain("Website Vault");
    expect(html).toContain("Local .env");
    expect(html).not.toContain("127.0.0.1:8080");
    expect(html).not.toContain("2. Your Projects &amp; Daily Caps");
  });
});
