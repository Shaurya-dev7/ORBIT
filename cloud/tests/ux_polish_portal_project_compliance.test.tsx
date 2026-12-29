import { act } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { DashboardView } from "../src/components/DashboardView";
import { GuardrailsView } from "../src/components/GuardrailsView";
import { OrbitCloudDocs } from "../src/components/OrbitCloudDocs";
import { ProjectDetailView } from "../src/components/ProjectDetailView";
import { resolveGatewayBaseUrl } from "../src/components/ProjectKeysPanel";
import {
  COMPLIANCE_PRESETS,
  COMPLIANCE_PRESET_MAP,
} from "../src/lib/complianceCatalog";
import type { ConsoleProject, TenantDashboardData } from "../src/lib/consoleApi";

const sampleProject: ConsoleProject = {
  project_id: "proj_1",
  tenant_id: "t_1",
  slug: "researching",
  name: "Researching",
  status: "active",
  daily_spent_nano_usd: 0,
  daily_budget_nano_usd: 25_000_000_000,
  budget_day_utc: "2026-12-29",
  protection_enabled: true,
  routing_mode: "simple_auto_failover",
  default_model: null,
  pinned_provider_key_ids: [],
  pii_preset_override: null,
  routing_config_json: "{}",
  created_at: "2026-12-01T00:00:00Z",
  updated_at: "2026-12-29T00:00:00Z",
};

const sampleDashboard: TenantDashboardData = {
  tenant_id: "t_1",
  range: "7d",
  from_ts: "2026-12-22T00:00:00Z",
  to_ts: "2026-12-29T00:00:00Z",
  kpis: {
    orbit_balance_nano_usd: 5_000_000_000,
    enforce_credits: true,
    est_days_left: 30,
    approx_provider_bill_nano_usd: 0,
    tokens_in: 1200,
    tokens_out: 450,
    tokens_cached: 0,
    tokens_exact_ratio: 1,
    total_requests: 12,
    total_runs: 12,
    success_rate_pct: 100,
    p50_latency_ms: 140,
    crashes_recovered: 0,
    failovers_recovered: 0,
    duplicates_prevented: 0,
    loops_stopped: 0,
    pii_masked_count: 0,
    estimated_saved_nano_usd: 0,
    orbit_fees_nano_usd: 0,
  },
  fee_breakdown: [],
  timeseries: [],
  project_summaries: [],
  model_stats: [],
  model_bill_breakdown: [],
  project_bill_breakdown: [],
  provider_key_stats: [],
  orbit_api_key_stats: [
    {
      key_id: "k_active_1",
      name: "Active Key 1",
      role: "operator",
      project_id: "proj_1",
      project_name: "Researching",
      requests: 10,
      projects_touched: 1,
      revoked: false,
    },
    {
      key_id: "k_active_2",
      name: "Active Key 2",
      role: "operator",
      project_id: "proj_1",
      project_name: "Researching",
      requests: 2,
      projects_touched: 1,
      revoked: false,
    },
    {
      key_id: "k_rev_1",
      name: "Old Revoked Key",
      role: "operator",
      project_id: "proj_1",
      project_name: "Researching",
      requests: 5,
      projects_touched: 1,
      revoked: true,
    },
  ],
  incident_feed: [],
  ledger: [],
} as unknown as TenantDashboardData;

describe("UX Polish & Capability Upgrade", () => {
  it("resolveGatewayBaseUrl normalizes bare localhost URLs to include /v1", () => {
    expect(resolveGatewayBaseUrl("http://127.0.0.1:8080")).toBe("https://api.orbitkernel.dev/v1");
    expect(resolveGatewayBaseUrl("")).toBe("https://api.orbitkernel.dev/v1");
    expect(resolveGatewayBaseUrl("https://api.orbitkernel.dev")).toBe("https://api.orbitkernel.dev/v1");
    expect(resolveGatewayBaseUrl("https://api.orbitkernel.dev/api/v1/")).toBe("https://api.orbitkernel.dev/api/v1");
  });

  it("DashboardView shows active ORBIT access key count (2) and excludes revoked count from badge", () => {
    const html = renderToStaticMarkup(
      <DashboardView
        data={sampleDashboard}
        loading={false}
        error={null}
        unit="usd"
        onUnitChange={vi.fn()}
        inrPerUsd={92.83}
        range="7d"
        advancedMode={false}
        onRangeChange={vi.fn()}
        customFrom=""
        customTo=""
        onCustomDatesChange={vi.fn()}
        projectId="all"
        onProjectChange={vi.fn()}
        onRefresh={vi.fn()}
        onOpenRecharge={vi.fn()}
        onVerifyKey={vi.fn()}
        onRenameKey={vi.fn()}
        onRenameOrbitKey={vi.fn()}
        onRevokeOrbitKey={vi.fn()}
        onExportCsv={vi.fn()}
      />,
    );

    expect(html).toContain("ORBIT access keys (2)");
    expect(html).not.toContain("ORBIT access keys (3)");
  });

  it("ProjectDetailView renders all 5 tabs, breadcrumb without arrows, normalized /v1 URL, and ActionMenu", () => {
    const html = renderToStaticMarkup(
      <ProjectDetailView
        project={sampleProject}
        providerKeys={[]}
        projectKeys={[
          {
            key_id: "pk_1",
            tenant_id: "t_1",
            name: "researching-default",
            key_prefix: "orb_proj_abc",
            masked_key: "orb_proj_abc••••",
            retrievable: true,
            roles: ["operator"],
            project_id: "proj_1",
            created_at: "2026-12-01T00:00:00Z",
            revoked_at: null,
            last_used_at: null,
          },
        ]}
        apiBaseUrl="http://127.0.0.1:8080"
        mcpUrl="https://app.orbitkernel.dev/api/mcp"
        criticalCount={0}
        onBack={vi.fn()}
        onGenerateKey={vi.fn(async () => undefined)}
        onRevealKey={vi.fn(async () => "orb_proj_secret")}
        onRevokeKey={vi.fn(async () => undefined)}
        onRotateKey={vi.fn(async () => undefined)}
        onLoadMemory={vi.fn(async () => ({ entries: [], total_count: 0 }))}
        onUpsertMemory={vi.fn(async () => undefined)}
        onDeleteMemoryKey={vi.fn(async () => undefined)}
        onClearMemory={vi.fn(async () => undefined)}
        onLoadLogs={vi.fn(async () => ({ logs: [], critical_count: 0, warning_count: 0 }))}
        onUpdateProject={vi.fn(async () => undefined)}
        onDeleteProject={vi.fn(async () => undefined)}
      />,
    );

    expect(html).toContain("Keys &amp; Connect");
    expect(html).toContain("Routing &amp; Providers");
    expect(html).toContain("Guardrails &amp; Budget");
    expect(html).toContain("Logs &amp; Handoffs");
    expect(html).toContain("Memory &amp; Settings");
    expect(html).toContain("Projects");
    expect(html).not.toContain("←");
    expect(html).not.toContain("http://127.0.0.1:8080");
    expect(html).toContain("https://api.orbitkernel.dev/v1");
    expect(html).toContain('aria-label="Project actions for Researching"');
    expect(html).toContain("Today&#x27;s spend");
    expect(html).toContain("1 active key");
  });

  it("OrbitCloudDocs renders #compliance section with all 4 presets, and GuardrailsView exposes Learn more + Docs link", () => {
    expect(COMPLIANCE_PRESETS.map((p) => p.id)).toEqual(["dpdp", "gdpr", "hipaa", "all"]);
    expect(COMPLIANCE_PRESET_MAP.dpdp.exampleAfter).toContain("[AADHAAR_REDACTED]");

    const docsHtml = renderToStaticMarkup(
      <OrbitCloudDocs
        siteBaseUrl="https://orbitkernel.dev"
        onBackHome={vi.fn()}
        onOpenAuth={vi.fn()}
      />,
    );
    expect(docsHtml).toContain('id="doc-compliance"');
    expect(docsHtml).toContain("India DPDP");
    expect(docsHtml).toContain("EU GDPR");
    expect(docsHtml).toContain("US HIPAA");
    expect(docsHtml).toContain("Strict All");
    expect(docsHtml).toContain("Bidirectional Streaming SSE Protection");

    const grHtml = renderToStaticMarkup(
      <GuardrailsView
        initialPreset="dpdp"
        initialMode="mask"
        initialDailyCapUsd="25"
        initialLoopHealing={true}
        busy={false}
        onSave={vi.fn()}
        onOpenProjects={vi.fn()}
      />,
    );
    expect(grHtml).toContain("Learn more");
    expect(grHtml).toContain('href="/app/docs#compliance"');
    expect(typeof act).toBe("function");
  });
});
