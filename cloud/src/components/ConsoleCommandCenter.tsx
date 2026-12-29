import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  CheckCircle2,
  Copy,
  Cpu,
  FolderKanban,
  KeyRound,
  Play,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Terminal,
} from "lucide-react";
import type {
  ConsoleProject,
  ConsoleSummary,
  NamedOrbitApiKey,
} from "../lib/consoleApi";
import { type DisplayUnit, formatMoney } from "../lib/units";
import { resolveGatewayBaseUrl } from "./ProjectKeysPanel";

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
  loading?: boolean;
  unit: DisplayUnit;
  inrPerUsd: number;
  apiBaseUrl: string;
  mcpUrl: string;
  guardrailsLabel?: string;
  guardrailsCapLabel?: string;
  onNavigate: (
    section: "provider-keys" | "projects" | "api-keys" | "guardrails" | "mcp" | "credits",
  ) => void;
  onOpenProject: (projectId: string, tab?: "keys" | "memory" | "logs" | "settings") => void;
  onRunTestCall?: (input: {
    projectId: string;
    prompt: string;
  }) => Promise<TestCallResult>;
}

type SnippetTab = "ai_prompt" | "handoff" | "mcp" | "python" | "typescript" | "curl";

const SNIPPET_TABS: ReadonlyArray<{ id: SnippetTab; label: string }> = [
  { id: "ai_prompt", label: "AI prompt" },
  { id: "handoff", label: "2-step handoff" },
  { id: "mcp", label: "MCP" },
  { id: "python", label: "Python" },
  { id: "typescript", label: "TypeScript" },
  { id: "curl", label: "cURL" },
];

interface SessionCheck {
  seq: number;
  result: TestCallResult;
}

function explainTestError(code?: string, status?: number): {
  explanation: string;
  actionLabel?: string;
  actionTarget?: "provider-keys" | "credits" | "guardrails";
} {
  const c = (code ?? "").toUpperCase();
  if (c.includes("PROVIDER_KEY_MISSING") || c.includes("PROJECT_KEY_NOT_PINNED")) {
    return {
      explanation: "No live BYOK provider key matched this workspace/project.",
      actionLabel: "Check Provider keys",
      actionTarget: "provider-keys",
    };
  }
  if (c.includes("CREDITS_EXHAUSTED") || c.includes("BUDGET_EXHAUSTED") || status === 402) {
    return {
      explanation: "Prepaid balance or project daily cap reached $0.00 hard stop.",
      actionLabel: "Add credits",
      actionTarget: "credits",
    };
  }
  if (c.includes("PII") || status === 422) {
    return {
      explanation: "Guardrail policy blocked the request before upstream dispatch.",
      actionLabel: "Review Guardrails",
      actionTarget: "guardrails",
    };
  }
  if (status === 401 || status === 403) {
    return {
      explanation: "Authentication or permission check failed for this workspace session.",
      actionLabel: "Check Provider keys",
      actionTarget: "provider-keys",
    };
  }
  return {
    explanation: "The kernel health and credits check returned an error.",
  };
}

export const ConsoleCommandCenter: React.FC<ConsoleCommandCenterProps> = ({
  summary,
  loading = false,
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

  const [selectedProjId, setSelectedProjId] = useState<string>(() => {
    if (typeof window !== "undefined") {
      const slug = new URLSearchParams(window.location.search).get("project");
      if (slug) {
        const match = projects.find((p) => p.slug === slug);
        if (match) return match.project_id;
      }
    }
    return projects[0]?.project_id ?? "";
  });
  const [running, setRunning] = useState(false);
  const [elapsedMs, setElapsedMs] = useState(0);
  const [testResult, setTestResult] = useState<TestCallResult | null>(null);
  const [sessionChecks, setSessionChecks] = useState<SessionCheck[]>([]);
  const [showRaw, setShowRaw] = useState(false);
  const [copiedJson, setCopiedJson] = useState(false);
  const [activationDismissed, setActivationDismissed] = useState(false);

  const [tab, setTab] = useState<SnippetTab>("ai_prompt");
  const [keyMode, setKeyMode] = useState<"vault" | "ephemeral">("vault");
  const [copied, setCopied] = useState(false);
  const [copyError, setCopyError] = useState<string | null>(null);
  const [copiedEndpoint, setCopiedEndpoint] = useState(false);
  const requestSeqRef = useRef(0);
  const testSectionRef = useRef<HTMLElement | null>(null);

  const activeProject =
    projects.find((p) => p.project_id === selectedProjId) ?? projects[0] ?? null;

  useEffect(() => {
    if (!activeProject || typeof window === "undefined") return;
    try {
      const url = new URL(window.location.href);
      if (url.searchParams.get("project") !== activeProject.slug) {
        url.searchParams.set("project", activeProject.slug);
        window.history.replaceState({}, "", url.toString());
      }
    } catch {
      // ignore history errors in sandboxed contexts
    }
  }, [activeProject]);

  useEffect(() => {
    if (!running) {
      setElapsedMs(0);
      return;
    }
    const started = Date.now();
    const id = window.setInterval(() => setElapsedMs(Date.now() - started), 60);
    return () => window.clearInterval(id);
  }, [running]);

  const projectKeys = activeProject
    ? apiKeys.filter((k) => k.project_id === activeProject.project_id)
    : [];
  const activeKeyCountForScope = activeProject ? projectKeys.length : apiKeys.length;
  const primaryKey = projectKeys[0] ?? apiKeys[0] ?? null;
  const maskedKey =
    primaryKey?.masked_key ||
    (primaryKey ? `${primaryKey.key_prefix}••••••••` : "$ORBIT_API_KEY");

  const resolvedApiBase = useMemo(
    () => resolveGatewayBaseUrl(apiBaseUrl),
    [apiBaseUrl],
  );
  const resolvedMcp = (mcpUrl || "").replace(/\/+$/, "") || "/api/mcp";

  const liveProviderCount = providerKeys.filter(
    (k) => k.enabled && k.last_health_status !== "invalid_key",
  ).length;
  const invalidProviderCount = providerKeys.filter(
    (k) => k.last_health_status === "invalid_key",
  ).length;
  const todaySpend = projects.reduce((sum, p) => sum + (p.daily_spent_nano_usd ?? 0), 0);

  const activationChecks = [
    {
      id: "provider",
      label: "Live provider key",
      done: liveProviderCount > 0,
      action: () => onNavigate("provider-keys"),
    },
    {
      id: "project",
      label: "Project created",
      done: projects.length > 0,
      action: () => onNavigate("projects"),
    },
    {
      id: "api-key",
      label: "Active orb_proj_ key",
      done: apiKeys.length > 0,
      action: () =>
        activeProject
          ? onOpenProject(activeProject.project_id, "keys")
          : onNavigate("api-keys"),
    },
    {
      id: "guardrails",
      label: "Guardrails configured",
      done: Boolean(guardrailsLabel),
      action: () => onNavigate("guardrails"),
    },
    {
      id: "test-check",
      label: "Diagnostic check passed",
      done: sessionChecks.some((c) => c.result.ok) || Boolean(testResult?.ok),
      action: () => {
        testSectionRef.current?.scrollIntoView({ behavior: "smooth", block: "center" });
      },
    },
  ];
  const completedCount = activationChecks.filter((c) => c.done).length;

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
    setCopyError(null);
    if (!navigator.clipboard?.writeText) {
      setCopyError("Clipboard unavailable — select and copy the snippet manually.");
      return;
    }
    try {
      await navigator.clipboard.writeText(snippet);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      setCopyError("Could not access clipboard. Select the code and press Ctrl/Cmd+C.");
    }
  };

  const handleCopyEndpoint = async () => {
    if (!navigator.clipboard?.writeText) return;
    try {
      await navigator.clipboard.writeText(`${resolvedApiBase}/chat/completions`);
      setCopiedEndpoint(true);
      window.setTimeout(() => setCopiedEndpoint(false), 1500);
    } catch {
      // silent
    }
  };

  const handleCopyRawJson = async () => {
    if (!testResult?.raw || !navigator.clipboard?.writeText) return;
    try {
      await navigator.clipboard.writeText(JSON.stringify(testResult.raw, null, 2));
      setCopiedJson(true);
      window.setTimeout(() => setCopiedJson(false), 1500);
    } catch {
      // silent
    }
  };

  const handleRunTest = async () => {
    if (!activeProject || running) return;
    const seq = ++requestSeqRef.current;
    setRunning(true);
    setShowRaw(false);
    try {
      const res: TestCallResult = onRunTestCall
        ? await onRunTestCall({
            projectId: activeProject.project_id,
            prompt: "health_and_credits_check",
          })
        : {
            ok: false,
            status: 501,
            latency_ms: 0,
            error_code: "TEST_RUNNER_UNAVAILABLE",
            summary: "Live diagnostic runner is not wired in this environment.",
          };
      if (seq !== requestSeqRef.current) return;
      setTestResult(res);
      setSessionChecks((prev) => [{ seq, result: res }, ...prev].slice(0, 3));
    } catch (err) {
      if (seq !== requestSeqRef.current) return;
      const errRes: TestCallResult = {
        ok: false,
        status: 500,
        latency_ms: 0,
        error_code: "REQUEST_FAILED",
        summary: err instanceof Error ? err.message : "Diagnostic check failed",
      };
      setTestResult(errRes);
      setSessionChecks((prev) => [{ seq, result: errRes }, ...prev].slice(0, 3));
    } finally {
      if (seq === requestSeqRef.current) {
        setRunning(false);
      }
    }
  };

  const handleSnippetTabKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const idx = SNIPPET_TABS.findIndex((t) => t.id === tab);
    if (e.key === "ArrowRight") {
      e.preventDefault();
      setTab(SNIPPET_TABS[(idx + 1) % SNIPPET_TABS.length].id);
    } else if (e.key === "ArrowLeft") {
      e.preventDefault();
      setTab(SNIPPET_TABS[(idx - 1 + SNIPPET_TABS.length) % SNIPPET_TABS.length].id);
    } else if (e.key === "Home") {
      e.preventDefault();
      setTab(SNIPPET_TABS[0].id);
    } else if (e.key === "End") {
      e.preventDefault();
      setTab(SNIPPET_TABS[SNIPPET_TABS.length - 1].id);
    }
  };

  if (loading && !summary) {
    return (
      <div style={{ display: "grid", gap: 20 }} aria-busy="true">
        <span className="sr-only">Loading Console workspace…</span>
        <div className="dash-skel" style={{ height: 56 }} />
        <div className="dash-kpi-grid">
          {[1, 2, 3, 4].map((i) => (
            <div key={i} className="dash-skel" style={{ height: 112 }} />
          ))}
        </div>
        <div className="cmd-two-col">
          <div className="dash-skel" style={{ height: 280 }} />
          <div className="dash-skel" style={{ height: 280 }} />
        </div>
      </div>
    );
  }

  const errorMeta =
    testResult && !testResult.ok
      ? explainTestError(testResult.error_code, testResult.status)
      : null;

  return (
    <div style={{ display: "grid", gap: 20 }}>
      {/* Clean Editorial Header */}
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
          <h1
            style={{
              margin: 0,
              fontFamily: "var(--font-serif)",
              fontSize: "clamp(1.75rem, 2.8vw, 2.15rem)",
              fontWeight: 600,
              letterSpacing: "-0.02em",
              lineHeight: 1.1,
              color: "var(--ink-primary)",
            }}
          >
            Console
          </h1>
          <p style={{ margin: "6px 0 0", fontSize: 13.5, color: "var(--ink-secondary)" }}>
            Verify kernel readiness live, check workspace status, and copy project-scoped connect snippets.
          </p>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
          {projects.length > 0 && (
            <select
              aria-label="Active project"
              className="input"
              value={activeProject?.project_id ?? ""}
              onChange={(e) => {
                setSelectedProjId(e.target.value);
                setTestResult(null);
              }}
              style={{ minHeight: 34, width: 208, fontSize: 12.5, padding: "0 10px" }}
            >
              {projects.map((p) => (
                <option key={p.project_id} value={p.project_id}>
                  {p.name}
                </option>
              ))}
            </select>
          )}
          <button
            type="button"
            className="btn"
            disabled={!activeProject}
            style={{ minHeight: 34, fontSize: 12.5, padding: "0 12px" }}
            onClick={() => activeProject && onOpenProject(activeProject.project_id, "keys")}
          >
            Open project
          </button>
        </div>
      </div>

      {/* Smart Workspace Activation Strip */}
      {!activationDismissed &&
        (completedCount === activationChecks.length ? (
          <div
            style={{
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              flexWrap: "wrap",
              gap: 10,
              padding: "10px 14px",
              borderRadius: 10,
              border: "1px solid var(--status-ok-border, rgba(16, 185, 129, 0.3))",
              background: "var(--status-ok-bg, rgba(16, 185, 129, 0.08))",
              fontSize: 12.5,
              color: "var(--ink-primary)",
            }}
          >
            <span style={{ display: "inline-flex", alignItems: "center", gap: 7 }}>
              <CheckCircle2 size={14} color="var(--status-ok)" aria-hidden="true" />
              <span>Workspace activation complete · {completedCount}/{activationChecks.length} checks verified</span>
            </span>
            <div style={{ display: "inline-flex", alignItems: "center", gap: 12 }}>
              <button
                type="button"
                className="proj-inline-link"
                style={{ fontSize: 12 }}
                onClick={() => onNavigate("mcp")}
              >
                Open MCP studio
              </button>
              <button
                type="button"
                aria-label="Dismiss activation banner"
                onClick={() => setActivationDismissed(true)}
                style={{
                  background: "transparent",
                  border: 0,
                  color: "var(--ink-muted)",
                  fontSize: 12,
                  cursor: "pointer",
                  padding: 0,
                }}
              >
                Dismiss
              </button>
            </div>
          </div>
        ) : (
          <div
            className="acct-card"
            style={{
              padding: "12px 16px",
              display: "flex",
              flexWrap: "wrap",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 10,
            }}
          >
            <div style={{ fontSize: 12.5, fontWeight: 600, color: "var(--ink-primary)" }}>
              Workspace activation · <span className="mono">{completedCount}/{activationChecks.length}</span>
            </div>
            <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
              {activationChecks.map((c) => (
                <button
                  key={c.id}
                  type="button"
                  onClick={c.action}
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 5,
                    padding: "4px 9px",
                    borderRadius: 999,
                    border: c.done
                      ? "1px solid var(--status-ok-border, rgba(16, 185, 129, 0.3))"
                      : "1px solid var(--border-hairline)",
                    background: c.done
                      ? "var(--status-ok-bg, rgba(16, 185, 129, 0.1))"
                      : "var(--bg-inset)",
                    color: c.done ? "var(--status-ok)" : "var(--ink-secondary)",
                    fontSize: 11.5,
                    cursor: "pointer",
                  }}
                >
                  {c.done && <Check size={11} aria-hidden="true" />}
                  {c.label}
                </button>
              ))}
            </div>
          </div>
        ))}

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
            ) : providerKeys.length === 0 ? (
              <span style={{ color: "var(--status-warn)" }}>Add BYOK key</span>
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
            {activeKeyCountForScope} active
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
          <div className="cmd-readiness-val" style={{ fontSize: "1.02rem" }}>
            {guardrailsLabel}
          </div>
          <div className="cmd-readiness-sub">
            {guardrailsCapLabel} · Edit
          </div>
        </button>
      </div>

      {projects.length === 0 ? (
        <section
          className="acct-card"
          style={{ padding: "36px 28px", display: "grid", gap: 12, justifyItems: "start" }}
        >
          <h2 style={{ margin: 0, fontSize: 16, fontWeight: 600, color: "var(--ink-primary)" }}>
            Create your first project to get started
          </h2>
          <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-secondary)", maxWidth: "54ch" }}>
            Create your first project to unlock scoped <code>orb_proj_...</code> API keys, connect snippets, and live kernel diagnostics.
          </p>
          <div style={{ display: "flex", gap: 10, flexWrap: "wrap" }}>
            <button type="button" className="btn btn-primary" onClick={() => onNavigate("projects")}>
              Create project
            </button>
            <button type="button" className="btn" onClick={() => onNavigate("provider-keys")}>
              Configure Provider keys
            </button>
          </div>
        </section>
      ) : (
        <div className="cmd-two-col">
          {/* Left: Live Kernel & Credits Diagnostic Runner (honest backing for /api/cloud/test-call) */}
          <section
            ref={testSectionRef}
            className="acct-card"
            style={{
              padding: "20px 22px",
              display: "grid",
              gap: 14,
              alignContent: "start",
              minWidth: 0,
            }}
          >
            <div>
              <h2 style={{ margin: 0, fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
                Live kernel diagnostic check
              </h2>
              <p style={{ margin: "4px 0 0", fontSize: 12.5, color: "var(--ink-secondary)", lineHeight: 1.5 }}>
                Runs <code>POST /api/cloud/test-call</code> to verify live kernel health (<code>/v1/health</code>) and tenant credit ledger reachability (<code>/v1/tenant/credits</code>). To test full LLM prompts, use the Quick connect snippets on the right.
              </p>
            </div>

            {/* Compact Read-Only Target Strip */}
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                padding: "8px 10px",
                borderRadius: 8,
                background: "var(--bg-inset)",
                border: "1px solid var(--border-hairline)",
                minWidth: 0,
              }}
            >
              <code
                className="mono"
                style={{
                  fontSize: 11.5,
                  color: "var(--ink-primary)",
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                }}
              >
                POST {resolvedApiBase}/chat/completions
              </code>
              <button
                type="button"
                className="btn"
                style={{ minHeight: 26, minWidth: 64, fontSize: 11, padding: "0 8px", flexShrink: 0 }}
                onClick={() => void handleCopyEndpoint()}
              >
                {copiedEndpoint ? "Copied" : "Copy"}
              </button>
            </div>

            {/* Honest Pre-Flight Readiness Hint */}
            {liveProviderCount === 0 && (
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  flexWrap: "wrap",
                  gap: 8,
                  padding: "9px 12px",
                  borderRadius: 8,
                  background: "var(--status-warn-bg, rgba(245, 158, 11, 0.1))",
                  border: "1px solid var(--status-warn-border, rgba(245, 158, 11, 0.35))",
                  fontSize: 12,
                  color: "var(--status-warn)",
                }}
              >
                <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                  <ShieldAlert size={14} aria-hidden="true" />
                  No live provider key detected — LLM calls may fail with PROVIDER_KEY_MISSING.
                </span>
                <button
                  type="button"
                  className="proj-inline-link"
                  style={{ fontSize: 11.5, color: "var(--ink-primary)" }}
                  onClick={() => onNavigate("provider-keys")}
                >
                  Open Provider keys
                </button>
              </div>
            )}

            <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
              <button
                type="button"
                className="btn btn-primary"
                disabled={running}
                onClick={() => void handleRunTest()}
                style={{
                  minWidth: 196,
                  minHeight: 36,
                  fontSize: 13,
                  justifyContent: "center",
                }}
              >
                {running ? (
                  <RefreshCw size={13} aria-hidden="true" />
                ) : (
                  <Play size={13} aria-hidden="true" />
                )}
                <span>
                  {running
                    ? `Checking… ${elapsedMs > 0 ? `${elapsedMs}ms` : ""}`
                    : "Run diagnostic check"}
                </span>
              </button>
              <span className="mono" style={{ fontSize: 11.5, color: "var(--ink-muted)" }}>
                {activeProject?.name} · {guardrailsLabel}
              </span>
            </div>

            {/* Diagnostic Result */}
            {!testResult ? (
              <div
                style={{
                  padding: "14px 16px",
                  borderRadius: 9,
                  background: "var(--bg-inset)",
                  border: "1px solid var(--border-hairline)",
                  fontSize: 12.5,
                  color: "var(--ink-muted)",
                  lineHeight: 1.5,
                }}
              >
                Run a diagnostic check to verify kernel health, credit ledger connectivity, and round-trip latency end-to-end.
              </div>
            ) : (
              <div
                style={{
                  padding: "12px 14px",
                  borderRadius: 9,
                  background: "var(--bg-inset)",
                  border: testResult.ok
                    ? "1px solid var(--status-ok-border, rgba(16, 185, 129, 0.32))"
                    : "1px solid var(--status-danger-border, rgba(239, 68, 68, 0.35))",
                  display: "grid",
                  gap: 10,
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
                      ? `Passed · HTTP ${testResult.status}`
                      : `${testResult.error_code || "Failed"} · HTTP ${testResult.status}`}
                  </span>
                  <span className="mono" style={{ fontSize: 11.5, color: "var(--ink-muted)", fontVariantNumeric: "tabular-nums" }}>
                    Latency: {testResult.latency_ms}ms
                    {testResult.provider ? ` · ${testResult.provider}` : ""}
                    {testResult.model ? ` · ${testResult.model}` : ""}
                  </span>
                </div>

                {testResult.summary && (
                  <div style={{ fontSize: 13, color: "var(--ink-secondary)", lineHeight: 1.5 }}>
                    {testResult.summary}
                  </div>
                )}

                {errorMeta && (
                  <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
                    <span style={{ fontSize: 12, color: "var(--ink-muted)" }}>
                      {errorMeta.explanation}
                    </span>
                    <button
                      type="button"
                      className="btn"
                      style={{ minHeight: 28, fontSize: 11.5, padding: "0 10px" }}
                      onClick={() => void handleRunTest()}
                    >
                      Retry check
                    </button>
                    {errorMeta.actionLabel && errorMeta.actionTarget && (
                      <button
                        type="button"
                        className="proj-inline-link"
                        style={{ fontSize: 12 }}
                        onClick={() => onNavigate(errorMeta.actionTarget!)}
                      >
                        {errorMeta.actionLabel}
                      </button>
                    )}
                  </div>
                )}

                {testResult.raw !== undefined && (
                  <details
                    open={showRaw}
                    onToggle={(e) => setShowRaw((e.currentTarget as HTMLDetailsElement).open)}
                  >
                    <summary
                      className="mono"
                      style={{ fontSize: 11.5, color: "var(--ink-secondary)", cursor: "pointer" }}
                    >
                      Inspect raw JSON
                    </summary>
                    <div style={{ position: "relative", marginTop: 8 }}>
                      <button
                        type="button"
                        className="btn"
                        style={{ position: "absolute", top: 6, right: 6, minHeight: 24, fontSize: 11, padding: "0 8px" }}
                        onClick={() => void handleCopyRawJson()}
                      >
                        {copiedJson ? "Copied" : "Copy JSON"}
                      </button>
                      <pre
                        className="mono"
                        style={{
                          margin: 0,
                          padding: "10px 12px",
                          borderRadius: 6,
                          background: "var(--bg-code)",
                          border: "1px solid var(--bg-code-border)",
                          color: "var(--bg-code-ink)",
                          fontSize: 11.5,
                          overflowX: "auto",
                        }}
                      >
                        {JSON.stringify(testResult.raw, null, 2)}
                      </pre>
                    </div>
                  </details>
                )}
              </div>
            )}

            {/* Lightweight Session Check History (last 3 checks) */}
            {sessionChecks.length > 0 && (
              <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                <span className="mono" style={{ fontSize: 11, color: "var(--ink-muted)" }}>
                  Recent:
                </span>
                {sessionChecks.map((c) => (
                  <button
                    key={c.seq}
                    type="button"
                    className="mono"
                    onClick={() => setTestResult(c.result)}
                    style={{
                      padding: "2px 8px",
                      borderRadius: 999,
                      border: `1px solid ${c.result.ok ? "var(--status-ok-border, rgba(16, 185, 129, 0.35))" : "var(--status-danger-border, rgba(239, 68, 68, 0.35))"}`,
                      background: c.result.ok ? "var(--status-ok-bg, rgba(16, 185, 129, 0.1))" : "var(--status-danger-bg, rgba(239, 68, 68, 0.1))",
                      color: c.result.ok ? "var(--status-ok)" : "var(--status-danger)",
                      fontSize: 11,
                      cursor: "pointer",
                      fontVariantNumeric: "tabular-nums",
                    }}
                  >
                    #{c.seq} · {c.result.status} · {c.result.latency_ms}ms
                  </button>
                ))}
              </div>
            )}
          </section>

          {/* Right: Quick Connect Studio */}
          <section
            className="acct-card"
            style={{
              padding: "20px 22px",
              display: "grid",
              gap: 12,
              alignContent: "start",
              minWidth: 0,
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <div style={{ display: "inline-flex", alignItems: "center", gap: 7, fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
                <Terminal size={15} color="var(--accent-brand)" aria-hidden="true" />
                Quick connect
              </div>
              <div className="dash-seg-group" role="radiogroup" aria-label="Provider key mode">
                <button
                  type="button"
                  role="radio"
                  aria-checked={keyMode === "vault"}
                  className={`dash-seg-btn ${keyMode === "vault" ? "is-active" : ""}`}
                  onClick={() => setKeyMode("vault")}
                >
                  Website Vault
                </button>
                <button
                  type="button"
                  role="radio"
                  aria-checked={keyMode === "ephemeral"}
                  className={`dash-seg-btn ${keyMode === "ephemeral" ? "is-active" : ""}`}
                  onClick={() => setKeyMode("ephemeral")}
                >
                  Local .env
                </button>
              </div>
            </div>

            <p style={{ margin: 0, fontSize: 12, color: "var(--ink-muted)" }}>
              {keyMode === "vault"
                ? "Website Vault: ORBIT injects your encrypted BYOK keys server-side."
                : "Local .env Pass-Through: pass your provider key per request via headers — zero server storage."}
            </p>

            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <div
                role="tablist"
                aria-label="Connect snippet format"
                onKeyDown={handleSnippetTabKeyDown}
                style={{ display: "flex", gap: 4, overflowX: "auto", paddingBottom: 2, maxWidth: "100%" }}
              >
                {SNIPPET_TABS.map(({ id, label }) => (
                  <button
                    key={id}
                    type="button"
                    role="tab"
                    aria-selected={tab === id}
                    className={`dash-seg-btn ${tab === id ? "is-active" : ""}`}
                    style={{
                      fontSize: 11.5,
                      padding: "4px 9px",
                      border: "1px solid var(--border-hairline)",
                      borderRadius: 6,
                      whiteSpace: "nowrap",
                    }}
                    onClick={() => setTab(id)}
                  >
                    {label}
                  </button>
                ))}
              </div>
              <button
                type="button"
                className="btn"
                style={{ minHeight: 30, minWidth: 104, fontSize: 12, padding: "0 10px", justifyContent: "center" }}
                onClick={() => void handleCopy()}
              >
                {copied ? <Check size={12} /> : <Copy size={12} />}
                <span aria-live="polite">{copied ? "Copied" : "Copy snippet"}</span>
              </button>
            </div>

            {copyError && (
              <div role="alert" style={{ fontSize: 11.5, color: "var(--status-danger)" }}>
                {copyError}
              </div>
            )}

            <pre
              className="mono"
              style={{
                margin: 0,
                padding: 12,
                borderRadius: 8,
                background: "var(--bg-code)",
                border: "1px solid var(--bg-code-border)",
                color: "var(--bg-code-ink)",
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
                Manage project keys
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
