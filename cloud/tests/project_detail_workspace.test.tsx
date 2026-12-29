import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ProjectDetailView } from "../src/components/ProjectDetailView";
import { ConsoleView } from "../src/components/ConsoleView";
import { ToastProvider } from "../src/components/ToastProvider";
import type { ConsoleProject, ConsoleSummary, NamedOrbitApiKey } from "../src/lib/consoleApi";

const MOCK_PROJECT: ConsoleProject = {
  project_id: "p_alpha",
  tenant_id: "t_1",
  slug: "project-ev",
  name: "Project EV",
  daily_budget_nano_usd: null,
  daily_spent_nano_usd: 0,
  budget_day_utc: "2026-12-27",
  protection_enabled: true,
  routing_mode: "simple_auto_failover",
  pinned_provider_key_ids: [],
  status: "active",
  created_at: "2026-12-27T00:00:00Z",
  updated_at: "2026-12-27T00:00:00Z",
};

const MOCK_PROJ_KEY: NamedOrbitApiKey = {
  key_id: "k_proj_1",
  tenant_id: "t_1",
  name: "Cursor EV",
  project_id: "p_alpha",
  key_prefix: "orb_proj_8f2a",
  masked_key: "orb_proj_8f2a••••••••4c91",
  retrievable: true,
  roles: ["operator"],
  created_at: "2026-12-27T00:00:00Z",
};

const MOCK_GLOBAL_KEY: NamedOrbitApiKey = {
  key_id: "k_global_1",
  tenant_id: "t_1",
  name: "Workspace Master",
  project_id: null,
  key_prefix: "orb_ws_11aa",
  masked_key: "orb_ws_11aa••••••••99zz",
  retrievable: true,
  roles: ["operator"],
  created_at: "2026-12-27T00:00:00Z",
};

describe("ProjectDetailView", () => {
  it("renders breadcrumb header, all 5 tabs, and half-hidden project keys", () => {
    const html = renderToStaticMarkup(
      <ProjectDetailView
        project={MOCK_PROJECT}
        providerKeys={[]}
        projectKeys={[MOCK_PROJ_KEY]}
        apiBaseUrl="http://localhost:3000/api/v1"
        mcpUrl="http://localhost:3000/api/mcp"
        criticalCount={2}
        onBack={vi.fn()}
        onGenerateKey={vi.fn(async () => {})}
        onRevealKey={vi.fn(async () => "orb_proj_8f2a_HIDDEN_SECRET_4c91")}
        onRevokeKey={vi.fn(async () => {})}
        onRotateKey={vi.fn(async () => {})}
        onLoadMemory={vi.fn(async () => ({ entries: [], total_count: 0 }))}
        onUpsertMemory={vi.fn(async () => {})}
        onDeleteMemoryKey={vi.fn(async () => {})}
        onClearMemory={vi.fn(async () => {})}
        onLoadLogs={vi.fn(async () => ({ logs: [], critical_count: 2, warning_count: 0 }))}
        onUpdateProject={vi.fn(async () => {})}
        onDeleteProject={vi.fn(async () => {})}
      />,
    );

    expect(html).toContain("Projects");
    expect(html).not.toContain("←");
    expect(html).toContain("Keys &amp; Connect");
    expect(html).toContain("Routing &amp; Providers");
    expect(html).toContain("Guardrails &amp; Budget");
    expect(html).toContain("Logs &amp; Handoffs (2)");
    expect(html).toContain("Memory &amp; Settings");
    expect(html).toContain("orb_proj_8f2a••••••••4c91");
    expect(html).not.toContain("HIDDEN_SECRET");
  });
});

describe("ConsoleView project cards & collapsed global keys", () => {
  it("renders clickable Open Project cards and collapses Global Workspace Keys by default", () => {
    const summary: ConsoleSummary = {
      wallet: { balance_nano_usd: 1_000_000_000, enforced: true },
      provider_keys: [],
      api_keys: [MOCK_PROJ_KEY, MOCK_GLOBAL_KEY],
      projects: [MOCK_PROJECT],
      active_alerts: [],
      onboarding_checklist: {},
    };
    const html = renderToStaticMarkup(
      <ToastProvider>
        <ConsoleView
          summary={summary}
          loading={false}
          unit="usd"
          inrPerUsd={85}
          advancedMode={false}
          onAddProviderKey={vi.fn(async () => {})}
          onRenameProviderKey={vi.fn(async () => {})}
          onToggleProviderKey={vi.fn(async () => {})}
          onDeleteProviderKey={vi.fn(async () => {})}
          onReorderProviderKeys={vi.fn(async () => {})}
          onVerifyProviderKey={vi.fn(async () => ({
            key_id: "pk_1",
            provider: "openai",
            ok: true,
            status: "live",
            latency_ms: 10,
            message: "ok",
            checked_at: "2026-12-27T00:00:00Z",
          }))}
          onCreateProject={vi.fn(async () => {})}
          onUpdateProject={vi.fn(async () => {})}
          onDeleteProject={vi.fn(async () => {})}
          onCreateOrbitKey={vi.fn(async () => ({
            key: MOCK_PROJ_KEY,
            plaintext_key: "orb_proj_8f2a_NEVER_SHOWN_4c91",
          }))}
          onRenameOrbitKey={vi.fn(async () => {})}
          onRevokeOrbitKey={vi.fn(async () => {})}
          onLoadConnectKit={vi.fn(async () => {
            throw new Error("unused");
          })}
          onOpenRecharge={vi.fn()}
        />
      </ToastProvider>,
    );

    expect(html).toContain("Open Project →");
    expect(html).toContain("Advanced: Global Workspace Keys (Multi-Project)");
    // Closed by default: the global key name should NOT be rendered inside the collapsed accordion body.
    expect(html).not.toContain("Workspace Master");
    expect(html).not.toContain("NEVER_SHOWN");
  });
});
