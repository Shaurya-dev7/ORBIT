import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ApiKeysView } from "../src/components/ApiKeysView";
import { ProjectDetailView } from "../src/components/ProjectDetailView";
import { ProjectKeysPanel } from "../src/components/ProjectKeysPanel";
import { ProjectLogsPanel } from "../src/components/ProjectLogsPanel";
import type {
  ConsoleProject,
  NamedOrbitApiKey,
  ProjectLogEntry,
} from "../src/lib/consoleApi";

const MOCK_PROJECT: ConsoleProject = {
  project_id: "p_alpha",
  tenant_id: "t_1",
  slug: "alpha-agent",
  name: "Alpha Agent",
  daily_budget_nano_usd: null,
  daily_spent_nano_usd: 0,
  budget_day_utc: "2026-12-27",
  protection_enabled: true,
  routing_mode: "advanced_role_routing",
  pinned_provider_key_ids: ["pk_1"],
  routing_config_json: JSON.stringify({
    allow_model_override: false,
    role_routes: {
      researcher: { provider_key_id: "pk_1", default_model: "gemini-4-neon", fallback_key_ids: [] },
      coder: { provider_key_id: "pk_2", default_model: "gpt-6.2-sol", fallback_key_ids: [] },
    },
  }),
  status: "active",
  created_at: "2026-12-27T00:00:00Z",
  updated_at: "2026-12-27T00:00:00Z",
};

const MOCK_KEYS: NamedOrbitApiKey[] = [
  {
    key_id: "k_prod",
    tenant_id: "t_1",
    name: "Cursor Prod",
    key_prefix: "orb_proj_8f2a",
    masked_key: "orb_proj_8f2a••••••••4c91",
    retrievable: true,
    project_id: "p_alpha",
    roles: ["operator"],
    created_at: "2026-12-27T00:00:00Z",
    last_used_at: "2026-12-27T01:00:00Z",
    total_requests: 12,
  },
  {
    key_id: "k_ci",
    tenant_id: "t_1",
    name: "GitHub CI",
    key_prefix: "orb_proj_aa11",
    masked_key: "orb_proj_aa11••••••••bb22",
    retrievable: true,
    project_id: "p_alpha",
    roles: ["operator"],
    created_at: "2026-12-27T00:05:00Z",
  },
  {
    key_id: "k_legacy",
    tenant_id: "t_1",
    name: "Old Legacy Key",
    key_prefix: "orb_11223344",
    masked_key: "orb_11223344••••••••",
    retrievable: false,
    project_id: "p_alpha",
    roles: ["operator"],
    created_at: "2026-12-01T00:00:00Z",
  },
];

const MOCK_LOGS: ProjectLogEntry[] = [
  {
    log_id: "log_1",
    timestamp: "2026-12-27T01:10:00Z",
    severity: "critical",
    api_key_id: "k_prod",
    api_key_name: "Cursor Prod",
    event_type: "PROVIDER_KEY_MISSING",
    code: "PROVIDER_KEY_MISSING",
    http_status: 403,
    model: "gpt-6.2-sol",
    latency_ms: 4,
    cost_nano_usd: 0,
    message: "No enabled provider key found for model gpt-6.2-sol",
    details: {},
  },
  {
    log_id: "log_2",
    timestamp: "2026-12-27T01:09:00Z",
    severity: "warning",
    api_key_id: "k_ci",
    api_key_name: "GitHub CI",
    event_type: "RATE_LIMITED",
    code: "RATE_LIMITED",
    http_status: 429,
    model: "gemini-4-neon",
    latency_ms: 120,
    cost_nano_usd: 0,
    message: "Upstream rate limit hit",
    details: {},
  },
  {
    log_id: "log_3",
    timestamp: "2026-12-27T01:08:00Z",
    severity: "info",
    api_key_id: "k_prod",
    api_key_name: "Cursor Prod",
    event_type: "CHAT_COMPLETED",
    code: null,
    http_status: 200,
    model: "gemini-4-neon",
    latency_ms: 480,
    cost_nano_usd: 1500,
    message: "Completed cleanly",
    details: {},
  },
];

describe("ProjectKeysPanel", () => {
  it("renders half-hidden masked keys for multiple project keys and never exposes plaintext secrets", () => {
    const html = renderToStaticMarkup(
      <ProjectKeysPanel
        project={MOCK_PROJECT}
        keys={MOCK_KEYS}
        apiBaseUrl="https://cloud.orbit.dev/api/v1"
        mcpUrl="https://cloud.orbit.dev/api/mcp"
        onGenerateKey={vi.fn(async () => {})}
        onRevealKey={vi.fn(async () => "orb_proj_8f2a_SECRET_FULL_VALUE_4c91")}
        onRevokeKey={vi.fn(async () => {})}
        onRotateKey={vi.fn(async () => {})}
      />,
    );

    expect(html).toContain("Cursor Prod");
    expect(html).toContain("GitHub CI");
    expect(html).toContain("Old Legacy Key");
    expect(html).toContain("orb_proj_8f2a••••••••4c91");
    expect(html).toContain("orb_proj_aa11••••••••bb22");
    expect(html).not.toContain("SECRET_FULL_VALUE");
    expect(html).toContain("Generate New Key");
    expect(html).toContain("Copy key");
    expect(html).toContain('aria-label="Actions for Cursor Prod"');
    expect(html).not.toContain("Revoke &amp; Generate New");
    expect(html).toContain("Use This Code");
    expect(html).toContain("Use This Prompt");
    expect(html).toContain("Use MCP / IDE Config");
    expect(html).toContain("Use $ORBIT_API_KEY env var");
  });
});

describe("ProjectLogsPanel", () => {
  it("renders critical highlighting, filter pills, and API key attribution", () => {
    const html = renderToStaticMarkup(
      <ProjectLogsPanel
        project={MOCK_PROJECT}
        projectKeys={MOCK_KEYS}
        logs={MOCK_LOGS}
        criticalCount={1}
        warningCount={1}
        loading={false}
        severityFilter="all"
        apiKeyFilter=""
        searchQuery=""
        onSeverityChange={vi.fn()}
        onApiKeyFilterChange={vi.fn()}
        onSearchChange={vi.fn()}
        onRefresh={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    expect(html).toContain("Project Logs");
    expect(html).toContain("Critical Only (1)");
    expect(html).toContain("Warnings (1)");
    expect(html).toContain("CRITICAL");
    expect(html).toContain("PROVIDER_KEY_MISSING");
    expect(html).toContain("Cursor Prod");
    expect(html).toContain("GitHub CI");
    expect(html).toContain("var(--status-danger)");
  });
});

describe("ApiKeysView (/app/api-keys replacement)", () => {
  it("defaults strictly to project-scoped keys, renders zero plaintext banners, and collapses global keys under Advanced", () => {
    const globalKey: NamedOrbitApiKey = {
      key_id: "k_ws",
      tenant_id: "t_1",
      name: "Global Legacy Key",
      project_id: null,
      key_prefix: "orb_ws_5e31",
      masked_key: "orb_ws_5e31••••••••99zz",
      retrievable: true,
      roles: ["operator"],
      created_at: "2026-12-27T00:00:00Z",
    };

    const html = renderToStaticMarkup(
      <ApiKeysView
        projects={[MOCK_PROJECT]}
        apiKeys={[MOCK_KEYS[0], globalKey]}
        onCreateProjectKey={vi.fn(async () => {})}
        onRevealKey={vi.fn(async () => "orb_proj_8f2a_SECRET_FULL_4c91")}
        onRotateKey={vi.fn(async () => {})}
        onRevokeKey={vi.fn(async () => {})}
        onGoToProjects={vi.fn()}
      />,
    );

    expect(html).toContain("Project API Keys");
    expect(html).toContain("Generate Project API Key");
    expect(html).not.toContain("Copy now (shown once)");
    expect(html).not.toContain("SECRET_FULL");
    expect(html).toContain("orb_proj_8f2a••••••••4c91");
    expect(html).toContain("Advanced: Global Workspace Keys (Multi-Project)");
    // Closed by default: global key name is hidden inside collapsed accordion
    expect(html).not.toContain("Global Legacy Key");
  });

  it("shows count (0) -> (1) cleanly on ProjectDetailView (researching) without rendering raw secret", () => {
    const researching: ConsoleProject = {
      ...MOCK_PROJECT,
      project_id: "prj_researching",
      slug: "researching",
      name: "researching",
    };
    const commonProps = {
      project: researching,
      providerKeys: [],
      apiBaseUrl: "http://localhost:3000/api/v1",
      mcpUrl: "http://localhost:3000/api/mcp",
      criticalCount: 0,
      onBack: vi.fn(),
      onGenerateKey: vi.fn(async () => {}),
      onRevealKey: vi.fn(async () => "orb_proj_77aa_NEVER_IN_DOM_88bb"),
      onRevokeKey: vi.fn(async () => {}),
      onRotateKey: vi.fn(async () => {}),
      onLoadMemory: vi.fn(async () => ({ entries: [], total_count: 0 })),
      onUpsertMemory: vi.fn(async () => {}),
      onDeleteMemoryKey: vi.fn(async () => {}),
      onClearMemory: vi.fn(async () => {}),
      onLoadLogs: vi.fn(async () => ({ logs: [], critical_count: 0, warning_count: 0 })),
      onUpdateProject: vi.fn(async () => {}),
      onDeleteProject: vi.fn(async () => {}),
    };

    const htmlZero = renderToStaticMarkup(<ProjectDetailView {...commonProps} projectKeys={[]} />);
    expect(htmlZero).toContain("Project Keys · researching (0)");

    const newKey: NamedOrbitApiKey = {
      key_id: "k_res_1",
      tenant_id: "t_1",
      name: "researching-key-1",
      project_id: "prj_researching",
      key_prefix: "orb_proj_77aa",
      masked_key: "orb_proj_77aa••••••••88bb",
      retrievable: true,
      roles: ["operator"],
      created_at: "2026-12-27T00:10:00Z",
    };
    const htmlOne = renderToStaticMarkup(
      <ProjectDetailView {...commonProps} projectKeys={[newKey]} />,
    );
    expect(htmlOne).toContain("Project Keys · researching (1)");
    expect(htmlOne).toContain("orb_proj_77aa••••••••88bb");
    expect(htmlOne).not.toContain("NEVER_IN_DOM");
  });

  it("renders Website Vault vs Local .env Pass-Through toggle cleanly without leaking raw secrets", () => {
    const html = renderToStaticMarkup(
      <ProjectKeysPanel
        project={MOCK_PROJECT}
        keys={[MOCK_KEYS[0]]}
        apiBaseUrl="http://localhost:3000/api/v1"
        mcpUrl="http://localhost:3000/api/mcp"
        onGenerateKey={vi.fn(async () => {})}
        onRevealKey={vi.fn(async () => "orb_proj_NEVER_SHOWN_SECRET")}
        onRevokeKey={vi.fn(async () => {})}
        onRotateKey={vi.fn(async () => {})}
      />,
    );
    expect(html).toContain("Website Vault (Recommended)");
    expect(html).toContain("Local .env Pass-Through (Zero Storage)");
    expect(html).not.toContain("orb_proj_NEVER_SHOWN_SECRET");
  });
});
