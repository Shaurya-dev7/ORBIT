import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AccountLayout } from "../src/components/AccountLayout";
import { ConsoleView } from "../src/components/ConsoleView";
import { DashboardView } from "../src/components/DashboardView";
import type { ConsoleSummary, TenantDashboardData } from "../src/lib/consoleApi";
import { formatMoney, formatSignedMoney, formatTokens } from "../src/lib/units";

const BASE_SUMMARY: ConsoleSummary = {
  wallet: {
    balance_nano_usd: 25_000_000_000,
    enforced: true,
  },
  provider_keys: [
    {
      key_id: "pvk_1",
      name: "OpenAI Primary",
      provider: "openai",
      key_hint: "...1111",
      key_version: 2,
      priority_rank: 0,
      enabled: true,
      role_tags: ["planner"],
      starting_balance_nano_usd: 50_000_000_000,
      last_health_status: "verified",
      created_at: "2026-12-25T00:00:00Z",
      updated_at: "2026-12-25T00:00:00Z",
    },
  ],
  api_keys: [
    {
      key_id: "ak_1",
      tenant_id: "u_test_1",
      name: "Cursor Laptop",
      key_prefix: "orb_1234",
      roles: ["developer"],
      created_at: "2026-12-25T00:00:00Z",
    },
  ],
  projects: [
    {
      project_id: "proj_1",
      tenant_id: "u_test_1",
      slug: "research-1",
      name: "Research 1",
      daily_budget_nano_usd: 10_000_000_000,
      daily_spent_nano_usd: 2_000_000_000,
      budget_day_utc: "2026-12-25",
      protection_enabled: true,
      routing_mode: "simple_auto_failover",
      status: "active",
      created_at: "2026-12-25T00:00:00Z",
      updated_at: "2026-12-25T00:00:00Z",
    },
  ],
  active_alerts: [],
  onboarding_checklist: {},
};

const BASE_DASHBOARD: TenantDashboardData = {
  tenant_id: "u_test_1",
  range: "7d",
  from_ts: "2026-12-18T00:00:00Z",
  to_ts: "2026-12-25T00:00:00Z",
  kpis: {
    orbit_balance_nano_usd: 25_000_000_000,
    enforce_credits: true,
    approx_provider_bill_nano_usd: 4_250_000_000,
    tokens_in: 120_000,
    tokens_out: 45_000,
    tokens_cached: 30_000,
    tokens_exact_ratio: 1.0,
    total_requests: 142,
    total_runs: 18,
    success_rate_pct: 99.3,
    p50_latency_ms: 215,
    crashes_recovered: 2,
    failovers_recovered: 3,
    duplicates_prevented: 2,
    loops_stopped: 1,
    pii_masked_count: 4,
    estimated_saved_nano_usd: 1_500_000_000,
  },
  timeseries: [
    {
      bucket_ts: "2026-12-25T00:00:00Z",
      requests: 142,
      tokens_in: 120_000,
      tokens_out: 45_000,
      tokens_cached: 30_000,
      approx_provider_bill_nano_usd: 4_250_000_000,
      orbit_deducted_nano_usd: 750_000_000,
      crashes_recovered: 2,
      failovers: 3,
      loops_stopped: 1,
      pii_masked: 4,
      outcome_unknown_paused: 0,
    },
  ],
  orbit_deduction_breakdown: {
    gateway_calls: 500_000_000,
    durable_steps: 150_000_000,
    security_checks: 100_000_000,
    sandbox_compute: 0,
    storage_gb_day: 0,
  },
  provider_key_stats: [
    {
      key_id: "pvk_1",
      name: "OpenAI Primary",
      provider: "openai",
      key_hint: "...1111",
      priority_rank: 0,
      enabled: true,
      requests: 139,
      traffic_share_pct: 97.9,
      succeeded: 136,
      rate_limited_429: 3,
      upstream_errors_5xx: 0,
      auth_quota_errors: 0,
      failovers_away: 3,
      tokens_in: 118_000,
      tokens_out: 44_000,
      tokens_cached: 30_000,
      p50_ms: 210,
      p95_ms: 480,
      approx_cost_nano_usd: 4_100_000_000,
      starting_balance_nano_usd: 50_000_000_000,
      estimated_remaining_nano_usd: 45_900_000_000,
      health_status: "verified",
      last_active_at: "2026-12-25T10:00:00Z",
    },
  ],
  orbit_api_key_stats: [
    {
      key_id: "ak_1",
      name: "Cursor Laptop",
      role: "developer",
      project_id: "proj_1",
      project_name: "Research 1",
      requests: 142,
      projects_touched: 1,
      last_used_at: "2026-12-25T10:00:00Z",
      revoked: false,
    },
  ],
  model_bill_breakdown: [
    {
      provider: "openai",
      model: "gpt-4o-mini",
      tokens_in: 120_000,
      tokens_out: 45_000,
      tokens_cached: 30_000,
      input_rate_per_1m_usd: 0.15,
      output_rate_per_1m_usd: 0.6,
      tokens_exact: true,
      approx_cost_nano_usd: 4_250_000_000,
    },
  ],
  project_summaries: [
    {
      project_id: "proj_1",
      slug: "research-1",
      name: "Research 1",
      daily_budget_nano_usd: 10_000_000_000,
      daily_spent_nano_usd: 2_000_000_000,
      total_tokens: 165_000,
      requests: 142,
      status: "active",
    },
  ],
  incident_feed: [
    {
      ts: "2026-12-25T09:58:00Z",
      project_name: "Research 1",
      category: "failover",
      provider_key_name: "OpenAI Backup",
      fallback_key_name: "OpenAI Backup",
      plain_summary: "Primary key hit a temporary limit and auto-switched to 'OpenAI Backup' (1 retry).",
      saved_nano_usd: 500_000,
      raw_error_code: "UPSTREAM_429",
      task_id: "task-abc",
      attempt_epoch: 1,
    },
  ],
  ledger: [
    {
      entry_id: "led_1",
      ts: "2026-12-25T08:00:00Z",
      entry_type: "recharge",
      operation: "top_up",
      project_name: null,
      task_or_ref: "rzp_pay_123",
      quantity: 1,
      unit_rate_label: "Prepaid top-up",
      delta_nano_usd: 25_000_000_000,
      balance_after_nano_usd: 25_000_000_000,
    },
  ],
};

describe("ORBIT Units & Frontend Console + Dashboard Views", () => {
  it("converts NanoUsd accurately across ORBIT Coins, USD ($), and INR (₹)", () => {
    expect(formatMoney(25_000_000_000, "coins", 92.83)).toBe("25,000 Coins");
    expect(formatMoney(25_000_000_000, "usd", 92.83)).toBe("$25.00");
    expect(formatMoney(25_000_000_000, "inr", 92.83)).toBe("₹2,320.75");
    expect(formatMoney(500_000, "coins", 92.83)).toBe("0.5 Coins");
    expect(formatSignedMoney(1_000_000_000, "coins", 92.83)).toBe("+1,000 Coins");
    expect(formatTokens(1_250_000)).toBe("1.25M");
  });

  it("renders ConsoleView with 1-key default and activates Auto-Failover badge on 2+ enabled keys", () => {
    const noop = vi.fn().mockResolvedValue(undefined);
    const html1 = renderToStaticMarkup(
      <ConsoleView
        summary={BASE_SUMMARY}
        loading={false}
        advancedMode={false}
        unit="coins"
        inrPerUsd={92.83}
        onAddProviderKey={noop}
        onRenameProviderKey={noop}
        onToggleProviderKey={noop}
        onDeleteProviderKey={noop}
        onVerifyProviderKey={noop}
        onReorderProviderKeys={noop}
        onCreateProject={noop}
        onUpdateProject={noop}
        onDeleteProject={noop}
        onCreateOrbitKey={vi.fn().mockResolvedValue({ key: BASE_SUMMARY.api_keys[0], plaintext_key: "orb_test" })}
        onRenameOrbitKey={noop}
        onRevokeOrbitKey={noop}
        onLoadConnectKit={vi.fn().mockResolvedValue({ project_id: "proj_1", slug: "research-1", name: "Research 1", api_base_url: "http://localhost/v1", mcp_url: "http://localhost/api/mcp", prompt: "", python_snippet: "", typescript_snippet: "", mcp_json: { mcpServers: { orbit: { url: "", headers: {} } } } })}
        onOpenRecharge={noop}
      />,
    );
    expect(html1).toContain("OpenAI Primary");
    expect(html1).not.toContain("Auto-Failover Active");
    expect(html1).not.toContain("roles: planner");

    const twoKeySummary: ConsoleSummary = {
      ...BASE_SUMMARY,
      provider_keys: [
        ...BASE_SUMMARY.provider_keys,
        {
          ...BASE_SUMMARY.provider_keys[0],
          key_id: "pvk_2",
          name: "OpenAI Backup",
          priority_rank: 1,
        },
      ],
    };
    const html2 = renderToStaticMarkup(
      <ConsoleView
        summary={twoKeySummary}
        loading={false}
        advancedMode={true}
        unit="usd"
        inrPerUsd={92.83}
        onAddProviderKey={noop}
        onRenameProviderKey={noop}
        onToggleProviderKey={noop}
        onDeleteProviderKey={noop}
        onVerifyProviderKey={noop}
        onReorderProviderKeys={noop}
        onCreateProject={noop}
        onUpdateProject={noop}
        onDeleteProject={noop}
        onCreateOrbitKey={vi.fn().mockResolvedValue({ key: BASE_SUMMARY.api_keys[0], plaintext_key: "orb_test" })}
        onRenameOrbitKey={noop}
        onRevokeOrbitKey={noop}
        onLoadConnectKit={vi.fn().mockResolvedValue({ project_id: "proj_1", slug: "research-1", name: "Research 1", api_base_url: "http://localhost/v1", mcp_url: "http://localhost/api/mcp", prompt: "", python_snippet: "", typescript_snippet: "", mcp_json: { mcpServers: { orbit: { url: "", headers: {} } } } })}
        onOpenRecharge={noop}
      />,
    );
    expect(html2).toContain("Auto-Failover Active (#1 → #2)");
    // Roles are managed on agents, not displayed on provider keys/models.
    expect(html2).not.toContain("roles: planner");
    // Wallet balance banner was moved to top bar / Dashboard KPIs in Batch 2.
    expect(html2).not.toContain("ORBIT PROTECTION WALLET");
    expect(html2).toContain('aria-label="Actions for OpenAI Primary"');
  });

  it("renders all 6 DashboardView sections across Coins/USD/INR and Simple/Advanced modes", () => {
    const noop = vi.fn().mockResolvedValue(undefined);
    const coinsHtml = renderToStaticMarkup(
      <DashboardView
        data={BASE_DASHBOARD}
        loading={false}
        error={null}
        advancedMode={false}
        unit="coins"
        onUnitChange={noop}
        inrPerUsd={92.83}
        range="7d"
        onRangeChange={noop}
        customFrom=""
        customTo=""
        onCustomDatesChange={noop}
        projectId="all"
        onProjectChange={noop}
        onRefresh={noop}
        onOpenRecharge={noop}
        onVerifyKey={noop}
        onRenameKey={noop}
        onRenameOrbitKey={noop}
        onRevokeOrbitKey={noop}
        onExportCsv={noop}
      />,
    );
    expect(coinsHtml).toContain("25,000 Coins");
    expect(coinsHtml).toContain("4,250 Coins");
    expect(coinsHtml).toContain("142 reqs");
    expect(coinsHtml).toContain("5 recovered");
    expect(coinsHtml).toContain("Export CSV");
    expect(coinsHtml).toContain("gpt-4o-mini");
    expect(coinsHtml).not.toContain("Raw");

    const inrAdvHtml = renderToStaticMarkup(
      <DashboardView
        data={BASE_DASHBOARD}
        loading={false}
        error={null}
        advancedMode={true}
        unit="inr"
        onUnitChange={noop}
        inrPerUsd={92.83}
        range="7d"
        onRangeChange={noop}
        customFrom=""
        customTo=""
        onCustomDatesChange={noop}
        projectId="proj_1"
        onProjectChange={noop}
        onRefresh={noop}
        onOpenRecharge={noop}
        onVerifyKey={noop}
        onRenameKey={noop}
        onRenameOrbitKey={noop}
        onRevokeOrbitKey={noop}
        onExportCsv={noop}
      />,
    );
    expect(inrAdvHtml).toContain("₹2,320.75");
    expect(inrAdvHtml).toContain("Plain-English explanation");
  });

  it("renders DashboardView loading skeleton and error recovery cleanly", () => {
    const noop = vi.fn().mockResolvedValue(undefined);
    const loadingHtml = renderToStaticMarkup(
      <DashboardView
        data={null}
        loading={true}
        error={null}
        advancedMode={false}
        unit="coins"
        onUnitChange={noop}
        inrPerUsd={92.83}
        range="7d"
        onRangeChange={noop}
        customFrom=""
        customTo=""
        onCustomDatesChange={noop}
        projectId="all"
        onProjectChange={noop}
        onRefresh={noop}
        onOpenRecharge={noop}
        onVerifyKey={noop}
        onRenameKey={noop}
        onRenameOrbitKey={noop}
        onRevokeOrbitKey={noop}
        onExportCsv={noop}
      />,
    );
    expect(loadingHtml).toContain("Loading dashboard metrics");

    const errHtml = renderToStaticMarkup(
      <DashboardView
        data={null}
        loading={false}
        error="Backend timeout"
        advancedMode={false}
        unit="coins"
        onUnitChange={noop}
        inrPerUsd={92.83}
        range="7d"
        onRangeChange={noop}
        customFrom=""
        customTo=""
        onCustomDatesChange={noop}
        projectId="all"
        onProjectChange={noop}
        onRefresh={noop}
        onOpenRecharge={noop}
        onVerifyKey={noop}
        onRenameKey={noop}
        onRenameOrbitKey={noop}
        onRevokeOrbitKey={noop}
        onExportCsv={noop}
      />,
    );
    expect(errHtml).toContain("Unable to load dashboard");
    expect(errHtml).toContain("Backend timeout");
  });

  it("renders honest health status dots and labels (Gray Not Tested, Red Invalid Key, Green Live)", () => {
    const noop = async () => {};
    const html = renderToStaticMarkup(
      <ConsoleView
        summary={{
          ...BASE_SUMMARY,
          provider_keys: [
            { ...BASE_SUMMARY.provider_keys[0], key_id: "pvk_untested", name: "Untested", last_health_status: null },
            { ...BASE_SUMMARY.provider_keys[0], key_id: "pvk_bad", name: "Bad", last_health_status: "invalid_key" },
            { ...BASE_SUMMARY.provider_keys[0], key_id: "pvk_live", name: "Live", last_health_status: "live" },
          ],
        }}
        loading={false}
        advancedMode={false}
        unit="coins"
        inrPerUsd={92.83}
        onAddProviderKey={async () => {}}
        onRenameProviderKey={noop}
        onToggleProviderKey={noop}
        onDeleteProviderKey={noop}
        onVerifyProviderKey={async () => {}}
        onReorderProviderKeys={noop}
        onCreateProject={noop}
        onUpdateProject={noop}
        onDeleteProject={noop}
        onCreateOrbitKey={async () => ({ key: BASE_SUMMARY.api_keys[0], plaintext_key: "orb_x" })}
        onRenameOrbitKey={noop}
        onRevokeOrbitKey={noop}
        onLoadConnectKit={async () => ({} as never)}
        onOpenRecharge={noop}
      />,
    );
    expect(html).toContain("Not Tested");
    expect(html).toContain("#64748B");
    expect(html).toContain("Invalid Key");
    expect(html).toContain("var(--status-danger)");
    expect(html).toContain("Live");
    expect(html).toContain("var(--status-ok)");
  });

  it("restores all 15 sidebar items in 3 groups with pinned footer and zero duplicate top nav", () => {
    const baseProps = {
      onSelectNav: vi.fn(),
      onGoHome: vi.fn(),
      onSignOut: vi.fn(),
      fullName: "Shaurya Deep",
      email: "shaurya@orbitkernel.dev",
      accountType: "individual" as const,
      workspaceName: "ORBIT Dev",
      tenantId: "u_test_1",
      memberCount: 2,
      pendingApprovalsCount: 3,
      workspaces: [{ tenant_id: "u_test_1", role: "owner", is_personal: true }],
      activeWorkspaceId: "u_test_1",
      onSwitchWorkspace: vi.fn(),
      balanceLabel: "25,000 Coins",
      advancedMode: false,
      onToggleAdvancedMode: vi.fn(),
    };

    const html = renderToStaticMarkup(
      <AccountLayout {...baseProps} activeNav="dashboard">
        <div>overview-body</div>
      </AccountLayout>,
    );
    expect(html).not.toContain("Quick workspace navigation");
    expect(html).not.toContain("Profile sections");
    for (const label of [
      "Dashboard",
      "Console",
      "Live runs",
      "Approvals",
      "Projects",
      "API keys",
      "Provider keys",
      "MCP connect",
      "Guardrails",
      "Usage credits",
      "Plan &amp; invoices",
      "Members",
      "Profile",
      "Cloud Home",
      "Sign out",
    ]) {
      expect(html).toContain(label);
    }
    expect(html).toContain("is-amber");

    const profileHtml = renderToStaticMarkup(
      <AccountLayout {...baseProps} activeNav="profile">
        <div>profile-body</div>
      </AccountLayout>,
    );
    expect(profileHtml).toContain("Profile sections");

    for (const legacyKey of ["api-keys", "console", "guardrails"] as const) {
      const legacyHtml = renderToStaticMarkup(
        <AccountLayout {...baseProps} activeNav={legacyKey}>
          <div>legacy-{legacyKey}</div>
        </AccountLayout>,
      );
      expect(legacyHtml).toContain(`legacy-${legacyKey}`);
    }
  });

  it("renders balanced 4-card KPI strip, proper pluralization, p50 — when 0ms, and real legend dots", () => {
    const noop = vi.fn().mockResolvedValue(undefined);
    const sparse: TenantDashboardData = {
      ...BASE_DASHBOARD,
      kpis: {
        ...BASE_DASHBOARD.kpis,
        enforce_credits: false,
        total_runs: 1,
        p50_latency_ms: 0,
        crashes_recovered: 0,
        failovers_recovered: 0,
        loops_stopped: 0,
        pii_masked_count: 0,
        estimated_saved_nano_usd: 0,
      },
      timeseries: [
        {
          ...BASE_DASHBOARD.timeseries[0],
          crashes_recovered: 0,
          failovers: 0,
          loops_stopped: 0,
          pii_masked: 0,
          outcome_unknown_paused: 0,
        },
      ],
      provider_key_stats: [
        {
          ...BASE_DASHBOARD.provider_key_stats[0],
          key_id: "pvk_bad",
          name: "fake key",
          requests: 0,
          succeeded: 0,
          rate_limited_429: 0,
          health_status: "invalid_key",
        },
      ],
    };
    const html = renderToStaticMarkup(
      <DashboardView
        data={sparse}
        loading={false}
        error={null}
        advancedMode={false}
        unit="coins"
        onUnitChange={noop}
        inrPerUsd={92.83}
        range="7d"
        onRangeChange={noop}
        customFrom=""
        customTo=""
        onCustomDatesChange={noop}
        projectId="all"
        onProjectChange={noop}
        onRefresh={noop}
        onOpenRecharge={noop}
        onVerifyKey={noop}
        onRenameKey={noop}
        onRenameOrbitKey={noop}
        onRevokeOrbitKey={noop}
        onExportCsv={noop}
      />,
    );
    expect(html).toContain("dash-kpi-grid");
    expect(html).toContain("No daily hard-stop");
    expect(html).toContain("1 run ·");
    expect(html).not.toContain("1 runs");
    expect(html).toContain("p50 —");
    expect(html).not.toContain("p50 0ms");
    expect(html).toContain("0 issues");
    expect(html).not.toContain("(green)");
    expect(html).not.toContain("(amber)");
    expect(html).not.toContain("(red)");
    expect(html).toContain("Invalid key");
    expect(html).toContain("No incidents recorded in this period");
  });
});
