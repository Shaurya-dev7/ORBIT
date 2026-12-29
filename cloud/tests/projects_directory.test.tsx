import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ActionMenu } from "../src/components/ActionMenu";
import { ConfirmActionModal } from "../src/components/ConfirmActionModal";
import { ProjectsDirectoryView } from "../src/components/ProjectsDirectoryView";
import { ProjectKeysPanel } from "../src/components/ProjectKeysPanel";
import type { ConsoleProject, ConsoleSummary, NamedOrbitApiKey } from "../src/lib/consoleApi";

const sampleProject: ConsoleProject = {
  project_id: "proj_alpha",
  tenant_id: "u_test",
  name: "Alpha Gateway",
  slug: "alpha-gateway",
  status: "active",
  daily_budget_nano_usd: 5_000_000_000,
  daily_spent_nano_usd: 250_000_000,
  budget_day_utc: "2026-12-28",
  protection_enabled: true,
  routing_mode: "auto_failover",
  pinned_provider_key_ids: [],
  created_at: "2026-12-01T00:00:00Z",
  updated_at: "2026-12-28T00:00:00Z",
};

const sampleKey: NamedOrbitApiKey = {
  key_id: "key_1",
  tenant_id: "u_test",
  name: "alpha-default",
  key_prefix: "orb_proj_8f2a",
  masked_key: "orb_proj_8f2a••••••••4c91",
  retrievable: true,
  roles: ["operator"],
  project_id: "proj_alpha",
  created_at: "2026-12-01T00:00:00Z",
  last_used_at: null,
  revoked_at: null,
  total_requests: 12,
};

const sampleSummary: ConsoleSummary = {
  wallet: {
    balance_nano_usd: 10_000_000_000,
    enforce_credits: true,
  },
  projects: [sampleProject],
  provider_keys: [],
  api_keys: [sampleKey],
  recent_runs: [],
} as unknown as ConsoleSummary;

describe("ProjectsDirectoryView, ActionMenu & ConfirmActionModal", () => {
  it("renders dedicated Projects directory without Wallet banner, 127.0.0.1:8080 snippet, or raw secrets", () => {
    const html = renderToStaticMarkup(
      <ProjectsDirectoryView
        summary={sampleSummary}
        loading={false}
        unit="usd"
        inrPerUsd={92.83}
        apiBaseUrl="https://app.orbitkernel.dev/api/v1"
        mcpUrl="https://app.orbitkernel.dev/api/mcp"
        onCreateProject={vi.fn(async () => {})}
        onUpdateProject={vi.fn(async () => {})}
        onDeleteProject={vi.fn(async () => {})}
        onGenerateKey={vi.fn(async () => {})}
        onRevealKey={vi.fn(async () => "orb_proj_8f2a_secret_4c91")}
        onRevokeKey={vi.fn(async () => {})}
        onRotateKey={vi.fn(async () => {})}
        onLoadMemory={vi.fn(async () => ({ entries: [], total_count: 0 }))}
        onUpsertMemory={vi.fn(async () => {})}
        onDeleteMemoryKey={vi.fn(async () => {})}
        onClearMemory={vi.fn(async () => {})}
        onLoadLogs={vi.fn(async () => ({ logs: [], critical_count: 0, warning_count: 0 }))}
      />,
    );

    expect(html).toContain(">Projects</h1>");
    expect(html).toContain("Alpha Gateway");
    expect(html).toContain('aria-label="Actions for Alpha Gateway"');
    expect(html).not.toContain("ORBIT PROTECTION WALLET");
    expect(html).not.toContain("127.0.0.1:8080");
    expect(html).not.toContain("orb_proj_8f2a_secret_4c91");
  });

  it("renders accessible ActionMenu trigger with aria-haspopup=menu", () => {
    const html = renderToStaticMarkup(
      <ActionMenu
        ariaLabel="Actions for Alpha Gateway"
        items={[
          { id: "open", label: "Keys & connect", onSelect: vi.fn() },
          { id: "delete", label: "Delete project…", danger: true, dividerBefore: true, onSelect: vi.fn() },
        ]}
      />,
    );

    expect(html).toContain('aria-label="Actions for Alpha Gateway"');
    expect(html).toContain('aria-haspopup="menu"');
    expect(html).toContain('aria-expanded="false"');
  });

  it("renders ConfirmActionModal with dialog role, impacts, and disabled confirm until slug matches", () => {
    const html = renderToStaticMarkup(
      <ConfirmActionModal
        open={true}
        title='Delete project "Alpha Gateway"?'
        impacts={["Revokes 1 active project-locked API key immediately."]}
        safeNote="Your provider vault keys are unaffected."
        confirmLabel="Delete project"
        requireTextMatch="alpha-gateway"
        onCancel={vi.fn()}
        onConfirm={vi.fn()}
      />,
    );

    expect(html).toContain('role="dialog"');
    expect(html).toContain('aria-modal="true"');
    expect(html).toContain("Revokes 1 active project-locked API key immediately.");
    expect(html).toContain('placeholder="alpha-gateway"');
    expect(html).toContain("disabled=\"\"");
  });

  it("keeps Website Vault / Local .env toggle and moves Rotate/Revoke into ActionMenu in ProjectKeysPanel", () => {
    const html = renderToStaticMarkup(
      <ProjectKeysPanel
        project={sampleProject}
        keys={[sampleKey]}
        apiBaseUrl="https://app.orbitkernel.dev/api/v1"
        mcpUrl="https://app.orbitkernel.dev/api/mcp"
        onGenerateKey={vi.fn(async () => {})}
        onRevealKey={vi.fn(async () => "orb_proj_8f2a_secret_4c91")}
        onRevokeKey={vi.fn(async () => {})}
        onRotateKey={vi.fn(async () => {})}
      />,
    );

    expect(html).toContain("Website Vault");
    expect(html).toContain("Local .env");
    expect(html).toContain("Copy key");
    expect(html).toContain('aria-label="Actions for alpha-default"');
    expect(html).not.toContain("Revoke &amp; Generate New");
    expect(html).not.toContain("orb_proj_8f2a_secret_4c91");
  });
});
