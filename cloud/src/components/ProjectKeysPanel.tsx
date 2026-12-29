import React, { useEffect, useRef, useState } from "react";
import { Activity, AlertCircle, Check, Code2, Copy, KeyRound, Plus, RefreshCw, Sparkles, Terminal, Trash2 } from "lucide-react";
import type { ConsoleProject, NamedOrbitApiKey } from "../lib/consoleApi";
import { parseProjectRoutingConfig } from "../lib/consoleApi";
import { ActionMenu } from "./ActionMenu";

export type QuickConnectMode = "code" | "prompt" | "mcp";

export interface ProjectConnectionTestResult {
  ok: boolean;
  latency_ms?: number;
  summary: string;
}

export interface ProjectKeysPanelProps {
  project: ConsoleProject;
  keys: NamedOrbitApiKey[];
  apiBaseUrl: string;
  mcpUrl: string;
  busy?: boolean;
  onGenerateKey: (projectId: string, name: string) => Promise<void | { plaintext_key?: string }>;
  onRevealKey: (keyId: string) => Promise<string>;
  onRevokeKey: (keyId: string) => Promise<void>;
  onRotateKey: (keyId: string) => Promise<void>;
  onTestConnection?: () => Promise<ProjectConnectionTestResult>;
  onNotify?: (title: string, variant?: "success" | "error") => void;
}

function formatMasked(k: NamedOrbitApiKey): string {
  return k.masked_key || `${k.key_prefix}••••••••`;
}

export function resolveGatewayBaseUrl(rawBaseUrl?: string): string {
  const cleaned = (rawBaseUrl ?? "").trim().replace(/\/+$/, "");
  const isBareLocal =
    !cleaned || /^https?:\/\/(127\.0\.0\.1|localhost)(:\d+)?$/i.test(cleaned);
  if (isBareLocal) {
    if (typeof window !== "undefined" && window.location?.origin) {
      return `${window.location.origin}/v1`;
    }
    return "https://api.orbitkernel.dev/v1";
  }
  if (/\/v1$/i.test(cleaned)) {
    return cleaned;
  }
  return `${cleaned}/v1`;
}

export const ProjectKeysPanel: React.FC<ProjectKeysPanelProps> = ({
  project,
  keys,
  apiBaseUrl,
  mcpUrl,
  busy = false,
  onGenerateKey,
  onRevealKey,
  onRevokeKey,
  onRotateKey,
  onTestConnection,
  onNotify,
}) => {
  const activeKeys = keys.filter((k) => !k.revoked_at);
  const revokedKeys = keys.filter((k) => Boolean(k.revoked_at));
  const [showRevoked, setShowRevoked] = useState(false);
  const [selectedKeyId, setSelectedKeyId] = useState<string>(activeKeys[0]?.key_id ?? "");
  const [newKeyName, setNewKeyName] = useState("");
  const [showNewForm, setShowNewForm] = useState(false);
  const [mode, setMode] = useState<QuickConnectMode>("code");
  const [codeLang, setCodeLang] = useState<"python" | "typescript" | "curl">("python");
  const [providerKeyMode, setProviderKeyMode] = useState<"vault" | "ephemeral">("vault");
  const [useEnvVar, setUseEnvVar] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [testingConn, setTestingConn] = useState(false);
  const [testResult, setTestResult] = useState<ProjectConnectionTestResult | null>(null);
  const autoGenAttemptedRef = useRef<string | null>(null);

  const resolvedApiBaseUrl = resolveGatewayBaseUrl(apiBaseUrl);

  // Auto-generate one default project-locked key the first time an existing empty project is opened.
  useEffect(() => {
    if (activeKeys.length > 0 || busy || submitting) return;
    if (autoGenAttemptedRef.current === project.project_id) return;
    autoGenAttemptedRef.current = project.project_id;
    setSubmitting(true);
    setActionError(null);
    void onGenerateKey(project.project_id, `${project.slug}-default`)
      .catch((err) => {
        const msg =
          err instanceof Error ? err.message : "Failed to auto-generate default project API key";
        setActionError(msg);
      })
      .finally(() => setSubmitting(false));
  }, [activeKeys.length, busy, onGenerateKey, project.project_id, project.slug, submitting]);

  // Keep selectedKeyId aligned when the first key is minted or rotated.
  useEffect(() => {
    if (activeKeys.length > 0 && !activeKeys.some((k) => k.key_id === selectedKeyId)) {
      setSelectedKeyId(activeKeys[0].key_id);
    }
  }, [activeKeys, selectedKeyId]);

  const selectedKey =
    activeKeys.find((k) => k.key_id === selectedKeyId) ?? activeKeys[0] ?? null;

  const routingCfg = parseProjectRoutingConfig(project.routing_config_json);
  const configuredRoles = Object.keys(routingCfg.role_routes);
  const displayKeyToken = useEnvVar
    ? "$ORBIT_API_KEY"
    : selectedKey
      ? formatMasked(selectedKey)
      : "$ORBIT_API_KEY";

  const buildSnippet = (keyToken: string): string => {
    const base = resolvedApiBaseUrl;
    const modelName = project.default_model || "gpt-6.2-sol";
    if (mode === "code") {
      if (providerKeyMode === "ephemeral") {
        if (codeLang === "typescript") {
          return `import OpenAI from "openai";\n\nconst client = new OpenAI({\n  baseURL: "${base}",\n  apiKey: "${keyToken}",\n  defaultHeaders: {\n    "X-Orbit-Provider-Key": process.env.OPENAI_API_KEY ?? "",\n    "X-Orbit-Provider": "openai",\n    // For multi-provider failover with model: "auto", replace BOTH headers above with:\n    // "X-Orbit-Provider-Keys": JSON.stringify({ openai: process.env.OPENAI_API_KEY, openrouter: process.env.OPENROUTER_API_KEY }),\n  },\n});`;
        }
        if (codeLang === "curl") {
          return `curl -X POST "${base}/chat/completions" \\\n  -H "Authorization: Bearer ${keyToken}" \\\n  -H "X-Orbit-Provider-Key: $OPENAI_API_KEY" \\\n  -H "X-Orbit-Provider: openai" \\\n  -H "Content-Type: application/json" \\\n  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"Hello"}]}'`;
        }
        return `import os\nfrom openai import OpenAI\n\nclient = OpenAI(\n    base_url="${base}",\n    api_key="${keyToken}",\n    default_headers={\n        "X-Orbit-Provider-Key": os.environ["OPENAI_API_KEY"],\n        "X-Orbit-Provider": "openai",\n        # For multi-provider failover with model: "auto", replace BOTH headers above with:\n        # "X-Orbit-Provider-Keys": '{"openai":"' + os.environ["OPENAI_API_KEY"] + '","openrouter":"' + os.environ["OPENROUTER_API_KEY"] + '"}',\n    },\n)`;
      }
      if (codeLang === "typescript") {
        return `import OpenAI from "openai";\n\nconst client = new OpenAI({\n  baseURL: "${base}",\n  apiKey: "${keyToken}",\n});`;
      }
      if (codeLang === "curl") {
        return `curl -X POST "${base}/chat/completions" \\\n  -H "Authorization: Bearer ${keyToken}" \\\n  -H "Content-Type: application/json" \\\n  -d '{"model":"${modelName}","messages":[{"role":"user","content":"Hello"}]}'`;
      }
      return `from openai import OpenAI\n\nclient = OpenAI(\n    base_url="${base}",\n    api_key="${keyToken}",\n)`;
    }
    if (mode === "prompt") {
      const rolesLine =
        configuredRoles.length > 0
          ? `\n- Configured roles (X-Orbit-Role): ${configuredRoles.join(", ")}`
          : "";
      const ephLine =
        providerKeyMode === "ephemeral"
          ? `\n- Ephemeral Provider Key Mode (Zero Storage): pass X-Orbit-Provider-Key from local .env (e.g. os.environ["OPENAI_API_KEY"]) and X-Orbit-Provider per request so keys stay strictly in RAM.`
          : "";
      return `Connect this project to ORBIT Cloud project '${project.slug}':\n- Base URL: ${base}\n- API Key: ${keyToken} (project-locked — no X-Orbit-Project header required)${rolesLine}${ephLine}\n- Use OpenAI-compatible SDK pointing at base_url above; never commit raw keys to Git.`;
    }
    return `# Claude Code CLI\nclaude mcp add --transport http orbit ${mcpUrl} --header "Authorization: Bearer ${keyToken}"\n\n// .cursor/mcp.json\n${JSON.stringify(
      {
        mcpServers: {
          orbit: {
            url: mcpUrl,
            headers: { Authorization: `Bearer ${keyToken}` },
          },
        },
      },
      null,
      2,
    )}`;
  };

  const copyRawKey = async (k: NamedOrbitApiKey) => {
    if (!k.retrievable) return;
    try {
      const secret = await onRevealKey(k.key_id);
      await navigator.clipboard.writeText(secret);
      setCopiedId(`key:${k.key_id}`);
      onNotify?.("Full key copied", "success");
      window.setTimeout(() => setCopiedId(null), 1600);
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to copy key", "error");
    }
  };

  const copySnippet = async () => {
    try {
      let token = "$ORBIT_API_KEY";
      let copiedRealKey = false;
      if (!useEnvVar) {
        if (!selectedKey) {
          // Auto-create a project-locked key on demand and embed its real secret directly in clipboard.
          setSubmitting(true);
          try {
            const created = await onGenerateKey(project.project_id, `${project.slug}-default`);
            if (created && typeof created === "object" && created.plaintext_key) {
              token = created.plaintext_key;
              copiedRealKey = true;
            }
          } finally {
            setSubmitting(false);
          }
          if (!copiedRealKey) {
            await navigator.clipboard.writeText(buildSnippet(token));
            setCopiedId(`snippet:${mode}`);
            onNotify?.(
              "Generated key — click Copy again once it appears in the list to include the full key",
              "error",
            );
            window.setTimeout(() => setCopiedId(null), 1600);
            return;
          }
        } else if (!selectedKey.retrievable) {
          await navigator.clipboard.writeText(buildSnippet(token));
          setCopiedId(`snippet:${mode}`);
          onNotify?.(
            "Legacy key cannot be decrypted — click Revoke & Generate New (copied with $ORBIT_API_KEY placeholder)",
            "error",
          );
          window.setTimeout(() => setCopiedId(null), 1600);
          return;
        } else {
          token = await onRevealKey(selectedKey.key_id);
          copiedRealKey = Boolean(token && token !== "$ORBIT_API_KEY");
        }
      }
      await navigator.clipboard.writeText(buildSnippet(token));
      setCopiedId(`snippet:${mode}`);
      onNotify?.(
        copiedRealKey ? "Snippet copied with full key" : "Snippet copied with $ORBIT_API_KEY",
        copiedRealKey || useEnvVar ? "success" : "error",
      );
      window.setTimeout(() => setCopiedId(null), 1600);
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to copy snippet", "error");
    }
  };

  return (
    <div
      data-testid="project-keys-panel"
      style={{
        display: "flex",
        flexDirection: "column",
        gap: "0.9rem",
        padding: "0.9rem",
        background: "var(--bg-inset)",
        borderRadius: "8px",
        border: "1px solid var(--border-hairline)",
      }}
    >
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
        <div style={{ display: "flex", alignItems: "center", gap: "0.45rem" }}>
          <KeyRound size={15} color="var(--accent-brand)" />
          <strong style={{ fontSize: "0.86rem", color: "var(--ink-primary)" }}>
            Project Keys · {project.name} ({activeKeys.length})
          </strong>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: "0.45rem", flexWrap: "wrap" }}>
          {onTestConnection && (
            <button
              type="button"
              className="btn"
              disabled={testingConn || busy}
              style={{ minHeight: 30, fontSize: "0.74rem", padding: "0 0.6rem" }}
              onClick={async () => {
                setTestingConn(true);
                setTestResult(null);
                try {
                  const res = await onTestConnection();
                  setTestResult(res);
                  onNotify?.(res.summary, res.ok ? "success" : "error");
                } catch (err) {
                  const msg = err instanceof Error ? err.message : "Connection test failed";
                  setTestResult({ ok: false, summary: msg });
                  onNotify?.(msg, "error");
                } finally {
                  setTestingConn(false);
                }
              }}
            >
              <Activity size={12} /> {testingConn ? "Testing…" : "Test project connection"}
            </button>
          )}
          <button
            type="button"
            className="btn"
            style={{ minHeight: 30, fontSize: "0.74rem", padding: "0 0.6rem" }}
            onClick={() => {
              setActionError(null);
              setShowNewForm((v) => !v);
            }}
          >
            <Plus size={12} /> Generate New Key
          </button>
        </div>
      </div>

      {testResult && (
        <div
          role="status"
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "0.5rem",
            padding: "0.5rem 0.75rem",
            borderRadius: "6px",
            background: testResult.ok
              ? "var(--status-ok-bg, rgba(16, 185, 129, 0.12))"
              : "var(--status-danger-bg, rgba(248, 113, 113, 0.12))",
            border: `1px solid ${testResult.ok ? "rgba(16, 185, 129, 0.35)" : "var(--status-danger-border, rgba(248, 113, 113, 0.4))"}`,
            color: testResult.ok ? "var(--status-ok)" : "var(--status-danger)",
            fontSize: "0.75rem",
          }}
        >
          <span>{testResult.summary}</span>
          {testResult.latency_ms != null && (
            <span className="mono">{testResult.latency_ms}ms</span>
          )}
        </div>
      )}

      {actionError && (
        <div
          role="alert"
          data-testid="project-keys-error"
          style={{
            display: "flex",
            alignItems: "center",
            gap: "0.45rem",
            padding: "0.55rem 0.75rem",
            borderRadius: "6px",
            background: "rgba(248, 113, 113, 0.12)",
            border: "1px solid rgba(248, 113, 113, 0.4)",
            color: "var(--status-danger)",
            fontSize: "0.76rem",
          }}
        >
          <AlertCircle size={14} style={{ flexShrink: 0 }} />
          <span>{actionError}</span>
        </div>
      )}

      {showNewForm && (
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            setActionError(null);
            setSubmitting(true);
            const clean = newKeyName.trim() || `${project.slug}-key-${activeKeys.length + 1}`;
            try {
              await onGenerateKey(project.project_id, clean);
              setNewKeyName("");
              setShowNewForm(false);
            } catch (err) {
              const msg = err instanceof Error ? err.message : "Failed to create project API key";
              setActionError(msg);
              onNotify?.(msg, "error");
            } finally {
              setSubmitting(false);
            }
          }}
          style={{ display: "flex", gap: "0.5rem", flexWrap: "wrap", alignItems: "center" }}
        >
          <input
            type="text"
            className="input"
            aria-label="New project API key label"
            autoComplete="off"
            autoFocus
            placeholder="Key label (e.g. Dev Laptop, Prod API)"
            value={newKeyName}
            onChange={(e) => setNewKeyName(e.target.value)}
            style={{ minHeight: 32, flex: 1, minWidth: 160, fontSize: "0.78rem" }}
          />
          <button type="submit" className="btn btn-primary" style={{ minHeight: 32, fontSize: "0.76rem" }} disabled={busy || submitting}>
            {submitting ? "Creating..." : "Create"}
          </button>
          <button
            type="button"
            className="btn"
            style={{ minHeight: 32, fontSize: "0.76rem" }}
            disabled={submitting}
            onClick={() => {
              setShowNewForm(false);
              setActionError(null);
            }}
          >
            Cancel
          </button>
        </form>
      )}

      {activeKeys.length === 0 ? (
        <div style={{ fontSize: "0.78rem", color: "var(--ink-muted)" }}>
          No active keys locked to this project yet. Click <strong>+ Generate New Key</strong> above.
        </div>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: "0.45rem" }}>
          {activeKeys.map((k) => {
            const isSelected = selectedKey?.key_id === k.key_id;
            const retrievable = Boolean(k.retrievable);
            return (
              <div
                key={k.key_id}
                onClick={() => setSelectedKeyId(k.key_id)}
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                  flexWrap: "wrap",
                  gap: "0.5rem",
                  padding: "0.55rem 0.7rem",
                  borderRadius: "6px",
                  background: isSelected ? "rgba(229, 169, 92, 0.08)" : "var(--bg-surface)",
                  border: isSelected
                    ? "1px solid rgba(229, 169, 92, 0.4)"
                    : "1px solid var(--border-hairline)",
                  cursor: "pointer",
                }}
              >
                <div style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: "0.45rem", flexWrap: "wrap" }}>
                    <span style={{ fontSize: "0.8rem", fontWeight: 600, color: "var(--ink-primary)" }}>{k.name}</span>
                    <code className="mono" style={{ fontSize: "0.74rem", color: "var(--accent-brand)" }}>
                      {formatMasked(k)}
                    </code>
                  </div>
                  <div className="mono" style={{ fontSize: "0.68rem", color: "var(--ink-muted)" }}>
                    created {k.created_at.slice(0, 10)}
                    {k.last_used_at ? ` · last used ${k.last_used_at.slice(0, 10)}` : " · never used"}
                  </div>
                </div>
                <div style={{ display: "flex", gap: "0.35rem", alignItems: "center" }} onClick={(e) => e.stopPropagation()}>
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 28, padding: "0 0.5rem", fontSize: "0.72rem" }}
                    disabled={busy || !retrievable}
                    title={retrievable ? "Copy full decrypted key to clipboard" : "Legacy key — click Rotate key"}
                    onClick={() => void copyRawKey(k)}
                  >
                    {copiedId === `key:${k.key_id}` ? <Check size={12} /> : <Copy size={12} />}
                    {copiedId === `key:${k.key_id}` ? "Copied" : "Copy key"}
                  </button>
                  <ActionMenu
                    ariaLabel={`Actions for ${k.name}`}
                    items={[
                      {
                        id: "rotate",
                        label: "Rotate key",
                        icon: <RefreshCw size={13} />,
                        disabled: busy || submitting,
                        onSelect: async () => {
                          setActionError(null);
                          setSubmitting(true);
                          try {
                            await onRotateKey(k.key_id);
                          } catch (err) {
                            const msg = err instanceof Error ? err.message : "Failed to rotate key";
                            setActionError(msg);
                            onNotify?.(msg, "error");
                          } finally {
                            setSubmitting(false);
                          }
                        },
                      },
                      {
                        id: "revoke",
                        label: "Revoke key",
                        icon: <Trash2 size={13} />,
                        danger: true,
                        dividerBefore: true,
                        disabled: busy || submitting,
                        onSelect: async () => {
                          setActionError(null);
                          setSubmitting(true);
                          try {
                            await onRevokeKey(k.key_id);
                          } catch (err) {
                            const msg = err instanceof Error ? err.message : "Failed to revoke key";
                            setActionError(msg);
                            onNotify?.(msg, "error");
                          } finally {
                            setSubmitting(false);
                          }
                        },
                      },
                    ]}
                  />
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Revoked keys hidden by default */}
      {revokedKeys.length > 0 && (
        <div style={{ display: "grid", gap: "0.4rem" }}>
          <button
            type="button"
            className="mono"
            aria-expanded={showRevoked}
            onClick={() => setShowRevoked((v) => !v)}
            style={{
              alignSelf: "flex-start",
              background: "transparent",
              border: 0,
              padding: 0,
              color: "var(--ink-muted)",
              fontSize: "0.72rem",
              cursor: "pointer",
              textDecoration: "underline",
              textUnderlineOffset: "3px",
            }}
          >
            {showRevoked
              ? `Hide revoked keys (${revokedKeys.length})`
              : `Show revoked keys (${revokedKeys.length})`}
          </button>
          {showRevoked && (
            <div style={{ display: "flex", flexDirection: "column", gap: "0.35rem", opacity: 0.68 }}>
              {revokedKeys.map((k) => (
                <div
                  key={k.key_id}
                  style={{
                    display: "flex",
                    justifyContent: "space-between",
                    alignItems: "center",
                    gap: "0.5rem",
                    padding: "0.45rem 0.65rem",
                    borderRadius: "6px",
                    background: "var(--bg-surface)",
                    border: "1px solid var(--border-hairline)",
                    fontSize: "0.74rem",
                  }}
                >
                  <div style={{ display: "flex", alignItems: "center", gap: "0.45rem", flexWrap: "wrap" }}>
                    <span style={{ color: "var(--ink-secondary)", fontWeight: 500 }}>{k.name}</span>
                    <code className="mono" style={{ fontSize: "0.7rem", color: "var(--ink-muted)" }}>
                      {formatMasked(k)}
                    </code>
                  </div>
                  <span
                    className="mono"
                    style={{
                      fontSize: "0.68rem",
                      padding: "0.08rem 0.42rem",
                      borderRadius: "999px",
                      background: "var(--status-danger-bg)",
                      border: "1px solid var(--status-danger-border)",
                      color: "var(--status-danger)",
                    }}
                  >
                    Revoked
                  </span>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {/* 3-Option Quick-Connect Picker */}
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          gap: "0.6rem",
          paddingTop: "0.6rem",
          borderTop: "1px solid var(--border-hairline)",
        }}
      >
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
          <div style={{ display: "flex", gap: "0.35rem", flexWrap: "wrap" }}>
            <button
              type="button"
              className="mono"
              onClick={() => setMode("code")}
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "0.3rem",
                padding: "0.3rem 0.65rem",
                fontSize: "0.73rem",
                borderRadius: "5px",
                border: mode === "code" ? "1px solid var(--accent-brand)" : "1px solid var(--border-hairline)",
                background: mode === "code" ? "rgba(229, 169, 92, 0.16)" : "var(--bg-surface)",
                color: mode === "code" ? "var(--ink-primary)" : "var(--ink-muted)",
                cursor: "pointer",
              }}
            >
              <Code2 size={12} /> Use This Code
            </button>
            <button
              type="button"
              className="mono"
              onClick={() => setMode("prompt")}
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "0.3rem",
                padding: "0.3rem 0.65rem",
                fontSize: "0.73rem",
                borderRadius: "5px",
                border: mode === "prompt" ? "1px solid var(--accent-brand)" : "1px solid var(--border-hairline)",
                background: mode === "prompt" ? "rgba(229, 169, 92, 0.16)" : "var(--bg-surface)",
                color: mode === "prompt" ? "var(--ink-primary)" : "var(--ink-muted)",
                cursor: "pointer",
              }}
            >
              <Sparkles size={12} /> Use This Prompt
            </button>
            <button
              type="button"
              className="mono"
              onClick={() => setMode("mcp")}
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "0.3rem",
                padding: "0.3rem 0.65rem",
                fontSize: "0.73rem",
                borderRadius: "5px",
                border: mode === "mcp" ? "1px solid var(--accent-brand)" : "1px solid var(--border-hairline)",
                background: mode === "mcp" ? "rgba(229, 169, 92, 0.16)" : "var(--bg-surface)",
                color: mode === "mcp" ? "var(--ink-primary)" : "var(--ink-muted)",
                cursor: "pointer",
              }}
            >
              <Terminal size={12} /> Use MCP / IDE Config
            </button>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: "0.6rem", flexWrap: "wrap" }}>
            <label className="mono" style={{ display: "inline-flex", alignItems: "center", gap: "0.3rem", fontSize: "0.7rem", color: "var(--ink-muted)", cursor: "pointer" }}>
              <input
                type="checkbox"
                aria-label="Use ORBIT_API_KEY environment variable in snippets"
                checked={useEnvVar}
                onChange={(e) => setUseEnvVar(e.target.checked)}
              />
              Use $ORBIT_API_KEY env var
            </label>
            <button
              type="button"
              className="btn btn-primary"
              style={{ minHeight: 30, padding: "0 0.65rem", fontSize: "0.74rem" }}
              onClick={() => void copySnippet()}
            >
              {copiedId === `snippet:${mode}` ? <Check size={12} /> : <Copy size={12} />}
              {mode === "code" ? "Copy Code" : mode === "prompt" ? "Copy Prompt" : "Copy MCP Config"}
            </button>
          </div>
        </div>

        {(mode === "code" || mode === "prompt") && (
          <div style={{ display: "flex", flexDirection: "column", gap: "0.35rem" }}>
            <div style={{ display: "flex", gap: "0.35rem", flexWrap: "wrap" }} role="group" aria-label="Provider key delivery mode">
              <button
                type="button"
                className="mono"
                aria-label="Website Vault (Recommended)"
                aria-pressed={providerKeyMode === "vault"}
                onClick={() => setProviderKeyMode("vault")}
                style={{
                  padding: "0.2rem 0.55rem",
                  fontSize: "0.7rem",
                  borderRadius: "999px",
                  border:
                    providerKeyMode === "vault"
                      ? "1px solid var(--accent-brand)"
                      : "1px solid var(--border-hairline)",
                  background:
                    providerKeyMode === "vault" ? "rgba(229, 169, 92, 0.16)" : "transparent",
                  color: providerKeyMode === "vault" ? "var(--ink-primary)" : "var(--ink-muted)",
                  cursor: "pointer",
                }}
              >
                Website Vault (Recommended)
              </button>
              <button
                type="button"
                className="mono"
                aria-label="Local .env Pass-Through (Zero Storage)"
                aria-pressed={providerKeyMode === "ephemeral"}
                onClick={() => setProviderKeyMode("ephemeral")}
                style={{
                  padding: "0.2rem 0.55rem",
                  fontSize: "0.7rem",
                  borderRadius: "999px",
                  border:
                    providerKeyMode === "ephemeral"
                      ? "1px solid var(--accent-brand)"
                      : "1px solid var(--border-hairline)",
                  background:
                    providerKeyMode === "ephemeral" ? "rgba(229, 169, 92, 0.16)" : "transparent",
                  color: providerKeyMode === "ephemeral" ? "var(--ink-primary)" : "var(--ink-muted)",
                  cursor: "pointer",
                }}
              >
                Local .env Pass-Through (Zero Storage)
              </button>
            </div>
            {providerKeyMode === "ephemeral" && (
              <div className="mono" style={{ fontSize: "0.69rem", color: "var(--ink-muted)" }}>
                Your provider key travels in RAM per request and is never stored, cached, or logged by ORBIT (projects with pinned Vault keys reject ephemeral headers unless model override is enabled).
              </div>
            )}
          </div>
        )}

        {mode === "code" && (
          <div style={{ display: "flex", gap: "0.3rem" }}>
            {(["python", "typescript", "curl"] as const).map((lang) => (
              <button
                key={lang}
                type="button"
                className="mono"
                onClick={() => setCodeLang(lang)}
                style={{
                  padding: "0.18rem 0.5rem",
                  fontSize: "0.68rem",
                  borderRadius: "4px",
                  border: "1px solid var(--border-hairline)",
                  background: codeLang === lang ? "var(--ink-primary)" : "transparent",
                  color: codeLang === lang ? "var(--btn-primary-ink)" : "var(--ink-muted)",
                  cursor: "pointer",
                }}
              >
                {lang}
              </button>
            ))}
          </div>
        )}

        {!useEnvVar && !selectedKey && (
          <div className="mono" style={{ fontSize: "0.72rem", color: "var(--accent-brand)" }}>
            No active project key yet — click <strong>+ Generate New Key</strong> above so Copy embeds your real <code>orb_proj_...</code> key.
          </div>
        )}

        <pre
          className="mono"
          style={{
            margin: 0,
            padding: "0.75rem",
            background: "var(--bg-surface)",
            borderRadius: "6px",
            border: "1px solid rgba(244, 234, 213, 0.1)",
            color: "var(--ink-primary)",
            fontSize: "0.74rem",
            overflowX: "auto",
          }}
        >
          {buildSnippet(displayKeyToken)}
        </pre>
      </div>
    </div>
  );
};
