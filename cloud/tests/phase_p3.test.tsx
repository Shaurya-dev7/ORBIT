import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { GatewayErrorJustificationCard } from "../src/components/GatewayErrorJustificationCard";
import { GatewayHandoffRunsPanel } from "../src/components/GatewayHandoffRunsPanel";
import {
  draftRowsToRoleRoutes,
  ProjectRoutingEditor,
  roleRoutesToDraftRows,
  validateRoleRouteRows,
} from "../src/components/ProjectRoutingEditor";
import {
  parseOrbitGatewayError,
  parseProjectRoutingConfig,
  type ConsoleProject,
  type GatewayRunRecord,
  type NamedProviderKey,
} from "../src/lib/consoleApi";

const MOCK_KEYS: NamedProviderKey[] = [
  {
    key_id: "k1",
    name: "Gemini Research",
    provider: "gemini",
    key_hint: "AIz...1234",
    key_version: 1,
    priority_rank: 1,
    enabled: true,
    role_tags: ["researcher"],
    last_health_status: "live",
    created_at: "2026-12-26T00:00:00Z",
    updated_at: "2026-12-26T00:00:00Z",
  },
  {
    key_id: "k2",
    name: "OpenAI Coder",
    provider: "openai",
    key_hint: "sk-...5678",
    key_version: 1,
    priority_rank: 2,
    enabled: true,
    role_tags: ["coder"],
    last_health_status: "live",
    created_at: "2026-12-26T00:00:00Z",
    updated_at: "2026-12-26T00:00:00Z",
  },
  {
    key_id: "k3",
    name: "Groq Fast",
    provider: "groq",
    key_hint: "gsk...9012",
    key_version: 1,
    priority_rank: 3,
    enabled: true,
    role_tags: [],
    last_health_status: "unverified",
    created_at: "2026-12-26T00:00:00Z",
    updated_at: "2026-12-26T00:00:00Z",
  },
];

const MOCK_PROJECT: ConsoleProject = {
  project_id: "p1",
  tenant_id: "t1",
  slug: "alpha",
  name: "Alpha Research",
  daily_budget_nano_usd: null,
  daily_spent_nano_usd: 0,
  budget_day_utc: "2026-12-26",
  protection_enabled: true,
  routing_mode: "advanced_role_routing",
  pinned_provider_key_ids: ["k1", "k2"],
  routing_config_json: JSON.stringify({
    allow_model_override: false,
    role_routes: {
      researcher: { provider_key_id: "k1", default_model: "gemini-4-neon", fallback_key_ids: [] },
      coder: { provider_key_id: "k2", default_model: "gpt-6.2-sol", fallback_key_ids: [] },
    },
  }),
  status: "active",
  created_at: "2026-12-26T00:00:00Z",
  updated_at: "2026-12-26T00:00:00Z",
};

describe("Phase P3 UI & Helpers", () => {
  it("parses and validates N-of-M key pinning and role routing mappings", () => {
    const cfg = parseProjectRoutingConfig(MOCK_PROJECT.routing_config_json);
    expect(cfg.allow_model_override).toBe(false);
    expect(Object.keys(cfg.role_routes)).toEqual(["researcher", "coder"]);

    const rows = roleRoutesToDraftRows(cfg.role_routes);
    expect(validateRoleRouteRows("pin", ["k1", "k2"], "advanced_role_routing", rows)).toBeNull();

    // Reject mapping to unpinned key
    const badErr = validateRoleRouteRows("pin", ["k1"], "advanced_role_routing", rows);
    expect(badErr).toContain("coder");

    const serialized = draftRowsToRoleRoutes(rows);
    expect(serialized.researcher.provider_key_id).toBe("k1");
    expect(serialized.coder.default_model).toBe("gpt-6.2-sol");

    const html = renderToStaticMarkup(
      <ProjectRoutingEditor
        idPrefix="test"
        providerKeys={MOCK_KEYS}
        keyScope="pin"
        onKeyScopeChange={() => {}}
        pinnedKeyIds={["k1", "k2"]}
        onPinnedKeyIdsChange={() => {}}
        routingMode="advanced_role_routing"
        onRoutingModeChange={() => {}}
        roleRows={rows}
        onRoleRowsChange={() => {}}
        allowModelOverride={false}
        onAllowModelOverrideChange={() => {}}
        defaultExpanded
      />,
    );
    expect(html).toContain("2 of 3");
    expect(html).toContain("Role Routing");
    expect(html).toContain("Gemini Research");
    expect(html).toContain("Allow Model Override");
    expect(html).not.toContain("AIz...1234"); // zero raw or masked key secrets in editor chips
  });

  it("renders GatewayErrorJustificationCard with $0.00 charged, suggested_fixes, and action CTAs", () => {
    const parsed = parseOrbitGatewayError({
      error: {
        type: "orbit_configuration_error",
        code: "PROVIDER_KEY_MISSING",
        param: "model",
        message: "No active provider key found for gemini.",
        retryable: false,
        details: {
          requested_model: "gemini-4-neon",
          resolved_provider: "gemini",
          project: "alpha",
          available_providers: ["openai"],
          available_key_names: ["OpenAI Coder"],
          pinned_key_names: ["OpenAI Coder"],
          configured_roles: ["coder"],
          suggested_fixes: ["Add a Gemini provider key in Provider Keys."],
          docs_url: "/docs/errors/#PROVIDER_KEY_MISSING",
        },
      },
    });
    expect(parsed).not.toBeNull();

    const html = renderToStaticMarkup(<GatewayErrorJustificationCard error={parsed!} />);
    expect(html).toContain("PROVIDER_KEY_MISSING");
    expect(html).toContain("gemini-4-neon");
    expect(html).toContain("gemini");
    expect(html).toContain("openai");
    expect(html).toContain("$0.00 charged");
    expect(html).toContain("Add a Gemini provider key in Provider Keys.");
    expect(html).toContain("/app/provider-keys");
    expect(html).toContain("/app/projects");
  });

  it("renders GatewayHandoffRunsPanel showing parent run lineage, selected key, and taint badge", () => {
    const runs: GatewayRunRecord[] = [
      {
        run_id: "run_1",
        tenant_id: "t1",
        project_id: "p1",
        role: "researcher",
        selected_key_name: "Gemini Research",
        selected_provider: "gemini",
        selected_model: "gemini-4-neon",
        parent_run_ids: [],
        summary_text: "Found 2 root causes.",
        artifact_digest: null,
        payload_bytes: 512,
        taint_state: { kind: "tainted", sources: ["web_fetch"] },
        created_at: "2026-12-26T01:00:00Z",
        expires_at: "2026-12-27T01:00:00Z",
      },
      {
        run_id: "run_2",
        tenant_id: "t1",
        project_id: "p1",
        role: "coder",
        selected_key_name: "OpenAI Coder",
        selected_provider: "openai",
        selected_model: "gpt-6.2-sol",
        parent_run_ids: ["run_1"],
        summary_text: "Applied patch cleanly.",
        artifact_digest: "abcd1234",
        payload_bytes: 1024,
        taint_state: { kind: "tainted", sources: ["web_fetch"] },
        created_at: "2026-12-26T01:01:00Z",
        expires_at: "2026-12-27T01:01:00Z",
      },
    ];

    const html = renderToStaticMarkup(
      <GatewayHandoffRunsPanel
        runs={runs}
        projects={[MOCK_PROJECT]}
        loading={false}
        selectedProjectId="all"
        onProjectFilterChange={() => {}}
        onRefresh={() => {}}
      />,
    );
    expect(html).toContain("run_2");
    expect(html).toContain("coder");
    expect(html).toContain("run_1");
    expect(html).toContain("researcher");
    expect(html).toContain("OpenAI Coder");
    expect(html).toContain("tainted");
  });
});
