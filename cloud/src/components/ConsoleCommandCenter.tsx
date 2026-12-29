import React, { useMemo, useState } from "react";
import {
  Check,
  Copy,
  Cpu,
  FolderKanban,
  KeyRound,
  Play,
  ShieldCheck,
  Terminal,
} from "lucide-react";
import type {
  ConsoleProject,
  ConsoleSummary,
  NamedOrbitApiKey,
} from "../lib/consoleApi";
import { type DisplayUnit, formatMoney } from "../lib/units";

export interface TestCallResult {
  ok: boolean;
  status: number;
  latency_ms: number;
  provider?: string;
  model?: string;
  error_code?: string;
  summary?: string;
  raw?: unknown;
}

export interface ConsoleCommandCenterProps {
  summary: ConsoleSummary | null;
  unit: DisplayUnit;
  inrPerUsd: number;
  apiBaseUrl: string;
  mcpUrl: string;
  guardrailsLabel?: string;
  guardrailsCapLabel?: string;
  onNavigate: (
    section: "provider-keys" | "projects" | "api-keys" | "guardrails" | "mcp",
  ) => void;
  onOpenProject: (projectId: string, tab?: "keys" | "memory" | "logs" | "settings") => void;
  onRunTestCall?: (input: {
    projectId: string;
    prompt: string;
  }) => Promise<TestCallResult>;
}

type SnippetTab = "ai_prompt" | "handoff" | "mcp" | "python" | "typescript" | "curl";

export const ConsoleCommandCenter: React.FC<ConsoleCommandCenterProps> = ({
  summary,
  unit,
  inrPerUsd,
  apiBaseUrl,
  mcpUrl,
  guardrailsLabel = "Balanced · Mask",
  guardrailsCapLabel = "No daily cap",
  onNavigate,
  onOpenProject,
  onRunTestCall,
}) => {
  const projects: ConsoleProject[] = summary?.projects ?? [];
  const providerKeys = summary?.provider_keys ?? [];
  const apiKeys: NamedOrbitApiKey[] = (summary?.api_keys ?? []).filter((k) => !k.revoked_at);

  const [selectedProjId, setSelectedProjId] = useState<string>(projects[0]?.project_id ?? "");
  const [prompt, setPrompt] = useState("Return a 1-sentence confirmation that ORBIT governance is active.");
  const [running, setRunning] = useState(false);
  const [testResult, setTestResult] = useState<TestCallResult | null>(null);
  const [showRaw, setShowRaw] = useState(false);

  const [tab, setTab] = useState<SnippetTab>("ai_prompt");
  const [keyMode, setKeyMode] = useState<"vault" | "ephemeral">("vault");
  const [copied, setCopied] = useState(false);

  const activeProject =
    projects.find((p) => p.project_id === selectedProjId) ?? projects[0] ?? null;

  const projectKeys = activeProject
    ? apiKeys.filter((k) => k.project_id === activeProject.project_id)
    : [];
  const primaryKey = projectKeys[0] ?? apiKeys[0] ?? null;
  const maskedKey = primaryKey?.masked_key || (primaryKey ? `${primaryKey.key_prefix}••••••••` : "$ORBIT_API_KEY");

  const resolvedApiBase = (apiBaseUrl || "").replace(/\/+$/, "") || "/api/v1";
  const resolvedMcp = (mcpUrl || "").replace(/\/+$/, "") || "/api/mcp";

  const liveProviderCount = providerKeys.filter(
    (k) => k.enabled && k.last_health_status !== "invalid_key",
  ).length;
  const invalidProviderCount = providerKeys.filter(
    (k) => k.last_health_status === "invalid_key",
  ).length;
  const todaySpend = projects.reduce((sum, p) => sum + (p.daily_spent_nano_usd ?? 0), 0);

  const snippet = useMemo(() => {
    const slug = activeProject?.slug ?? "my-project";
    const extraHeadersPython =
      keyMode === "ephemeral"
        ? `,\n    default_headers={"X-Orbit-Provider-Key": os.environ["OPENAI_API_KEY"]}`
        : "";
    const extraHeadersTs =
      keyMode === "ephemeral"
        ? `,\n  defaultHeaders: { "X-Orbit-Provider-Key": process.env.OPENAI_API_KEY ?? "" }`
        : "";
    const extraHeaderCurl =
      keyMode === "ephemeral"
        ? ` \\\n  -H "X-Orbit-Provider-Key: $OPENAI_API_KEY"`
        : "";

    if (tab === "python") {
      return `import os\nfrom openai import OpenAI\n\nclient = OpenAI(\n    base_url="${resolvedApiBase}",\n    api_key=os.environ.get("ORBIT_API_KEY", "${maskedKey}")${extraHeadersPython}\n)\n\nresp = client.chat.completions.create(\n    model="auto",\n    messages=[{"role": "user", "content": "Hello from ${slug}"}]\n)\nprint(resp.choices[0].message.content)`;
    }
    if (tab === "typescript") {
      return `import OpenAI from "openai";\n\nconst client = new OpenAI({\n  baseURL: "${resolvedApiBase}",\n  apiKey: process.env.ORBIT_API_KEY ?? "${maskedKey}"${extraHeadersTs}\n});\n\nconst resp = await client.chat.completions.create({\n  model: "auto",\n  messages: [{ role: "user", content: "Hello from ${slug}" }]\n});\nconsole.log(resp.choices[0].message.content);`;
    }
    if (tab === "curl") {
      return `curl -sS "${resolvedApiBase}/chat/completions" \\\n  -H "Authorization: Bearer $ORBIT_API_KEY" \\\n  -H "Content-Type: application/json"${extraHeaderCurl} \\\n  -d '{"model":"auto","messages":[{"role":"user","content":"Hello from ${slug}"}]}'`;
    }
    if (tab === "mcp") {
      return JSON.stringify(
        {
          mcpServers: {
            orbit: {
              url: resolvedMcp,
              headers: {
                Authorization: "Bearer $ORBIT_API_KEY",
              },
            },
          },
        },
        null,
        2,
      );
    }
    if (tab === "handoff") {
      return `# Step 1: Run planner/researcher and capture x-orbit-run-id\n# Step 2: Pass X-Orbit-Context-From: <run1_id> into the next call\ncurl -sS "${resolvedApiBase}/chat/completions" \\\n  -H "Authorization: Bearer $ORBIT_API_KEY" \\\n  -H "X-Orbit-Context-From: <run1_id>" \\\n  -H "Content-Type: application/json" \\\n  -d '{"model":"auto","messages":[{"role":"user","content":"Summarize prior step"}]}'`;
    }
    return `Connect this project to ORBIT Cloud (${slug}):\n- Base URL: ${resolvedApiBase}\n- Auth: Authorization: Bearer $ORBIT_API_KEY (${maskedKey})\n- Mode: ${keyMode === "ephemeral" ? "Local .env Pass-Through (send X-Orbit-Provider-Key per request)" : "Website Vault (encrypted BYOK in ORBIT)"}\n- Send a quick test call to /chat/completions with model="auto".`;
  }, [activeProject?.slug, keyMode, maskedKey, resolvedApiBase, resolvedMcp, tab]);

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(snippet);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      // Clipboard blocked
    }
  };

  const handleRunTest = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!activeProject) return;
    setRunning(true);
    setTestResult(null);
    setShowRaw(false);
    try {
      if (onRunTestCall) {
        const res = await onRunTestCall({
          projectId: activeProject.project_id,
          prompt: prompt.trim() || "Ping",
        });
        setTestResult(res);
      } else {
        setTestResult({
          ok: false,
          status: 501,
          latency_ms: 0,
          error_code: "TEST_RUNNER_UNAVAILABLE",
          summary: "Live test runner is not wired in this environment.",
        });
      }
    } catch (err) {
      setTestResult({
        ok: false,
        status: 500,
        latency_ms: 0,
        error_code: "REQUEST_FAILED",
        summary: err instanceof Error ? err.message : "Test call failed",
      });
    } finally {
      setRunning(false);
    }
  };

  return (
    <div style={{ display: "grid", gap: 20 }}>
      {/* Clean Header */}
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "flex-end",
          gap: 12,
          flexWrap: "wrap",
        }}
      >
        <div>
          <h1 style={{ margin: 0, fontSize: "1.55rem", fontWeight: 650, letterSpacing: "-0.02em", color: "var(--ink-primary)" }}>
            Console
          </h1>
          <p style={{ margin: "6px 0 0", fontSize: 13.5, color: "var(--ink-secondary)" }}>
            Run live governed test calls, grab ready-to-paste connect snippets, and check workspace readiness.
          </p>
        </div>

        {activeProject && (
          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <select
              aria-label="Active project"
              className="input"
              value={activeProject.project_id}
              onChange={(e) => setSelectedProjId(e.target.value)}
              style={{ minHeight: 34, width: 200, fontSize: 12.5, padding: "0 10px" }}
            >
              {projects.map((p) => (
                <option key={p.project_id} value={p.project_id}>
                  {p.name}
                </option>
              ))}
            </select>
            <button
              type="button"
              className="btn"
              style={{ minHeight: 34, fontSize: 12.5, padding: "0 12px" }}
              onClick={() => onOpenProject(activeProject.project_id, "keys")}
            >
              Open project
            </button>
          </div>
        )}
      </div>

      {/* 4 Clickable Workspace Readiness Summary Cards */}
      <div className="dash-kpi-grid">
        <button
          type="button"
          className="card cmd-readiness-card"
          onClick={() => onNavigate("provider-keys")}
        >
          <div className="cmd-readiness-top">
            <span className="cmd-readiness-label">
              <Cpu size={14} aria-hidden="true" /> Provider vault
            </span>
          </div>
          <div className="mono cmd-readiness-val">
            {providerKeys.length === 0 ? "0 keys" : `${liveProviderCount} live`}
          </div>
          <div className="cmd-readiness-sub">
            {invalidProviderCount > 0 ? (
              <span style={{ color: "var(--status-danger)" }}>
                {invalidProviderCount} invalid (401) · Manage keys
              </span>
            ) : (
              "Manage keys"
            )}
          </div>
        </button>

        <button
          type="button"
          className="card cmd-readiness-card"
          onClick={() => onNavigate("projects")}
        >
          <div className="cmd-readiness-top">
            <span className="cmd-readiness-label">
              <FolderKanban size={14} aria-hidden="true" /> Projects
            </span>
          </div>
          <div className="mono cmd-readiness-val">
            {projects.length} active
          </div>
          <div className="cmd-readiness-sub">
            {formatMoney(todaySpend, unit, inrPerUsd)} today · Manage
          </div>
        </button>

        <button
          type="button"
          className="card cmd-readiness-card"
          onClick={() =>
            activeProject
              ? onOpenProject(activeProject.project_id, "keys")
              : onNavigate("api-keys")
          }
        >
          <div className="cmd-readiness-top">
            <span className="cmd-readiness-label">
              <KeyRound size={14} aria-hidden="true" /> API keys
            </span>
          </div>
          <div className="mono cmd-readiness-val">
            {projectKeys.length || apiKeys.length} active
          </div>
          <div className="cmd-readiness-sub">
            {activeProject ? `Locked to ${activeProject.slug}` : "Manage keys"}
          </div>
        </button>

        <button
          type="button"
          className="card cmd-readiness-card"
          onClick={() => onNavigate("guardrails")}
        >
          <div className="cmd-readiness-top">
            <span className="cmd-readiness-label">
              <ShieldCheck size={14} aria-hidden="true" /> Guardrails
            </span>
          </div>
          <div className="cmd-readiness-val" style={{ fontSize: "1.05rem" }}>
            {guardrailsLabel}
          </div>
          <div className="cmd-readiness-sub">
            {guardrailsCapLabel} · Edit
          </div>
        </button>
      </div>

      {projects.length === 0 ? (
        <section className="acct-card" style={{ padding: "32px 24px", display: "grid", gap: 12, justifyItems: "start" }}>
          <h2 style={{ margin: 0, fontSize: 16, fontWeight: 600, color: "var(--ink-primary)" }}>
            Create your first project to get started
          </h2>
          <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-secondary)", maxWidth: "54ch" }}>
            Every project comes with an isolated daily spend cap, scoped <code>orb_proj_...</code> API keys, and dedicated logs.
          </p>
          <button type="button" className="btn btn-primary" onClick={() => onNavigate("projects")}>
            Create your first project
          </button>
        </section>
      ) : (
        <div className="cmd-two-col">
          {/* Left: Live Governed Test Playground */}
          <section className="acct-card" style={{ padding: "20px 22px", display: "grid", gap: 14, alignContent: "start" }}>
            <div>
              <h2 style={{ margin: 0, fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
                Live governed test call
              </h2>
              <div className="mono" style={{ fontSize: 11.5, color: "var(--ink-muted)", marginTop: 4 }}>
                POST {resolvedApiBase}/chat/completions · {activeProject?.name}
              </div>
            </div>

            <form onSubmit={handleRunTest} style={{ display: "grid", gap: 12 }}>
              <label style={{ display: "grid", gap: 6, fontSize: 12.5, color: "#c9d0dc" }}>
                Test prompt
                <textarea
                  className="input"
                  rows={3}
                  value={prompt}
                  onChange={(e) => setPrompt(e.target.value)}
                  style={{ padding: "10px 12px", resize: "vertical", fontSize: 13, lineHeight: 1.5 }}
                />
              </label>
              <button
                type="submit"
                className="btn btn-primary"
                disabled={running}
                style={{ width: "fit-content", minHeight: 36, fontSize: 13 }}
              >
                <Play size={13} aria-hidden="true" />
                <span>{running ? "Running…" : "Run governed test call"}</span>
              </button>
            </form>

            {testResult && (
              <div
                style={{
                  padding: "12px 14px",
                  borderRadius: 9,
                  background: "var(--bg-canvas)",
                  border: testResult.ok
                    ? "1px solid rgba(16, 185, 129, 0.32)"
                    : "1px solid rgba(239, 68, 68, 0.32)",
                  display: "grid",
                  gap: 8,
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                  <span
                    className="mono"
                    style={{
                      fontSize: 12,
                      fontWeight: 600,
                      color: testResult.ok ? "var(--status-ok)" : "var(--status-danger)",
                    }}
                  >
                    {testResult.ok
                      ? `Passed in ${testResult.latency_ms}ms`
                      : `${testResult.error_code || "Failed"} (HTTP ${testResult.status})`}
                  </span>
                  <span className="mono" style={{ fontSize: 11.5, color: "var(--ink-muted)", fontVariantNumeric: "tabular-nums" }}>
                    {[testResult.provider, testResult.model, `${testResult.latency_ms}ms`]
                      .filter(Boolean)
                      .join(" · ")}
                  </span>
                </div>
                {testResult.summary && (
                  <div style={{ fontSize: 13, color: "var(--ink-secondary)", lineHeight: 1.5 }}>
                    {testResult.summary}
                  </div>
                )}
                {testResult.raw !== undefined && (
                  <div>
                    <button
                      type="button"
                      className="proj-inline-link mono"
                      style={{ fontSize: 11.5 }}
                      onClick={() => setShowRaw((v) => !v)}
                    >
                      {showRaw ? "Hide raw JSON" : "Show raw JSON"}
                    </button>
                    {showRaw && (
                      <pre
                        className="mono"
                        style={{
                          margin: "8px 0 0",
                          padding: 10,
                          borderRadius: 6,
                          background: "var(--bg-canvas)",
                          border: "1px solid var(--border-hairline)",
                          color: "#c9d0dc",
                          fontSize: 11.5,
                          overflowX: "auto",
                        }}
                      >
                        {JSON.stringify(testResult.raw, null, 2)}
                      </pre>
                    )}
                  </div>
                )}
              </div>
            )}
          </section>

          {/* Right: Quick Connect Studio */}
          <section className="acct-card" style={{ padding: "20px 22px", display: "grid", gap: 12, alignContent: "start" }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <div style={{ display: "inline-flex", alignItems: "center", gap: 7, fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
                <Terminal size={15} color="var(--accent-brand)" aria-hidden="true" />
                Quick connect
              </div>
              <div className="dash-seg-group" role="group" aria-label="Provider key mode">
                <button
                  type="button"
                  className={`dash-seg-btn ${keyMode === "vault" ? "is-active" : ""}`}
                  onClick={() => setKeyMode("vault")}
                >
                  Website Vault
                </button>
                <button
                  type="button"
                  className={`dash-seg-btn ${keyMode === "ephemeral" ? "is-active" : ""}`}
                  onClick={() => setKeyMode("ephemeral")}
                >
                  Local .env
                </button>
              </div>
            </div>

            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
                {(
                  [
                    ["ai_prompt", "AI prompt"],
                    ["handoff", "2-step handoff"],
                    ["mcp", "MCP"],
                    ["python", "Python"],
                    ["typescript", "TypeScript"],
                    ["curl", "cURL"],
                  ] as const
                ).map(([id, label]) => (
                  <button
                    key={id}
                    type="button"
                    className={`dash-seg-btn ${tab === id ? "is-active" : ""}`}
                    style={{
                      fontSize: 11.5,
                      padding: "4px 8px",
                      border: "1px solid var(--border-hairline)",
                      borderRadius: 6,
                    }}
                    onClick={() => setTab(id)}
                  >
                    {label}
                  </button>
                ))}
              </div>
              <button type="button" className="btn" style={{ minHeight: 30, fontSize: 12, padding: "0 10px" }} onClick={handleCopy}>
                {copied ? <Check size={12} /> : <Copy size={12} />}
                {copied ? "Copied" : "Copy"}
              </button>
            </div>

            <pre
              className="mono"
              style={{
                margin: 0,
                padding: 12,
                borderRadius: 8,
                background: "var(--bg-code)",
                border: "1px solid var(--border-hairline)",
                color: "var(--ink-primary)",
                fontSize: 11.8,
                lineHeight: 1.55,
                overflowX: "auto",
                maxHeight: 240,
              }}
            >
              {snippet}
            </pre>

            <div style={{ display: "flex", justifyContent: "space-between", flexWrap: "wrap", gap: 8, paddingTop: 4 }}>
              <button
                type="button"
                className="proj-inline-link"
                onClick={() =>
                  activeProject
                    ? onOpenProject(activeProject.project_id, "keys")
                    : onNavigate("api-keys")
                }
              >
                Mint or rotate key
              </button>
              <button
                type="button"
                className="proj-inline-link"
                onClick={() => onNavigate("mcp")}
              >
                Open MCP studio
              </button>
            </div>
          </section>
        </div>
      )}
    </div>
  );
};
