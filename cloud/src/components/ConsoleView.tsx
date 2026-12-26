import React, { useState } from "react";
import {
  Check,
  Copy,
  Database,
  ShieldCheck,
  Terminal,
  Trash2,
  FolderPlus,
  X,
} from "lucide-react";
import type { ProviderOption } from "./ProviderSelect";
import { ProviderKeysSection } from "./ProviderKeysSection";
import type {
  ConsoleProject,
  ConsoleSummary,
  NamedOrbitApiKey,
  NamedProviderKey,
  ProjectConnectKit,
} from "../lib/consoleApi";
import { translateKernelError } from "../lib/plainEnglish";
import { type DisplayUnit, formatMoney } from "../lib/units";
import { useToast } from "./ToastProvider";

const PROVIDERS: ProviderOption[] = [
  { id: "openai", label: "OpenAI", category: "Frontier", placeholder: "sk-..." },
  { id: "anthropic", label: "Anthropic", category: "Frontier", placeholder: "sk-ant-..." },
  { id: "gemini", label: "Google Gemini", category: "Frontier", placeholder: "AIza..." },
  { id: "xai", label: "xAI (Grok)", category: "Frontier", placeholder: "xai-..." },
  { id: "deepseek", label: "DeepSeek", category: "Frontier", placeholder: "sk-..." },
  { id: "mistral", label: "Mistral AI", category: "Frontier", placeholder: "mistral API key" },
  { id: "cohere", label: "Cohere", category: "Frontier", placeholder: "cohere API key" },
  { id: "openrouter", label: "OpenRouter", category: "Serverless", placeholder: "sk-or-..." },
  { id: "nvidia", label: "NVIDIA NIM", category: "Serverless", placeholder: "nvapi-..." },
  { id: "groq", label: "Groq", category: "Serverless", placeholder: "gsk_..." },
  { id: "cerebras", label: "Cerebras", category: "Serverless", placeholder: "csk-..." },
  { id: "sambanova", label: "SambaNova", category: "Serverless", placeholder: "sambanova API key" },
  { id: "fireworks", label: "Fireworks AI", category: "Serverless", placeholder: "fw_..." },
  { id: "together", label: "Together AI", category: "Serverless", placeholder: "together API key" },
  { id: "deepinfra", label: "DeepInfra", category: "Serverless", placeholder: "deepinfra API key" },
  { id: "perplexity", label: "Perplexity", category: "Serverless", placeholder: "pplx-..." },
  { id: "huggingface", label: "Hugging Face Inference", category: "Serverless", placeholder: "hf_..." },
  { id: "moonshot", label: "Moonshot AI", category: "Serverless", placeholder: "moonshot API key" },
  { id: "cloudflare", label: "Cloudflare Workers AI", category: "Serverless", placeholder: "cloudflare API token" },
  { id: "azure_openai", label: "Azure OpenAI", category: "Enterprise", placeholder: "azure api-key" },
  { id: "bedrock", label: "AWS Bedrock", category: "Enterprise", placeholder: "bedrock bearer token" },
  { id: "vertex", label: "Google Vertex AI", category: "Enterprise", placeholder: "vertex token" },
  { id: "ollama", label: "Ollama (Local)", category: "Local", placeholder: "optional local token" },
  { id: "lmstudio", label: "LM Studio (Local)", category: "Local", placeholder: "optional local token" },
  { id: "vllm", label: "vLLM (Local)", category: "Local", placeholder: "optional local token" },
];

export interface ConsoleViewProps {
  summary: ConsoleSummary | null;
  loading: boolean;
  advancedMode: boolean;
  unit: DisplayUnit;
  inrPerUsd: number;
  onAddProviderKey: (input: {
    name: string;
    provider: string;
    api_key: string;
    starting_balance_usd?: number | null;
    role_tags?: string[];
    verify?: boolean;
  }) => Promise<NamedProviderKey | void>;
  onRenameProviderKey: (keyId: string, name: string) => Promise<void>;
  onToggleProviderKey: (keyId: string, enabled: boolean) => Promise<void>;
  onDeleteProviderKey: (keyId: string) => Promise<void>;
  onVerifyProviderKey: (keyId: string) => Promise<{
    key_id: string;
    provider: string;
    ok: boolean;
    status: string;
    http_status?: number | null;
    latency_ms: number;
    message: string;
    checked_at: string;
  } | void>;
  onReorderProviderKeys: (keyIds: string[]) => Promise<void>;
  onCreateProject: (input: {
    slug: string;
    name: string;
    daily_budget_nano_usd?: number | null;
    protection_enabled?: boolean;
    pii_preset_override?: string | null;
    routing_mode?: "simple_auto_failover" | "advanced_role_routing";
    pinned_provider_key_ids?: string[] | null;
    default_model?: string | null;
  }) => Promise<void>;
  onUpdateProject: (
    projectId: string,
    patch: Partial<{
      name: string;
      daily_budget_nano_usd: number | null;
      protection_enabled: boolean;
      pii_preset_override: string | null;
      routing_mode: "simple_auto_failover" | "advanced_role_routing";
      pinned_provider_key_ids: string[] | null;
      default_model: string | null;
    }>,
  ) => Promise<void>;
  onDeleteProject: (projectId: string) => Promise<void>;
  onCreateOrbitKey: (input: {
    name: string;
    project_id?: string;
    roles?: string[];
  }) => Promise<{ key: NamedOrbitApiKey; plaintext_key: string }>;
  onRenameOrbitKey: (keyId: string, name: string) => Promise<void>;
  onRevokeOrbitKey: (keyId: string) => Promise<void>;
  onLoadConnectKit: (projectId: string) => Promise<ProjectConnectKit>;
  onLoadProjectMemory?: (projectId: string) => Promise<{
    project_id: string;
    slug: string;
    entries: Array<{
      scope: string;
      scope_id: string;
      key: string;
      summary?: string | null;
      tags: string[];
      updated_at: string;
    }>;
    total_count: number;
  }>;
  onClearProjectMemory?: (projectId: string) => Promise<{
    project_id: string;
    slug: string;
    deleted_count: number;
  }>;
  onOpenRecharge: () => void;
}

export const ConsoleView: React.FC<ConsoleViewProps> = ({
  summary,
  loading,
  advancedMode,
  unit,
  inrPerUsd,
  onAddProviderKey,
  onRenameProviderKey,
  onToggleProviderKey,
  onDeleteProviderKey,
  onVerifyProviderKey,
  onReorderProviderKeys,
  onCreateProject,
  onUpdateProject,
  onDeleteProject,
  onCreateOrbitKey,
  onRenameOrbitKey,
  onRevokeOrbitKey,
  onLoadConnectKit,
  onLoadProjectMemory,
  onClearProjectMemory,
  onOpenRecharge,
}) => {
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const [editingOrbitKeyId, setEditingOrbitKeyId] = useState<string | null>(null);
  const [editingOrbitKeyName, setEditingOrbitKeyName] = useState("");
  const [showRevokedKeys, setShowRevokedKeys] = useState(false);

  // Step 2: Project state
  const [showNewProj, setShowNewProj] = useState(false);
  const [projName, setProjName] = useState("");
  const [projDailyUsd, setProjDailyUsd] = useState("10");
  const [projProtection, setProjProtection] = useState(true);
  const [projPii, setProjPii] = useState("dpdp");
  const [projKeyScope, setProjKeyScope] = useState<"all" | "pin">("all");
  const [projPinnedKeyIds, setProjPinnedKeyIds] = useState<string[]>([]);
  const [projDefaultModel, setProjDefaultModel] = useState("");
  const [projFormErrors, setProjFormErrors] = useState<{ name?: string; daily?: string }>({});
  const [editingProjId, setEditingProjId] = useState<string | null>(null);
  const [editProjCapUsd, setEditProjCapUsd] = useState("");
  const [editProjKeyScope, setEditProjKeyScope] = useState<"all" | "pin">("all");
  const [editProjPinnedKeyIds, setEditProjPinnedKeyIds] = useState<string[]>([]);
  const [editProjDefaultModel, setEditProjDefaultModel] = useState("");
  const [memoryDrawerProj, setMemoryDrawerProj] = useState<ConsoleProject | null>(null);
  const [memoryLoading, setMemoryLoading] = useState(false);
  const [memoryEntries, setMemoryEntries] = useState<
    Array<{
      scope: string;
      scope_id: string;
      key: string;
      summary?: string | null;
      tags: string[];
      updated_at: string;
    }>
  >([]);
  const [memoryCountsByProjId, setMemoryCountsByProjId] = useState<Record<string, number>>({});
  const [selectedProjectId, setSelectedProjectId] = useState<string>("");
  const { pushToast } = useToast();

  // Step 3: ORBIT Key & Connect Kit
  const [orbitKeyName, setOrbitKeyName] = useState("Cursor Laptop");
  const [orbitKeyProjId, setOrbitKeyProjId] = useState("");
  const [mintedSecret, setMintedSecret] = useState<string | null>(null);
  const [connectKit, setConnectKit] = useState<ProjectConnectKit | null>(null);
  const [connectTab, setConnectTab] = useState<"ai_prompt" | "mcp" | "python" | "typescript">("ai_prompt");
  const [includeRealKeyInCopy, setIncludeRealKeyInCopy] = useState(false);
  const [copiedLabel, setCopiedLabel] = useState<string | null>(null);

  const providerKeys: NamedProviderKey[] = summary?.provider_keys ?? [];
  const projects: ConsoleProject[] = summary?.projects ?? [];
  const orbitKeys: NamedOrbitApiKey[] = summary?.api_keys ?? [];
  const activeOrbitKeys = orbitKeys.filter((k) => !k.revoked_at);
  const revokedOrbitKeys = orbitKeys.filter((k) => Boolean(k.revoked_at));

  async function runAction(fn: () => Promise<void>) {
    setErrorMsg(null);
    setBusy(true);
    try {
      await fn();
    } catch (err) {
      const code =
        err && typeof err === "object" && "code" in err && typeof (err as { code?: unknown }).code === "string"
          ? (err as { code: string }).code
          : err instanceof Error
            ? err.message
            : String(err);
      const mapped = translateKernelError(code);
      if (mapped.code === "REQUEST_FAILED" && err instanceof Error && err.message) {
        setErrorMsg(err.message);
      } else {
        setErrorMsg(`${mapped.title}: ${mapped.summary}${advancedMode ? ` [${mapped.code}]` : ""}`);
      }
    } finally {
      setBusy(false);
    }
  }

  async function handleCreateProject(e: React.FormEvent) {
    e.preventDefault();
    const name = projName.trim();
    const errs: { name?: string; daily?: string } = {};
    if (!name) {
      errs.name = "Enter a project name.";
    }
    const dailyNano = projDailyUsd.trim()
      ? Math.round(Number(projDailyUsd) * 1_000_000_000)
      : null;
    if (projDailyUsd.trim() && (dailyNano === null || !Number.isFinite(dailyNano) || dailyNano < 0)) {
      errs.daily = "Enter a valid non-negative USD cap.";
    }
    setProjFormErrors(errs);
    if (errs.name || errs.daily) return;
    const slug = name
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 48) || "my-project";
    await runAction(async () => {
      await onCreateProject({
        slug,
        name,
        daily_budget_nano_usd: dailyNano !== null && Number.isFinite(dailyNano) ? dailyNano : null,
        protection_enabled: projProtection,
        pii_preset_override: advancedMode ? projPii : null,
        pinned_provider_key_ids:
          projKeyScope === "pin" && projPinnedKeyIds.length > 0 ? projPinnedKeyIds : null,
        default_model: projDefaultModel.trim() || null,
      });
      setProjName("");
      setProjKeyScope("all");
      setProjPinnedKeyIds([]);
      setProjDefaultModel("");
      setProjFormErrors({});
      setShowNewProj(false);
      pushToast({ title: `Project "${name}" created`, variant: "success" });
    });
  }

  async function openMemoryDrawer(proj: ConsoleProject) {
    setMemoryDrawerProj(proj);
    setMemoryEntries([]);
    if (!onLoadProjectMemory) return;
    setMemoryLoading(true);
    try {
      const res = await onLoadProjectMemory(proj.project_id);
      setMemoryEntries(res.entries ?? []);
      setMemoryCountsByProjId((prev) => ({ ...prev, [proj.project_id]: res.total_count ?? 0 }));
    } catch (err) {
      pushToast({
        title: "Failed to load project memory",
        description: err instanceof Error ? err.message : String(err),
        variant: "error",
      });
    } finally {
      setMemoryLoading(false);
    }
  }

  async function handleClearMemory() {
    if (!memoryDrawerProj || !onClearProjectMemory) return;
    setMemoryLoading(true);
    try {
      const res = await onClearProjectMemory(memoryDrawerProj.project_id);
      setMemoryEntries([]);
      setMemoryCountsByProjId((prev) => ({ ...prev, [memoryDrawerProj.project_id]: 0 }));
      pushToast({
        title: `Cleared ${res.deleted_count} isolated memory entries`,
        variant: "success",
      });
    } catch (err) {
      pushToast({
        title: "Failed to clear project memory",
        description: err instanceof Error ? err.message : String(err),
        variant: "error",
      });
    } finally {
      setMemoryLoading(false);
    }
  }

  async function handleMintOrbitKey(e: React.FormEvent) {
    e.preventDefault();
    await runAction(async () => {
      const res = await onCreateOrbitKey({
        name: orbitKeyName.trim() || "My Agent Key",
        project_id: advancedMode && orbitKeyProjId ? orbitKeyProjId : undefined,
      });
      setMintedSecret(res.plaintext_key);
      setOrbitKeyName("");
    });
  }

  async function handleSelectConnectProject(pid: string) {
    setSelectedProjectId(pid);
    if (!pid) {
      setConnectKit(null);
      return;
    }
    await runAction(async () => {
      const kit = await onLoadConnectKit(pid);
      setConnectKit(kit);
    });
  }

  function resolvePromptText(): string {
    const activeProj = projects.find((p) => p.project_id === selectedProjectId) ?? projects[0];
    const projSlug = activeProj?.slug ?? "my-project";
    const keyToken =
      includeRealKeyInCopy && mintedSecret ? mintedSecret : "$ORBIT_API_KEY";

    const origin =
      typeof window !== "undefined" ? window.location.origin : "https://api.orbit.dev";
    const apiBase = (connectKit?.api_base_url || `${origin}/v1`).replace(/\/+$/, "");
    const mcpUrl = connectKit?.mcp_url || `${origin}/api/mcp`;
    if (connectTab === "ai_prompt") {
      if (connectKit?.prompt) {
        return includeRealKeyInCopy && mintedSecret
          ? connectKit.prompt.replace(/\$ORBIT_API_KEY/g, mintedSecret)
          : connectKit.prompt;
      }
      return `Connect this project to ORBIT so my AI agents never crash, loop, or overspend:\n- Base URL: ${apiBase}\n- API Key: ${keyToken}\n- Header: X-Orbit-Project: ${projSlug}\nKeep all existing OpenAI/Anthropic SDK calls working with zero provider keys in client code.`;
    }
    if (connectTab === "mcp") {
      return JSON.stringify(
        {
          mcpServers: {
            orbit: {
              type: "streamable-http",
              url: mcpUrl,
              headers: {
                Authorization: `Bearer ${keyToken}`,
                "X-Orbit-Project": projSlug,
              },
            },
          },
        },
        null,
        2,
      );
    }
    const modelComment = activeProj?.default_model
      ? `\n# Default model: ${activeProj.default_model}`
      : "";
    if (connectTab === "python") {
      return `from openai import OpenAI${modelComment}\n\nclient = OpenAI(\n    base_url="${apiBase}",\n    api_key="${keyToken}",\n    default_headers={"X-Orbit-Project": "${projSlug}"},\n)`;
    }
    const tsModelComment = activeProj?.default_model
      ? `\n// Default model: ${activeProj.default_model}`
      : "";
    return `import OpenAI from "openai";${tsModelComment}\n\nconst client = new OpenAI({\n  baseURL: "${apiBase}",\n  apiKey: "${keyToken}",\n  defaultHeaders: { "X-Orbit-Project": "${projSlug}" },\n});`;
  }

  async function copyPrompt(label: string) {
    try {
      await navigator.clipboard.writeText(resolvePromptText());
      setCopiedLabel(label);
      setTimeout(() => setCopiedLabel(null), 1800);
    } catch {
      // Clipboard fallback ignored in headless tests
    }
  }

  if (loading && !summary) {
    return (
      <div className="card" style={{ padding: "2rem", textAlign: "center", color: "#8F99AD" }}>
        Loading your ORBIT console...
      </div>
    );
  }

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "1.25rem" }}>
      {/* Top Wallet & Status Strip */}
      <div
        className="card"
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: "1rem",
          background: "#0C0E13",
        }}
      >
        <div>
          <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
            ORBIT PROTECTION WALLET
          </div>
          <div style={{ display: "flex", alignItems: "baseline", gap: "0.75rem", marginTop: "0.2rem" }}>
            <span className="mono" style={{ fontSize: "1.5rem", fontWeight: 700, color: "#F5F6F8" }}>
              {formatMoney(summary?.wallet?.balance_nano_usd ?? 0, unit, inrPerUsd)}
            </span>
            <span
              className="mono"
              style={{
                fontSize: "0.72rem",
                padding: "0.15rem 0.5rem",
                borderRadius: "4px",
                background: "rgba(16,185,129,0.12)",
                color: "#10B981",
                border: "1px solid rgba(16,185,129,0.3)",
              }}
            >
              $0.00 Hard-Stop Active
            </span>
          </div>
        </div>
        <button type="button" className="btn btn-primary" onClick={onOpenRecharge}>
          + Recharge Credits
        </button>
      </div>

      {errorMsg && (
        <div
          role="alert"
          style={{
            padding: "0.75rem 1rem",
            borderRadius: "8px",
            background: "rgba(239,68,68,0.12)",
            border: "1px solid rgba(239,68,68,0.4)",
            color: "#FCA5A5",
            fontSize: "0.86rem",
          }}
        >
          {errorMsg}
        </div>
      )}

      {/* STEP 1: YOUR AI KEYS (UNIFIED NAMED BYOK) */}
      <ProviderKeysSection
        providers={PROVIDERS}
        providerKeys={providerKeys}
        advancedMode={advancedMode}
        busy={busy}
        runAction={runAction}
        onAddProviderKey={onAddProviderKey}
        onRenameProviderKey={onRenameProviderKey}
        onToggleProviderKey={onToggleProviderKey}
        onDeleteProviderKey={onDeleteProviderKey}
        onVerifyProviderKey={onVerifyProviderKey}
        onReorderProviderKeys={onReorderProviderKeys}
      />

      {/* STEP 2: YOUR PROJECTS */}
      <section className="card" style={{ display: "flex", flexDirection: "column", gap: "1rem" }}>
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            flexWrap: "wrap",
            gap: "0.75rem",
          }}
        >
          <div>
            <div style={{ display: "flex", alignItems: "center", gap: "0.6rem" }}>
              <ShieldCheck size={18} color="#10B981" />
              <h2 style={{ margin: 0, fontSize: "1.08rem" }}>2. Your Projects &amp; Daily Caps</h2>
            </div>
            <p style={{ margin: "0.25rem 0 0", color: "#B0B8C9", fontSize: "0.84rem" }}>
              Isolate spend limits and crash protection per app or experiment (e.g. Research 1, Research 2).
            </p>
          </div>
          <button type="button" className="btn" onClick={() => setShowNewProj((v) => !v)}>
            <FolderPlus size={15} /> New Project
          </button>
        </div>

        {(showNewProj || projects.length === 0) && (
          <form
            onSubmit={handleCreateProject}
            style={{
              display: "grid",
              gridTemplateColumns: "repeat(auto-fit, minmax(180px, 1fr))",
              gap: "0.75rem",
              padding: "1rem",
              background: "#0C0E13",
              borderRadius: "8px",
              border: "1px solid #1F232D",
            }}
          >
            <label style={{ display: "flex", flexDirection: "column", gap: "0.3rem", fontSize: "0.8rem" }}>
              Project Name *
              <input
                type="text"
                required
                placeholder="e.g. Research 1"
                value={projName}
                aria-invalid={Boolean(projFormErrors.name)}
                aria-describedby={projFormErrors.name ? "proj-name-error" : undefined}
                onChange={(e) => {
                  setProjName(e.target.value);
                  if (projFormErrors.name) setProjFormErrors((p) => ({ ...p, name: undefined }));
                }}
                className="input"
              />
              {projFormErrors.name ? (
                <p id="proj-name-error" className="field-error">
                  {projFormErrors.name}
                </p>
              ) : null}
            </label>
            <label style={{ display: "flex", flexDirection: "column", gap: "0.3rem", fontSize: "0.8rem" }}>
              Daily Spend Limit ($ / day)
              <input
                type="number"
                step="0.5"
                min="0"
                value={projDailyUsd}
                aria-invalid={Boolean(projFormErrors.daily)}
                aria-describedby={projFormErrors.daily ? "proj-daily-error" : undefined}
                onChange={(e) => {
                  setProjDailyUsd(e.target.value);
                  if (projFormErrors.daily) setProjFormErrors((p) => ({ ...p, daily: undefined }));
                }}
                className="input"
              />
              {projFormErrors.daily ? (
                <p id="proj-daily-error" className="field-error">
                  {projFormErrors.daily}
                </p>
              ) : null}
            </label>
            <label style={{ display: "flex", alignItems: "center", gap: "0.5rem", fontSize: "0.84rem", paddingTop: "1.1rem" }}>
              <input
                type="checkbox"
                checked={projProtection}
                onChange={(e) => setProjProtection(e.target.checked)}
              />
              Protection ON
            </label>
            {advancedMode && (
              <label style={{ display: "flex", flexDirection: "column", gap: "0.3rem", fontSize: "0.8rem" }}>
                PII Preset
                <select value={projPii} onChange={(e) => setProjPii(e.target.value)} className="input">
                  <option value="dpdp">India DPDP</option>
                  <option value="gdpr">EU GDPR</option>
                  <option value="hipaa">US HIPAA</option>
                  <option value="off">Off</option>
                </select>
              </label>
            )}
            <label style={{ display: "flex", flexDirection: "column", gap: "0.3rem", fontSize: "0.8rem" }}>
              Default Model (optional)
              <input
                type="text"
                placeholder="e.g. gpt-4o-mini"
                value={projDefaultModel}
                onChange={(e) => setProjDefaultModel(e.target.value)}
                className="input mono"
              />
            </label>
            <div style={{ display: "flex", flexDirection: "column", gap: "0.35rem", fontSize: "0.8rem", gridColumn: "1 / -1" }}>
              <span>API Keys</span>
              <div style={{ display: "flex", gap: "0.85rem", flexWrap: "wrap", alignItems: "center" }}>
                <label style={{ display: "inline-flex", alignItems: "center", gap: "0.4rem", cursor: "pointer" }}>
                  <input
                    type="radio"
                    name="new-proj-key-scope"
                    checked={projKeyScope === "all"}
                    onChange={() => setProjKeyScope("all")}
                  />
                  Use all workspace keys (auto-failover)
                </label>
                <label style={{ display: "inline-flex", alignItems: "center", gap: "0.4rem", cursor: "pointer" }}>
                  <input
                    type="radio"
                    name="new-proj-key-scope"
                    checked={projKeyScope === "pin"}
                    onChange={() => setProjKeyScope("pin")}
                  />
                  Pin specific API keys
                </label>
              </div>
              {projKeyScope === "pin" && (
                <div style={{ display: "flex", gap: "0.5rem", flexWrap: "wrap", marginTop: "0.25rem" }}>
                  {providerKeys.length === 0 ? (
                    <span style={{ color: "#8F99AD", fontSize: "0.76rem" }}>Add an AI provider key in Step 1 first.</span>
                  ) : (
                    providerKeys.map((pk) => {
                      const checked = projPinnedKeyIds.includes(pk.key_id);
                      return (
                        <label
                          key={pk.key_id}
                          style={{
                            display: "inline-flex",
                            alignItems: "center",
                            gap: "0.38rem",
                            padding: "0.28rem 0.6rem",
                            borderRadius: "6px",
                            border: checked ? "1px solid #E5984B" : "1px solid #262B36",
                            background: checked ? "rgba(229, 152, 75, 0.12)" : "#0A0C10",
                            fontSize: "0.76rem",
                            cursor: "pointer",
                          }}
                        >
                          <input
                            type="checkbox"
                            checked={checked}
                            onChange={(e) => {
                              setProjPinnedKeyIds((prev) =>
                                e.target.checked
                                  ? [...prev, pk.key_id]
                                  : prev.filter((id) => id !== pk.key_id),
                              );
                            }}
                          />
                          <span>{pk.name}</span>
                          <span className="mono" style={{ color: "#8F99AD" }}>({pk.provider})</span>
                        </label>
                      );
                    })
                  )}
                </div>
              )}
            </div>
            <div style={{ display: "flex", alignItems: "flex-end" }}>
              <button type="submit" className="btn btn-primary" disabled={busy}>
                Create Project
              </button>
            </div>
          </form>
        )}

        {projects.length > 0 && (
          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(280px, 1fr))", gap: "0.75rem" }}>
            {projects.map((p) => {
              const boundKeys = (p.pinned_provider_key_ids ?? [])
                .map((id) => providerKeys.find((k) => k.key_id === id))
                .filter((k): k is NamedProviderKey => Boolean(k));
              const memCount = memoryCountsByProjId[p.project_id];
              return (
              <div
                key={p.project_id}
                style={{
                  padding: "0.85rem",
                  background: "#0C0E13",
                  borderRadius: "8px",
                  border: "1px solid #1F232D",
                  display: "flex",
                  flexDirection: "column",
                  gap: "0.5rem",
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <div>
                    <div style={{ fontWeight: 600 }}>{p.name}</div>
                    <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
                      slug: {p.slug}
                    </div>
                  </div>
                  <span
                    className="mono"
                    style={{
                      fontSize: "0.7rem",
                      padding: "0.15rem 0.45rem",
                      borderRadius: "4px",
                      background: p.protection_enabled ? "rgba(16,185,129,0.12)" : "rgba(143,153,173,0.12)",
                      color: p.protection_enabled ? "#10B981" : "#8F99AD",
                    }}
                  >
                    {p.protection_enabled ? "Protected" : "Standard"}
                  </span>
                </div>
                <div className="mono" style={{ fontSize: "0.78rem", color: "#B0B8C9" }}>
                  Today: {formatMoney(p.daily_spent_nano_usd, unit, inrPerUsd)} /{" "}
                  {p.daily_budget_nano_usd != null
                    ? formatMoney(p.daily_budget_nano_usd, unit, inrPerUsd)
                    : "Uncapped"}
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: "0.35rem", fontSize: "0.72rem" }}>
                  <span
                    className="mono"
                    style={{
                      padding: "0.14rem 0.45rem",
                      borderRadius: "4px",
                      background: "rgba(244, 234, 213, 0.06)",
                      border: "1px solid rgba(244, 234, 213, 0.12)",
                      color: "#D1D5DB",
                    }}
                  >
                    {p.pinned_provider_key_ids && p.pinned_provider_key_ids.length > 0
                      ? `Keys: ${boundKeys.map((k) => k.name).join(", ") || `${p.pinned_provider_key_ids.length} pinned`}`
                      : "Keys: All workspace keys"}
                  </span>
                  {p.default_model ? (
                    <span
                      className="mono"
                      style={{
                        padding: "0.14rem 0.45rem",
                        borderRadius: "4px",
                        background: "rgba(229, 152, 75, 0.1)",
                        border: "1px solid rgba(229, 152, 75, 0.25)",
                        color: "#E5984B",
                      }}
                    >
                      Model: {p.default_model}
                    </span>
                  ) : null}
                  <span
                    className="mono"
                    style={{
                      padding: "0.14rem 0.45rem",
                      borderRadius: "4px",
                      background: "rgba(16, 185, 129, 0.08)",
                      border: "1px solid rgba(16, 185, 129, 0.25)",
                      color: "#34D399",
                    }}
                  >
                    Memory: Isolated{typeof memCount === "number" ? ` · ${memCount} entries` : ""}
                  </span>
                </div>
                {editingProjId === p.project_id ? (
                  <form
                    onSubmit={(e) => {
                      e.preventDefault();
                      const raw = editProjCapUsd.trim();
                      const nano = raw ? Math.round(Number(raw) * 1_000_000_000) : null;
                      if (nano !== null && (!Number.isFinite(nano) || nano < 0)) return;
                      void runAction(async () => {
                        await onUpdateProject(p.project_id, {
                          daily_budget_nano_usd: nano,
                          pinned_provider_key_ids:
                            editProjKeyScope === "pin" && editProjPinnedKeyIds.length > 0
                              ? editProjPinnedKeyIds
                              : null,
                          default_model: editProjDefaultModel.trim() || null,
                        });
                        setEditingProjId(null);
                      });
                    }}
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: "0.5rem",
                      padding: "0.65rem",
                      background: "#08090C",
                      borderRadius: "6px",
                      border: "1px solid rgba(244, 234, 213, 0.12)",
                      marginTop: "0.25rem",
                    }}
                  >
                    <div style={{ display: "flex", gap: "0.4rem", flexWrap: "wrap" }}>
                      <input
                        type="number"
                        step="0.01"
                        min="0"
                        placeholder="USD/day (blank = uncapped)"
                        value={editProjCapUsd}
                        onChange={(e) => setEditProjCapUsd(e.target.value)}
                        className="input mono"
                        style={{ minHeight: 32, flex: 1, minWidth: 120, padding: "4px 8px", fontSize: 12 }}
                      />
                      <input
                        type="text"
                        placeholder="Default model (optional)"
                        value={editProjDefaultModel}
                        onChange={(e) => setEditProjDefaultModel(e.target.value)}
                        className="input mono"
                        style={{ minHeight: 32, flex: 1, minWidth: 140, padding: "4px 8px", fontSize: 12 }}
                      />
                    </div>
                    <div style={{ display: "flex", gap: "0.65rem", fontSize: "0.75rem", flexWrap: "wrap" }}>
                      <label style={{ display: "inline-flex", alignItems: "center", gap: "0.3rem", cursor: "pointer" }}>
                        <input
                          type="radio"
                          name={`edit-scope-${p.project_id}`}
                          checked={editProjKeyScope === "all"}
                          onChange={() => setEditProjKeyScope("all")}
                        />
                        All workspace keys
                      </label>
                      <label style={{ display: "inline-flex", alignItems: "center", gap: "0.3rem", cursor: "pointer" }}>
                        <input
                          type="radio"
                          name={`edit-scope-${p.project_id}`}
                          checked={editProjKeyScope === "pin"}
                          onChange={() => setEditProjKeyScope("pin")}
                        />
                        Pin specific keys
                      </label>
                    </div>
                    {editProjKeyScope === "pin" && (
                      <div style={{ display: "flex", gap: "0.4rem", flexWrap: "wrap" }}>
                        {providerKeys.map((pk) => {
                          const checked = editProjPinnedKeyIds.includes(pk.key_id);
                          return (
                            <label
                              key={pk.key_id}
                              style={{
                                display: "inline-flex",
                                alignItems: "center",
                                gap: "0.3rem",
                                padding: "0.2rem 0.5rem",
                                borderRadius: "4px",
                                border: checked ? "1px solid #E5984B" : "1px solid #262B36",
                                fontSize: "0.72rem",
                                cursor: "pointer",
                              }}
                            >
                              <input
                                type="checkbox"
                                checked={checked}
                                onChange={(e) => {
                                  setEditProjPinnedKeyIds((prev) =>
                                    e.target.checked
                                      ? [...prev, pk.key_id]
                                      : prev.filter((id) => id !== pk.key_id),
                                  );
                                }}
                              />
                              {pk.name}
                            </label>
                          );
                        })}
                      </div>
                    )}
                    <div style={{ display: "flex", gap: "0.4rem" }}>
                      <button type="submit" className="btn btn-primary" style={{ minHeight: 32, padding: "0 0.6rem", fontSize: "0.76rem" }} disabled={busy}>
                        Save
                      </button>
                      <button type="button" className="btn" style={{ minHeight: 32, padding: "0 0.55rem", fontSize: "0.76rem" }} onClick={() => setEditingProjId(null)}>
                        Cancel
                      </button>
                    </div>
                  </form>
                ) : null}
                <div style={{ display: "flex", gap: "0.4rem", flexWrap: "wrap", marginTop: "0.25rem" }}>
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 32, padding: "0 0.6rem", fontSize: "0.76rem" }}
                    onClick={() => handleSelectConnectProject(p.project_id)}
                  >
                    Connect Code
                  </button>
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 32, padding: "0 0.6rem", fontSize: "0.76rem" }}
                    onClick={() => void openMemoryDrawer(p)}
                  >
                    <Database size={12} /> Memory
                  </button>
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 32, padding: "0 0.6rem", fontSize: "0.76rem" }}
                    onClick={() => {
                      setEditingProjId(p.project_id);
                      setEditProjCapUsd(
                        p.daily_budget_nano_usd != null
                          ? String(p.daily_budget_nano_usd / 1_000_000_000)
                          : "",
                      );
                      setEditProjKeyScope(
                        p.pinned_provider_key_ids && p.pinned_provider_key_ids.length > 0
                          ? "pin"
                          : "all",
                      );
                      setEditProjPinnedKeyIds(p.pinned_provider_key_ids ?? []);
                      setEditProjDefaultModel(p.default_model ?? "");
                    }}
                  >
                    Edit Project
                  </button>
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 32, padding: "0 0.6rem", fontSize: "0.76rem" }}
                    onClick={() =>
                      runAction(() =>
                        onUpdateProject(p.project_id, { protection_enabled: !p.protection_enabled }),
                      )
                    }
                  >
                    {p.protection_enabled ? "Pause Guard" : "Enable Guard"}
                  </button>
                  {advancedMode && (
                    <button
                      type="button"
                      className="btn"
                      style={{ minHeight: 32, padding: "0 0.55rem", color: "#F87171" }}
                      onClick={() => runAction(() => onDeleteProject(p.project_id))}
                    >
                      <Trash2 size={13} />
                    </button>
                  )}
                </div>
              </div>
              );
            })}
          </div>
        )}
      </section>

      {memoryDrawerProj && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={`Memory for ${memoryDrawerProj.name}`}
          style={{
            position: "fixed",
            inset: 0,
            zIndex: 60,
            background: "rgba(5, 7, 11, 0.72)",
            display: "flex",
            justifyContent: "flex-end",
          }}
          onClick={() => setMemoryDrawerProj(null)}
        >
          <div
            style={{
              width: "min(460px, 100vw)",
              height: "100%",
              background: "#0E1117",
              borderLeft: "1px solid rgba(244, 234, 213, 0.14)",
              padding: "1.25rem",
              display: "flex",
              flexDirection: "column",
              gap: "0.9rem",
              overflowY: "auto",
            }}
            onClick={(e) => e.stopPropagation()}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <div>
                <h3 style={{ margin: 0, fontSize: "1rem", color: "#F4EAD5" }}>
                  Isolated Memory · {memoryDrawerProj.name}
                </h3>
                <div className="mono" style={{ fontSize: "0.74rem", color: "#8B95A5", marginTop: 2 }}>
                  Namespace: proj:{memoryDrawerProj.slug}:*
                </div>
              </div>
              <button
                type="button"
                className="btn"
                style={{ minHeight: 32, padding: "0 0.5rem" }}
                onClick={() => setMemoryDrawerProj(null)}
                aria-label="Close memory drawer"
              >
                <X size={15} />
              </button>
            </div>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: "0.5rem" }}>
              <span className="mono" style={{ fontSize: "0.78rem", color: "#B0B8C9" }}>
                {memoryLoading ? "Loading..." : `${memoryEntries.length} stored entries`}
              </span>
              <button
                type="button"
                className="btn"
                style={{ minHeight: 32, padding: "0 0.7rem", fontSize: "0.76rem", color: "#F87171" }}
                disabled={memoryLoading || memoryEntries.length === 0}
                onClick={() => void handleClearMemory()}
              >
                Clear Project Memory
              </button>
            </div>
            <div style={{ display: "flex", flexDirection: "column", gap: "0.55rem" }}>
              {!memoryLoading && memoryEntries.length === 0 ? (
                <div
                  style={{
                    padding: "1rem",
                    borderRadius: "8px",
                    border: "1px solid rgba(244, 234, 213, 0.08)",
                    background: "#08090C",
                    color: "#8B95A5",
                    fontSize: "0.82rem",
                  }}
                >
                  No isolated memory entries yet for this project. Calls using header{" "}
                  <code className="mono">X-Orbit-Project: {memoryDrawerProj.slug}</code> automatically
                  read and write inside this namespace.
                </div>
              ) : (
                memoryEntries.map((entry) => (
                  <div
                    key={`${entry.scope}:${entry.scope_id}:${entry.key}`}
                    style={{
                      padding: "0.75rem",
                      borderRadius: "8px",
                      border: "1px solid rgba(244, 234, 213, 0.1)",
                      background: "#08090C",
                      display: "flex",
                      flexDirection: "column",
                      gap: "0.25rem",
                    }}
                  >
                    <div style={{ display: "flex", justifyContent: "space-between", gap: "0.5rem" }}>
                      <span className="mono" style={{ fontSize: "0.8rem", color: "#F4EAD5", fontWeight: 600 }}>
                        {entry.key}
                      </span>
                      <span className="mono" style={{ fontSize: "0.7rem", color: "#8B95A5" }}>
                        {entry.scope}
                      </span>
                    </div>
                    {entry.summary ? (
                      <div style={{ fontSize: "0.78rem", color: "#B0B8C9" }}>{entry.summary}</div>
                    ) : null}
                    <div className="mono" style={{ fontSize: "0.7rem", color: "#64748B" }}>
                      updated: {entry.updated_at}
                    </div>
                  </div>
                ))
              )}
            </div>
          </div>
        </div>
      )}

      {/* STEP 3: CONNECT & GO LIVE */}
      <section className="card" style={{ display: "flex", flexDirection: "column", gap: "1rem" }}>
        <div>
          <div style={{ display: "flex", alignItems: "center", gap: "0.6rem" }}>
            <Terminal size={18} color="#F5F6F8" />
            <h2 style={{ margin: 0, fontSize: "1.08rem" }}>3. Connect &amp; Go Live</h2>
          </div>
          <p style={{ margin: "0.25rem 0 0", color: "#B0B8C9", fontSize: "0.84rem" }}>
            Mint a named ORBIT access key (<code className="mono">orb_...</code>) and paste the setup prompt into Cursor, Claude Code, or Lovable.
          </p>
        </div>

        <form
          onSubmit={handleMintOrbitKey}
          style={{ display: "flex", gap: "0.65rem", flexWrap: "wrap", alignItems: "center" }}
        >
          <input
            type="text"
            required
            placeholder="Key name (e.g. Cursor Laptop)"
            value={orbitKeyName}
            onChange={(e) => setOrbitKeyName(e.target.value)}
            className="input"
            style={{ maxWidth: 260 }}
          />
          {advancedMode && projects.length > 0 && (
            <select
              value={orbitKeyProjId}
              onChange={(e) => setOrbitKeyProjId(e.target.value)}
              className="input"
              style={{ maxWidth: 220 }}
            >
              <option value="">All Projects (Unscoped)</option>
              {projects.map((p) => (
                <option key={p.project_id} value={p.project_id}>
                  Lock to: {p.name}
                </option>
              ))}
            </select>
          )}
          <button type="submit" className="btn btn-primary" disabled={busy}>
            Mint ORBIT Key
          </button>
        </form>

        {mintedSecret && (
          <div
            style={{
              padding: "0.75rem 1rem",
              background: "rgba(16,185,129,0.1)",
              border: "1px solid rgba(16,185,129,0.35)",
              borderRadius: "8px",
              fontSize: "0.84rem",
            }}
          >
            <div style={{ fontWeight: 600, color: "#10B981" }}>
              Save this key now — it will not be shown again:
            </div>
            <code className="mono" style={{ display: "block", marginTop: "0.3rem", wordBreak: "break-all" }}>
              {mintedSecret}
            </code>
          </div>
        )}

        {activeOrbitKeys.length === 0 ? (
          <div
            style={{
              padding: "0.9rem 1rem",
              background: "#0C0E13",
              borderRadius: "8px",
              border: "1px dashed rgba(244, 234, 213, 0.16)",
              fontSize: "0.84rem",
              color: "#9AA3B2",
            }}
          >
            No ORBIT access keys minted yet. Name a key above (e.g. Cursor Laptop) and click{" "}
            <strong style={{ color: "#F4EAD5" }}>Mint ORBIT Key</strong>.
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: "0.45rem" }}>
            {activeOrbitKeys.map((ak) => {
              const pinnedProj = ak.project_id
                ? projects.find((p) => p.project_id === ak.project_id)
                : null;
              return (
              <div
                key={ak.key_id}
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                  flexWrap: "wrap",
                  gap: "0.5rem",
                  padding: "0.55rem 0.85rem",
                  background: "#0C0E13",
                  borderRadius: "6px",
                  border: "1px solid #1F232D",
                  fontSize: "0.82rem",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: "0.5rem", flexWrap: "wrap" }}>
                  <strong>{ak.name}</strong>
                  <span className="mono" style={{ color: "#8F99AD" }}>
                    {ak.key_prefix}…
                  </span>
                  <span
                    className="mono"
                    style={{
                      fontSize: "0.7rem",
                      padding: "0.1rem 0.45rem",
                      borderRadius: "999px",
                      background: pinnedProj ? "rgba(229, 152, 75, 0.14)" : "rgba(244, 234, 213, 0.08)",
                      border: pinnedProj
                        ? "1px solid rgba(229, 152, 75, 0.38)"
                        : "1px solid rgba(244, 234, 213, 0.14)",
                      color: pinnedProj ? "#E5984B" : "#B0B8C9",
                    }}
                  >
                    {pinnedProj ? `Pinned: ${pinnedProj.slug}` : "All Projects"}
                  </span>
                </div>
                <div style={{ display: "flex", gap: "0.4rem", flexWrap: "wrap", alignItems: "center" }}>
                  {editingOrbitKeyId === ak.key_id ? (
                    <form
                      onSubmit={(e) => {
                        e.preventDefault();
                        const trimmed = editingOrbitKeyName.trim();
                        if (!trimmed) return;
                        void runAction(async () => {
                          await onRenameOrbitKey(ak.key_id, trimmed);
                          setEditingOrbitKeyId(null);
                        });
                      }}
                      style={{ display: "inline-flex", alignItems: "center", gap: 6 }}
                    >
                      <input
                        type="text"
                        className="input"
                        value={editingOrbitKeyName}
                        onChange={(e) => setEditingOrbitKeyName(e.target.value)}
                        aria-label="New access key name"
                        style={{ minHeight: 30, width: 145, padding: "3px 8px", fontSize: 12 }}
                        autoFocus
                      />
                      <button type="submit" className="btn btn-primary" style={{ minHeight: 30, padding: "0 0.55rem", fontSize: "0.75rem" }} disabled={busy}>
                        Save
                      </button>
                      <button type="button" className="btn" style={{ minHeight: 30, padding: "0 0.5rem", fontSize: "0.75rem" }} onClick={() => setEditingOrbitKeyId(null)}>
                        Cancel
                      </button>
                    </form>
                  ) : (
                    <button
                      type="button"
                      className="btn"
                      style={{ minHeight: 30, padding: "0 0.55rem", fontSize: "0.75rem" }}
                      onClick={() => {
                        setEditingOrbitKeyId(ak.key_id);
                        setEditingOrbitKeyName(ak.name);
                      }}
                    >
                      Rename
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 30, padding: "0 0.55rem", fontSize: "0.75rem", color: "#F87171" }}
                    onClick={() => runAction(() => onRevokeOrbitKey(ak.key_id))}
                  >
                    Revoke
                  </button>
                </div>
              </div>
              );
            })}
          </div>
        )}

        {revokedOrbitKeys.length > 0 && (
          <div>
            <button
              type="button"
              className="mono"
              onClick={() => setShowRevokedKeys((v) => !v)}
              style={{
                background: "transparent",
                border: 0,
                padding: 0,
                color: "#8F99AD",
                fontSize: "0.75rem",
                cursor: "pointer",
                textDecoration: "underline",
              }}
            >
              {showRevokedKeys
                ? `Hide revoked keys (${revokedOrbitKeys.length})`
                : `Show revoked keys (${revokedOrbitKeys.length})`}
            </button>
            {showRevokedKeys && (
              <div style={{ display: "flex", flexDirection: "column", gap: "0.4rem", marginTop: "0.5rem" }}>
                {revokedOrbitKeys.map((ak) => (
                  <div
                    key={ak.key_id}
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      padding: "0.45rem 0.85rem",
                      background: "#0A0C10",
                      borderRadius: "6px",
                      border: "1px solid #1A1D26",
                      fontSize: "0.8rem",
                      opacity: 0.65,
                    }}
                  >
                    <span>
                      <strong>{ak.name}</strong>{" "}
                      <span className="mono" style={{ color: "#8F99AD" }}>
                        {ak.key_prefix}… (Revoked)
                      </span>
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}

        {/* 1-Click AI Setup Prompt & Tabs */}
        <div
          style={{
            padding: "1rem",
            background: "#0C0E13",
            borderRadius: "8px",
            border: "1px solid #1F232D",
            display: "flex",
            flexDirection: "column",
            gap: "0.75rem",
          }}
        >
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
            <div style={{ display: "flex", gap: "0.35rem", flexWrap: "wrap" }}>
              {(
                [
                  ["ai_prompt", "AI Prompt"],
                  ["mcp", "MCP (Claude / Cursor / VS Code)"],
                  ["python", "Python"],
                  ["typescript", "TypeScript"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setConnectTab(id)}
                  className="mono"
                  style={{
                    padding: "0.35rem 0.7rem",
                    fontSize: "0.75rem",
                    borderRadius: "5px",
                    border: "1px solid #1F232D",
                    background: connectTab === id ? "#F5F6F8" : "#08090C",
                    color: connectTab === id ? "#08090C" : "#B0B8C9",
                    cursor: "pointer",
                  }}
                >
                  {label}
                </button>
              ))}
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: "0.75rem" }}>
              {mintedSecret && (
                <label className="mono" style={{ fontSize: "0.72rem", display: "flex", alignItems: "center", gap: "0.35rem", color: "#B0B8C9" }}>
                  <input
                    type="checkbox"
                    checked={includeRealKeyInCopy}
                    onChange={(e) => setIncludeRealKeyInCopy(e.target.checked)}
                  />
                  Embed minted key
                </label>
              )}
              <button
                type="button"
                className="btn btn-primary"
                style={{ minHeight: 36, fontSize: "0.8rem" }}
                onClick={() => copyPrompt("prompt")}
              >
                {copiedLabel === "prompt" ? <Check size={14} /> : <Copy size={14} />}
                {copiedLabel === "prompt" ? "Copied!" : "Copy Setup Prompt for Cursor / Claude / Lovable"}
              </button>
            </div>
          </div>
          <pre
            className="mono"
            style={{
              margin: 0,
              padding: "0.85rem",
              background: "#08090C",
              borderRadius: "6px",
              border: "1px solid #1F232D",
              fontSize: "0.78rem",
              color: "#E5E7EB",
              overflowX: "auto",
            }}
          >
            {resolvePromptText()}
          </pre>
        </div>
      </section>
    </div>
  );
};
