import React, { useEffect, useState } from "react";
import {
  ArrowLeft,
  Check,
  ChevronDown,
  ChevronRight,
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
  ListProjectLogsResponse,
  NamedOrbitApiKey,
  NamedProviderKey,
  ParsedOrbitGatewayError,
  ProjectConnectKit,
  ProjectLogEntry,
  RoleRouteTarget,
} from "../lib/consoleApi";
import { ProjectDetailView, type ProjectMemoryItem } from "./ProjectDetailView";
import { ProjectKeysPanel } from "./ProjectKeysPanel";
import { ProjectLogsPanel } from "./ProjectLogsPanel";
import {
  ConsoleApiError,
  parseOrbitGatewayError,
  parseProjectRoutingConfig,
} from "../lib/consoleApi";
import { GatewayErrorJustificationCard } from "./GatewayErrorJustificationCard";
import {
  ProjectRoutingEditor,
  type RoleRouteDraftRow,
  draftRowsToRoleRoutes,
  roleRoutesToDraftRows,
  validateRoleRouteRows,
} from "./ProjectRoutingEditor";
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
    role_routes?: Record<string, RoleRouteTarget>;
    allow_model_override?: boolean;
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
      role_routes: Record<string, RoleRouteTarget>;
      allow_model_override: boolean;
      status: "active" | "paused";
    }>,
  ) => Promise<void>;
  onDeleteProject: (projectId: string) => Promise<void>;
  onCreateOrbitKey: (input: {
    name: string;
    project_id?: string | null;
    roles?: string[];
  }) => Promise<{ key: NamedOrbitApiKey; plaintext_key: string }>;
  onRenameOrbitKey: (keyId: string, name: string) => Promise<void>;
  onRevokeOrbitKey: (keyId: string) => Promise<void>;
  onRevealOrbitKey?: (keyId: string) => Promise<{ key_id: string; api_key: string; masked_key: string }>;
  onRotateOrbitKey?: (
    keyId: string,
    opts?: { revoke_old?: boolean; name?: string },
  ) => Promise<{ key: NamedOrbitApiKey; plaintext_key: string }>;
  onLoadProjectLogs?: (
    projectId: string,
    params?: { severity?: "all" | "critical" | "warning" | "info"; api_key_id?: string; search?: string; limit?: number },
  ) => Promise<ListProjectLogsResponse>;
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
  onUpsertProjectMemory?: (
    projectId: string,
    payload: { key: string; value: string; pinned?: boolean },
  ) => Promise<ProjectMemoryItem>;
  onDeleteProjectMemoryKey?: (
    projectId: string,
    key: string,
  ) => Promise<{ project_id: string; slug: string; key: string; deleted: boolean }>;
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
  onRevealOrbitKey,
  onRotateOrbitKey,
  onLoadProjectLogs,
  onLoadConnectKit: _onLoadConnectKit,
  onLoadProjectMemory,
  onClearProjectMemory,
  onUpsertProjectMemory,
  onDeleteProjectMemoryKey,
  onOpenRecharge,
}) => {
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [gatewayError, setGatewayError] = useState<ParsedOrbitGatewayError | null>(null);
  const [busy, setBusy] = useState(false);
  const [activeDetailProjId, setActiveDetailProjId] = useState<string | null>(null);
  const [activeDetailTab, setActiveDetailTab] = useState<"keys" | "memory" | "logs" | "settings">("keys");
  const [showGlobalKeys, setShowGlobalKeys] = useState(false);

  const [editingOrbitKeyId, setEditingOrbitKeyId] = useState<string | null>(null);
  const [editingOrbitKeyName, setEditingOrbitKeyName] = useState("");
  const [showRevokedKeys, setShowRevokedKeys] = useState(false);

  // Step 2: Project state (Budget defaults to Unlimited / null)
  const [showNewProj, setShowNewProj] = useState(false);

  // Close Create Project form cleanly on Escape key.
  useEffect(() => {
    if (!showNewProj) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setShowNewProj(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [showNewProj]);
  const [projName, setProjName] = useState("");
  const [projHasBudget, setProjHasBudget] = useState(false);
  const [projDailyUsd, setProjDailyUsd] = useState("");
  const [projProtection, setProjProtection] = useState(true);
  const [projPii, setProjPii] = useState("dpdp");
  const [projKeyScope, setProjKeyScope] = useState<"all" | "pin">("all");
  const [projPinnedKeyIds, setProjPinnedKeyIds] = useState<string[]>([]);
  const [projRoutingMode, setProjRoutingMode] = useState<"simple_auto_failover" | "advanced_role_routing">("simple_auto_failover");
  const [projRoleRows, setProjRoleRows] = useState<RoleRouteDraftRow[]>([]);
  const [projAllowModelOverride, setProjAllowModelOverride] = useState(false);
  const [projDefaultModel, setProjDefaultModel] = useState("");
  const [projFormErrors, setProjFormErrors] = useState<{ name?: string; daily?: string; routing?: string }>({});
  const [editingProjId, setEditingProjId] = useState<string | null>(null);
  const [editProjName, setEditProjName] = useState("");
  const [editProjHasBudget, setEditProjHasBudget] = useState(false);
  const [editProjCapUsd, setEditProjCapUsd] = useState("");
  const [editProjKeyScope, setEditProjKeyScope] = useState<"all" | "pin">("all");
  const [editProjPinnedKeyIds, setEditProjPinnedKeyIds] = useState<string[]>([]);
  const [editProjRoutingMode, setEditProjRoutingMode] = useState<"simple_auto_failover" | "advanced_role_routing">("simple_auto_failover");
  const [editProjRoleRows, setEditProjRoleRows] = useState<RoleRouteDraftRow[]>([]);
  const [editProjAllowModelOverride, setEditProjAllowModelOverride] = useState(false);
  const [editProjDefaultModel, setEditProjDefaultModel] = useState("");
  const [editProjRoutingError, setEditProjRoutingError] = useState<string | null>(null);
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
  const [logsDrawerProj, setLogsDrawerProj] = useState<ConsoleProject | null>(null);
  const [logsLoading, setLogsLoading] = useState(false);
  const [logsError, setLogsError] = useState<string | null>(null);
  const [projectLogs, setProjectLogs] = useState<ProjectLogEntry[]>([]);
  const [logsCriticalCount, setLogsCriticalCount] = useState(0);
  const [logsWarningCount, setLogsWarningCount] = useState(0);
  const [logsSeverity, setLogsSeverity] = useState<"all" | "critical" | "warning" | "info">("all");
  const [logsKeyFilter, setLogsKeyFilter] = useState("all");
  const [logsSearch, setLogsSearch] = useState("");
  const [criticalCountByProjId, setCriticalCountByProjId] = useState<Record<string, number>>({});
  const [keysDrawerProjId, setKeysDrawerProjId] = useState<string | null>(null);
  const [projectSearch, setProjectSearch] = useState("");
  const [selectedProjectId] = useState<string>("");
  const { pushToast } = useToast();

  // Step 3: ORBIT Key & Connect Kit
  const [orbitKeyName, setOrbitKeyName] = useState("Cursor Laptop");
  const [orbitKeyProjId, setOrbitKeyProjId] = useState("");
  const [mintedKeyScope, setMintedKeyScope] = useState<"locked" | "shared">("locked");
  const [connectKit] = useState<ProjectConnectKit | null>(null);
  const [connectTab, setConnectTab] = useState<"ai_prompt" | "mcp" | "python" | "typescript" | "handoff">("ai_prompt");
  const [copiedLabel, setCopiedLabel] = useState<string | null>(null);

  const providerKeys: NamedProviderKey[] = summary?.provider_keys ?? [];
  const projects: ConsoleProject[] = summary?.projects ?? [];
  const orbitKeys: NamedOrbitApiKey[] = summary?.api_keys ?? [];
  const activeOrbitKeys = orbitKeys.filter((k) => !k.revoked_at);
  const revokedOrbitKeys = orbitKeys.filter((k) => Boolean(k.revoked_at));

  async function runAction(fn: () => Promise<void>) {
    setErrorMsg(null);
    setGatewayError(null);
    setBusy(true);
    try {
      await fn();
    } catch (err) {
      if (err instanceof ConsoleApiError && err.gatewayError) {
        setGatewayError(err.gatewayError);
        return;
      }
      const parsedGw = parseOrbitGatewayError(err);
      if (parsedGw) {
        setGatewayError(parsedGw);
        return;
      }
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
    const errs: { name?: string; daily?: string; routing?: string } = {};
    if (!name) {
      errs.name = "Enter a project name.";
    }
    const dailyNano =
      projHasBudget && projDailyUsd.trim()
        ? Math.round(Number(projDailyUsd) * 1_000_000_000)
        : null;
    if (
      projHasBudget &&
      projDailyUsd.trim() &&
      (dailyNano === null || !Number.isFinite(dailyNano) || dailyNano < 0)
    ) {
      errs.daily = "Enter a valid non-negative USD cap.";
    }
    const routingErr = validateRoleRouteRows(
      projKeyScope,
      projPinnedKeyIds,
      projRoutingMode,
      projRoleRows,
    );
    if (routingErr) {
      errs.routing = routingErr;
    }
    setProjFormErrors(errs);
    if (errs.name || errs.daily || errs.routing) return;
    const slug = name
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .slice(0, 48) || "my-project";
    await runAction(async () => {
      await onCreateProject({
        slug,
        name,
        daily_budget_nano_usd: projHasBudget ? dailyNano : null,
        protection_enabled: projProtection,
        pii_preset_override: advancedMode ? projPii : null,
        routing_mode: projRoutingMode,
        pinned_provider_key_ids:
          projKeyScope === "pin" && projPinnedKeyIds.length > 0 ? projPinnedKeyIds : null,
        default_model: projDefaultModel.trim() || null,
        role_routes: draftRowsToRoleRoutes(projRoleRows),
        allow_model_override: projKeyScope === "pin" ? projAllowModelOverride : false,
      });
      setProjName("");
      setProjHasBudget(false);
      setProjDailyUsd("");
      setProjKeyScope("all");
      setProjPinnedKeyIds([]);
      setProjRoutingMode("simple_auto_failover");
      setProjRoleRows([]);
      setProjAllowModelOverride(false);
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

  async function fetchProjectLogs(
    proj: ConsoleProject,
    sev: "all" | "critical" | "warning" | "info",
    keyId: string,
    search: string,
  ) {
    if (!onLoadProjectLogs) return;
    setLogsLoading(true);
    setLogsError(null);
    try {
      const res = await onLoadProjectLogs(proj.project_id, {
        severity: sev,
        api_key_id: keyId,
        search,
        limit: 100,
      });
      setProjectLogs(res.logs ?? []);
      setLogsCriticalCount(res.critical_count ?? 0);
      setLogsWarningCount(res.warning_count ?? 0);
      setCriticalCountByProjId((prev) => ({ ...prev, [proj.project_id]: res.critical_count ?? 0 }));
    } catch (err) {
      setLogsError(err instanceof Error ? err.message : "Failed to load project logs");
    } finally {
      setLogsLoading(false);
    }
  }

  async function openLogsDrawer(proj: ConsoleProject) {
    setLogsDrawerProj(proj);
    setLogsSeverity("all");
    setLogsKeyFilter("all");
    setLogsSearch("");
    await fetchProjectLogs(proj, "all", "all", "");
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
    const targetPid = orbitKeyProjId || projects[0]?.project_id || null;
    if (!targetPid) {
      pushToast({
        title: "Create a project first — API keys must be scoped to a project.",
        variant: "error",
      });
      return;
    }
    await runAction(async () => {
      await onCreateOrbitKey({
        name: orbitKeyName.trim() || "My Agent Key",
        project_id: targetPid,
      });
      setMintedKeyScope("locked");
      setOrbitKeyName("");
      pushToast({
        title: "Key created — click Copy Key anytime to copy the full secret",
        variant: "success",
      });
    });
  }

  function resolvePromptText(): string {
    const activeProj = projects.find((p) => p.project_id === selectedProjectId) ?? projects[0];
    const projSlug = activeProj?.slug ?? "my-project";
    const keyToken = "$ORBIT_API_KEY";
    const useSharedHeader = mintedKeyScope === "shared";
    const routingCfg = parseProjectRoutingConfig(activeProj?.routing_config_json);
    const configuredRoles = Object.keys(routingCfg.role_routes);

    const origin =
      typeof window !== "undefined" ? window.location.origin : "https://api.orbit.dev";
    const apiBase = (connectKit?.api_base_url || `${origin}/v1`).replace(/\/+$/, "");
    const mcpUrl = connectKit?.mcp_url || `${origin}/api/mcp`;
    if (connectTab === "handoff") {
      return `// 2-Step Handoff (Key 1 Research -> Key 2 Coder)\n` +
        `# Python (OpenAI SDK drop-in)\n` +
        `import os\n` +
        `from openai import OpenAI\n\n` +
        `client = OpenAI(base_url="${apiBase}", api_key=os.environ["ORBIT_API_KEY"]${useSharedHeader ? `, default_headers={"X-Orbit-Project": "${projSlug}"}` : ""})\n\n` +
        `# Call 1: Researcher\n` +
        `r1 = client.chat.completions.with_raw_response.create(\n` +
        `    model="${activeProj?.default_model || "gemini-4-neon"}",\n` +
        `    extra_headers={"X-Orbit-Role": "researcher"},\n` +
        `    messages=[{"role": "user", "content": "Audit this module and list findings."}],\n` +
        `)\n` +
        `run_1_id = r1.headers["x-orbit-run-id"]\n\n` +
        `# Call 2: Coder (automatically receives Call 1 summary & taint carryover)\n` +
        `r2 = client.chat.completions.create(\n` +
        `    model="${activeProj?.default_model || "gpt-6.2-sol"}",\n` +
        `    extra_headers={"X-Orbit-Role": "coder", "X-Orbit-Context-From": run_1_id},\n` +
        `    messages=[{"role": "user", "content": "Implement the fix based on the research findings."}],\n` +
        `)\n\n` +
        `// TypeScript\n` +
        `const call1 = await orbit.chat.completions.create({\n` +
        `  model: "${activeProj?.default_model || "gemini-4-neon"}",\n` +
        `  messages: [{ role: "user", content: "Audit this module and list findings." }],\n` +
        `}, { headers: { "X-Orbit-Role": "researcher"${useSharedHeader ? `, "X-Orbit-Project": "${projSlug}"` : ""} } }).withResponse();\n` +
        `const run1Id = call1.response.headers.get("x-orbit-run-id") ?? "";\n` +
        `const call2 = await orbit.chat.completions.create({\n` +
        `  model: "${activeProj?.default_model || "gpt-6.2-sol"}",\n` +
        `  messages: [{ role: "user", content: "Implement the fix." }],\n` +
        `}, { headers: { "X-Orbit-Role": "coder", "X-Orbit-Context-From": run1Id${useSharedHeader ? `, "X-Orbit-Project": "${projSlug}"` : ""} } });`;
    }
    if (connectTab === "ai_prompt") {
      const rolesBlock =
        configuredRoles.length > 0
          ? `\n- Configured X-Orbit-Role routes: ${configuredRoles.join(", ")}`
          : "";
      const basePrompt = connectKit?.prompt
        ? connectKit.prompt
        : `Connect this project to ORBIT so my AI agents never crash, loop, or overspend:\n- Base URL: ${apiBase}\n- API Key: ${keyToken}${useSharedHeader ? `\n- Header: X-Orbit-Project: ${projSlug}` : "\n- Key is locked to this project (no X-Orbit-Project header required)"}\nKeep all existing OpenAI/Anthropic SDK calls working with zero provider keys in client code.`;
      return `${basePrompt}${rolesBlock}\n- For multi-step Key 1 -> Key 2 handoffs, pass x-orbit-run-id from Call 1 into Call 2 via X-Orbit-Context-From.`;
    }
    if (connectTab === "mcp") {
      const headers: Record<string, string> = { Authorization: `Bearer ${keyToken}` };
      if (useSharedHeader) headers["X-Orbit-Project"] = projSlug;
      return JSON.stringify(
        {
          mcpServers: {
            orbit: {
              type: "streamable-http",
              url: mcpUrl,
              headers,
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
      const headerLine = useSharedHeader
        ? `,\n    default_headers={"X-Orbit-Project": "${projSlug}"}`
        : "";
      return `from openai import OpenAI${modelComment}\n\nclient = OpenAI(\n    base_url="${apiBase}",\n    api_key="${keyToken}"${headerLine},\n)`;
    }
    const tsModelComment = activeProj?.default_model
      ? `\n// Default model: ${activeProj.default_model}`
      : "";
    const tsHeaderLine = useSharedHeader
      ? `,\n  defaultHeaders: { "X-Orbit-Project": "${projSlug}" }`
      : "";
    return `import OpenAI from "openai";${tsModelComment}\n\nconst client = new OpenAI({\n  baseURL: "${apiBase}",\n  apiKey: "${keyToken}"${tsHeaderLine},\n});`;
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

      {gatewayError && (
        <GatewayErrorJustificationCard
          error={gatewayError}
          onDismiss={() => setGatewayError(null)}
        />
      )}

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
            data-testid="create-project-form"
            style={{
              position: "relative",
              display: "grid",
              gridTemplateColumns: "repeat(auto-fit, minmax(180px, 1fr))",
              gap: "0.75rem",
              padding: "1rem",
              background: "#0C0E13",
              borderRadius: "8px",
              border: "1px solid #1F232D",
            }}
          >
            {projects.length > 0 && (
              <button
                type="button"
                className="btn"
                aria-label="Close create project form"
                onClick={() => setShowNewProj(false)}
                style={{
                  position: "absolute",
                  top: "0.65rem",
                  right: "0.65rem",
                  minHeight: 28,
                  padding: "0 0.45rem",
                }}
              >
                <X size={14} />
              </button>
            )}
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
            <div style={{ display: "flex", flexDirection: "column", gap: "0.4rem", fontSize: "0.8rem" }}>
              <label style={{ display: "inline-flex", alignItems: "center", gap: "0.45rem", cursor: "pointer" }}>
                <input
                  type="checkbox"
                  checked={projHasBudget}
                  onChange={(e) => {
                    const checked = e.target.checked;
                    setProjHasBudget(checked);
                    if (!checked) {
                      setProjDailyUsd("");
                      if (projFormErrors.daily) setProjFormErrors((p) => ({ ...p, daily: undefined }));
                    }
                  }}
                />
                Set optional daily spend limit
              </label>
              {projHasBudget ? (
                <input
                  type="number"
                  step="0.5"
                  min="0"
                  placeholder="USD / day (e.g. 10)"
                  aria-label="Daily spend limit in USD"
                  value={projDailyUsd}
                  aria-invalid={Boolean(projFormErrors.daily)}
                  aria-describedby={projFormErrors.daily ? "proj-daily-error" : undefined}
                  onChange={(e) => {
                    setProjDailyUsd(e.target.value);
                    if (projFormErrors.daily) setProjFormErrors((p) => ({ ...p, daily: undefined }));
                  }}
                  className="input"
                />
              ) : (
                <span className="mono" style={{ fontSize: "0.74rem", color: "#34D399" }}>
                  No limit (Unlimited) — wallet &amp; loop guard still active
                </span>
              )}
              {projFormErrors.daily ? (
                <p id="proj-daily-error" className="field-error">
                  {projFormErrors.daily}
                </p>
              ) : null}
            </div>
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
            <ProjectRoutingEditor
              idPrefix="new-proj"
              providerKeys={providerKeys}
              keyScope={projKeyScope}
              onKeyScopeChange={setProjKeyScope}
              pinnedKeyIds={projPinnedKeyIds}
              onPinnedKeyIdsChange={setProjPinnedKeyIds}
              routingMode={projRoutingMode}
              onRoutingModeChange={setProjRoutingMode}
              roleRows={projRoleRows}
              onRoleRowsChange={setProjRoleRows}
              allowModelOverride={projAllowModelOverride}
              onAllowModelOverrideChange={setProjAllowModelOverride}
              validationError={projFormErrors.routing}
            />
            <div style={{ display: "flex", alignItems: "flex-end", gap: "0.5rem", flexWrap: "wrap" }}>
              {projects.length > 0 && (
                <button
                  type="button"
                  className="btn"
                  onClick={() => setShowNewProj(false)}
                >
                  <ArrowLeft size={14} /> Back / Cancel
                </button>
              )}
              <button type="submit" className="btn btn-primary" disabled={busy}>
                Create Project
              </button>
            </div>
          </form>
        )}

        {activeDetailProjId && projects.some((p) => p.project_id === activeDetailProjId) ? (
          (() => {
            const detailProj = projects.find((p) => p.project_id === activeDetailProjId)!;
            const detailKeys = orbitKeys.filter((k) => k.project_id === detailProj.project_id);
            const origin =
              typeof window !== "undefined" ? window.location.origin : "https://api.orbit.dev";
            return (
              <ProjectDetailView
                project={detailProj}
                providerKeys={providerKeys}
                projectKeys={detailKeys}
                apiBaseUrl={`${origin}/api/v1`}
                mcpUrl={`${origin}/api/mcp`}
                criticalCount={criticalCountByProjId[detailProj.project_id] ?? 0}
                initialTab={activeDetailTab}
                busy={busy}
                onBack={() => setActiveDetailProjId(null)}
                onGenerateKey={async (pid, name) => {
                  const res = await onCreateOrbitKey({ name, project_id: pid, roles: ["operator"] });
                  pushToast({
                    title: "Key created — click Copy Key anytime to copy the full secret",
                    variant: "success",
                  });
                  return res;
                }}
                onRevealKey={async (kid) => {
                  if (!onRevealOrbitKey) throw new Error("Key reveal not available");
                  const r = await onRevealOrbitKey(kid);
                  return r.api_key;
                }}
                onRevokeKey={onRevokeOrbitKey}
                onRotateKey={async (kid) => {
                  if (!onRotateOrbitKey) throw new Error("Key rotation not available");
                  await onRotateOrbitKey(kid, { revoke_old: true });
                }}
                onLoadMemory={async (pid) => {
                  if (!onLoadProjectMemory) return { entries: [], total_count: 0 };
                  return onLoadProjectMemory(pid);
                }}
                onUpsertMemory={async (pid, payload) => {
                  if (!onUpsertProjectMemory) throw new Error("Memory write not available");
                  await onUpsertProjectMemory(pid, payload);
                }}
                onDeleteMemoryKey={async (pid, key) => {
                  if (!onDeleteProjectMemoryKey) throw new Error("Memory delete not available");
                  await onDeleteProjectMemoryKey(pid, key);
                }}
                onClearMemory={async (pid) => {
                  if (!onClearProjectMemory) return;
                  await onClearProjectMemory(pid);
                }}
                onLoadLogs={async (pid, params) => {
                  if (!onLoadProjectLogs) {
                    return { logs: [], critical_count: 0, warning_count: 0 };
                  }
                  const res = await onLoadProjectLogs(pid, {
                    ...params,
                    severity: params?.severity as "all" | "critical" | "warning" | "info" | undefined,
                  });
                  setCriticalCountByProjId((prev) => ({
                    ...prev,
                    [pid]: res.critical_count ?? 0,
                  }));
                  return res;
                }}
                onUpdateProject={async (pid, patch) => {
                  await onUpdateProject(pid, patch);
                }}
                onDeleteProject={async (pid) => {
                  await onDeleteProject(pid);
                  setActiveDetailProjId(null);
                }}
                onNotify={(title, variant) => pushToast({ title, variant: variant ?? "success" })}
              />
            );
          })()
        ) : projects.length > 0 && (() => {
          const q = projectSearch.trim().toLowerCase();
          const filteredProjects = q
            ? projects.filter(
                (p) =>
                  p.name.toLowerCase().includes(q) ||
                  p.slug.toLowerCase().includes(q),
              )
            : projects;
          return (
          <div style={{ display: "flex", flexDirection: "column", gap: "0.75rem" }}>
            <input
              type="search"
              className="input"
              aria-label="Filter projects by name or slug"
              placeholder="Filter projects by name or slug..."
              value={projectSearch}
              onChange={(e) => setProjectSearch(e.target.value)}
              style={{ maxWidth: 340, minHeight: 36, fontSize: "0.84rem" }}
            />
            {filteredProjects.length === 0 ? (
              <div style={{ padding: "0.9rem", borderRadius: "8px", border: "1px dashed #2A2F3D", color: "#8F99AD", fontSize: "0.84rem" }}>
                No projects match "{projectSearch}".
              </div>
            ) : (
            <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(280px, 1fr))", gap: "0.75rem" }}>
            {filteredProjects.map((p) => {
              const memCount = memoryCountsByProjId[p.project_id];
              return (
              <div
                key={p.project_id}
                role="button"
                tabIndex={0}
                onClick={() => setActiveDetailProjId(p.project_id)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    setActiveDetailProjId(p.project_id);
                  }
                }}
                style={{
                  padding: "0.85rem",
                  background: "#0C0E13",
                  borderRadius: "8px",
                  border: "1px solid #1F232D",
                  display: "flex",
                  flexDirection: "column",
                  gap: "0.5rem",
                  cursor: "pointer",
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <div>
                    <div style={{ fontWeight: 600 }}>{p.name}</div>
                    <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
                      slug: {p.slug} · <span style={{ color: "#E5A95C" }}>Open Project →</span>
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
                    : "Unlimited"}
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: "0.35rem", fontSize: "0.72rem" }}>
                  <span
                    className="mono"
                    style={{
                      padding: "0.14rem 0.45rem",
                      borderRadius: "4px",
                      background:
                        p.daily_budget_nano_usd == null
                          ? "rgba(16, 185, 129, 0.08)"
                          : "rgba(244, 234, 213, 0.06)",
                      border:
                        p.daily_budget_nano_usd == null
                          ? "1px solid rgba(16, 185, 129, 0.28)"
                          : "1px solid rgba(244, 234, 213, 0.14)",
                      color: p.daily_budget_nano_usd == null ? "#34D399" : "#D1D5DB",
                    }}
                  >
                    {p.daily_budget_nano_usd != null
                      ? `${formatMoney(p.daily_budget_nano_usd, unit, inrPerUsd)}/day`
                      : "Unlimited"}
                  </span>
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
                      ? `${p.pinned_provider_key_ids.length} of ${providerKeys.length} keys pinned`
                      : "All keys"}
                  </span>
                  {(() => {
                    const cfg = parseProjectRoutingConfig(p.routing_config_json);
                    const roleNames = Object.keys(cfg.role_routes);
                    const isRoleMode = p.routing_mode === "advanced_role_routing";
                    return (
                      <span
                        className="mono"
                        style={{
                          padding: "0.14rem 0.45rem",
                          borderRadius: "4px",
                          background: isRoleMode
                            ? "rgba(229, 152, 75, 0.12)"
                            : "rgba(244, 234, 213, 0.06)",
                          border: isRoleMode
                            ? "1px solid rgba(229, 152, 75, 0.3)"
                            : "1px solid rgba(244, 234, 213, 0.12)",
                          color: isRoleMode ? "#E5984B" : "#D1D5DB",
                        }}
                      >
                        {isRoleMode
                          ? `Role Routing${roleNames.length > 0 ? `: ${roleNames.join(", ")}` : ""}`
                          : "Auto-Failover"}
                      </span>
                    );
                  })()}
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
                      const nano =
                        editProjHasBudget && raw
                          ? Math.round(Number(raw) * 1_000_000_000)
                          : null;
                      if (nano !== null && (!Number.isFinite(nano) || nano < 0)) return;
                      const rErr = validateRoleRouteRows(
                        editProjKeyScope,
                        editProjPinnedKeyIds,
                        editProjRoutingMode,
                        editProjRoleRows,
                      );
                      setEditProjRoutingError(rErr);
                      if (rErr) return;
                      void runAction(async () => {
                        await onUpdateProject(p.project_id, {
                          name: editProjName.trim() || p.name,
                          daily_budget_nano_usd: editProjHasBudget ? nano : null,
                          routing_mode: editProjRoutingMode,
                          pinned_provider_key_ids:
                            editProjKeyScope === "pin" && editProjPinnedKeyIds.length > 0
                              ? editProjPinnedKeyIds
                              : null,
                          default_model: editProjDefaultModel.trim() || null,
                          role_routes: draftRowsToRoleRoutes(editProjRoleRows),
                          allow_model_override:
                            editProjKeyScope === "pin" ? editProjAllowModelOverride : false,
                        });
                        setEditingProjId(null);
                      });
                    }}
                    onClick={(e) => e.stopPropagation()}
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: "0.55rem",
                      padding: "0.7rem",
                      background: "#08090C",
                      borderRadius: "6px",
                      border: "1px solid rgba(244, 234, 213, 0.12)",
                      marginTop: "0.25rem",
                    }}
                  >
                    <div style={{ display: "flex", gap: "0.4rem", flexWrap: "wrap" }}>
                      <input
                        type="text"
                        aria-label="Edit project name"
                        placeholder="Project name"
                        value={editProjName}
                        onChange={(e) => setEditProjName(e.target.value)}
                        className="input"
                        style={{ minHeight: 32, flex: 1, minWidth: 140, padding: "4px 8px", fontSize: 12 }}
                      />
                      <input
                        type="text"
                        aria-label="Edit default model"
                        placeholder="Default model (optional)"
                        value={editProjDefaultModel}
                        onChange={(e) => setEditProjDefaultModel(e.target.value)}
                        className="input mono"
                        style={{ minHeight: 32, flex: 1, minWidth: 140, padding: "4px 8px", fontSize: 12 }}
                      />
                    </div>
                    <div style={{ display: "flex", alignItems: "center", gap: "0.6rem", flexWrap: "wrap", fontSize: "0.76rem" }}>
                      <label style={{ display: "inline-flex", alignItems: "center", gap: "0.35rem", cursor: "pointer" }}>
                        <input
                          type="checkbox"
                          checked={editProjHasBudget}
                          onChange={(e) => {
                            const checked = e.target.checked;
                            setEditProjHasBudget(checked);
                            if (!checked) setEditProjCapUsd("");
                          }}
                        />
                        Set optional daily spend limit
                      </label>
                      {editProjHasBudget ? (
                        <input
                          type="number"
                          step="0.01"
                          min="0"
                          aria-label="Edit daily spend limit in USD"
                          placeholder="USD/day"
                          value={editProjCapUsd}
                          onChange={(e) => setEditProjCapUsd(e.target.value)}
                          className="input mono"
                          style={{ minHeight: 30, width: 120, padding: "3px 8px", fontSize: 12 }}
                        />
                      ) : (
                        <span className="mono" style={{ color: "#34D399", fontSize: "0.72rem" }}>
                          Unlimited
                        </span>
                      )}
                    </div>
                    <ProjectRoutingEditor
                      idPrefix={`edit-proj-${p.project_id}`}
                      providerKeys={providerKeys}
                      keyScope={editProjKeyScope}
                      onKeyScopeChange={setEditProjKeyScope}
                      pinnedKeyIds={editProjPinnedKeyIds}
                      onPinnedKeyIdsChange={setEditProjPinnedKeyIds}
                      routingMode={editProjRoutingMode}
                      onRoutingModeChange={setEditProjRoutingMode}
                      roleRows={editProjRoleRows}
                      onRoleRowsChange={setEditProjRoleRows}
                      allowModelOverride={editProjAllowModelOverride}
                      onAllowModelOverrideChange={setEditProjAllowModelOverride}
                      defaultExpanded={editProjKeyScope === "pin" || editProjRoutingMode === "advanced_role_routing"}
                      validationError={editProjRoutingError}
                    />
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
                    onClick={(e) => {
                      e.stopPropagation();
                      setKeysDrawerProjId((cur) => (cur === p.project_id ? null : p.project_id));
                    }}
                  >
                    Keys &amp; Connect
                  </button>
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 32, padding: "0 0.6rem", fontSize: "0.76rem", display: "inline-flex", alignItems: "center", gap: "0.35rem" }}
                    onClick={(e) => {
                      e.stopPropagation();
                      void openLogsDrawer(p);
                    }}
                  >
                    Logs
                    {(criticalCountByProjId[p.project_id] ?? 0) > 0 && (
                      <span
                        className="mono"
                        style={{
                          fontSize: "0.66rem",
                          padding: "0.08rem 0.38rem",
                          borderRadius: "999px",
                          background: "#EF4444",
                          color: "#FFFFFF",
                          fontWeight: 700,
                        }}
                      >
                        {criticalCountByProjId[p.project_id]} Critical
                      </span>
                    )}
                  </button>
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 32, padding: "0 0.6rem", fontSize: "0.76rem" }}
                    onClick={(e) => {
                      e.stopPropagation();
                      void openMemoryDrawer(p);
                    }}
                  >
                    <Database size={12} /> Memory
                  </button>
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 32, padding: "0 0.6rem", fontSize: "0.76rem" }}
                    onClick={(e) => {
                      e.stopPropagation();
                      const cfg = parseProjectRoutingConfig(p.routing_config_json);
                      setEditingProjId(p.project_id);
                      setEditProjName(p.name);
                      setEditProjHasBudget(p.daily_budget_nano_usd != null);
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
                      setEditProjRoutingMode(
                        p.routing_mode === "advanced_role_routing"
                          ? "advanced_role_routing"
                          : "simple_auto_failover",
                      );
                      setEditProjRoleRows(roleRoutesToDraftRows(cfg.role_routes));
                      setEditProjAllowModelOverride(cfg.allow_model_override);
                      setEditProjDefaultModel(p.default_model ?? "");
                      setEditProjRoutingError(null);
                    }}
                  >
                    Edit Project
                  </button>
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 32, padding: "0 0.6rem", fontSize: "0.76rem" }}
                    onClick={(e) => {
                      e.stopPropagation();
                      void runAction(() =>
                        onUpdateProject(p.project_id, {
                          status: p.status === "paused" ? "active" : "paused",
                        }),
                      );
                    }}
                  >
                    {p.status === "paused" ? "Resume Project" : "Pause Project"}
                  </button>
                  <button
                    type="button"
                    className="btn"
                    style={{
                      minHeight: 32,
                      padding: "0 0.6rem",
                      fontSize: "0.76rem",
                      borderColor: "rgba(248, 113, 113, 0.4)",
                      color: "#FCA5A5",
                    }}
                    onClick={(e) => {
                      e.stopPropagation();
                      setActiveDetailTab("settings");
                      setActiveDetailProjId(p.project_id);
                    }}
                  >
                    <Trash2 size={13} /> Delete
                  </button>
                </div>
                {keysDrawerProjId === p.project_id && (
                  <ProjectKeysPanel
                    project={p}
                    keys={orbitKeys.filter((k) => k.project_id === p.project_id)}
                    apiBaseUrl={`${typeof window !== "undefined" ? window.location.origin : "https://api.orbit.dev"}/v1`}
                    mcpUrl={`${typeof window !== "undefined" ? window.location.origin : "https://app.orbitkernel.dev"}/api/mcp`}
                    busy={busy}
                    onGenerateKey={async (pid, name) => {
                      const res = await onCreateOrbitKey({ name, project_id: pid, roles: ["operator"] });
                      pushToast({
                        title: "Key created — click Copy Key anytime to copy the full secret",
                        variant: "success",
                      });
                      return res;
                    }}
                    onRevealKey={async (kid) => {
                      if (!onRevealOrbitKey) throw new Error("Key reveal unavailable");
                      const res = await onRevealOrbitKey(kid);
                      return res.api_key;
                    }}
                    onRevokeKey={async (kid) => {
                      await runAction(() => onRevokeOrbitKey(kid));
                      pushToast({ title: "API key revoked", variant: "success" });
                    }}
                    onRotateKey={async (kid) => {
                      if (!onRotateOrbitKey) return;
                      await runAction(async () => {
                        await onRotateOrbitKey(kid, { revoke_old: true });
                        pushToast({ title: "Key rotated (old key revoked)", variant: "success" });
                      });
                    }}
                    onNotify={(title, variant) => pushToast({ title, variant: variant ?? "success" })}
                  />
                )}
              </div>
              );
            })}
            </div>
            )}
          </div>
          );
        })()}
      </section>

      {logsDrawerProj && (
        <ProjectLogsPanel
          project={logsDrawerProj}
          projectKeys={orbitKeys.filter((k) => k.project_id === logsDrawerProj.project_id)}
          logs={projectLogs}
          criticalCount={logsCriticalCount}
          warningCount={logsWarningCount}
          loading={logsLoading}
          error={logsError}
          severityFilter={logsSeverity}
          apiKeyFilter={logsKeyFilter}
          searchQuery={logsSearch}
          onSeverityChange={(sev) => {
            setLogsSeverity(sev);
            void fetchProjectLogs(logsDrawerProj, sev, logsKeyFilter, logsSearch);
          }}
          onApiKeyFilterChange={(kid) => {
            setLogsKeyFilter(kid);
            void fetchProjectLogs(logsDrawerProj, logsSeverity, kid, logsSearch);
          }}
          onSearchChange={(q) => {
            setLogsSearch(q);
            void fetchProjectLogs(logsDrawerProj, logsSeverity, logsKeyFilter, q);
          }}
          onRefresh={() => void fetchProjectLogs(logsDrawerProj, logsSeverity, logsKeyFilter, logsSearch)}
          onClose={() => setLogsDrawerProj(null)}
        />
      )}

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
          style={{ display: "flex", flexDirection: "column", gap: "0.65rem" }}
        >
          <div style={{ display: "flex", gap: "0.65rem", flexWrap: "wrap", alignItems: "center" }}>
            <input
              type="text"
              required
              placeholder="Key name (e.g. Cursor Laptop)"
              value={orbitKeyName}
              onChange={(e) => setOrbitKeyName(e.target.value)}
              className="input"
              style={{ maxWidth: 260 }}
            />
            {projects.length > 0 && (
              <select
                aria-label="Project for locked API key"
                value={orbitKeyProjId || projects[0]?.project_id || ""}
                onChange={(e) => setOrbitKeyProjId(e.target.value)}
                className="input"
                style={{ maxWidth: 220 }}
              >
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
          </div>
          <div style={{ fontSize: "0.76rem", color: "#8B95A5" }}>
            All ORBIT API keys are strictly locked to a single project (<code className="mono">orb_proj_...</code>).
          </div>
        </form>

        {/* Raw plaintext keys are NEVER rendered in the DOM; use Copy Key via /reveal. */}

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
          (() => {
            const projScopedKeys = activeOrbitKeys.filter((k) => Boolean(k.project_id));
            const globalWsKeys = activeOrbitKeys.filter((k) => !k.project_id);
            const renderKeyRow = (ak: NamedOrbitApiKey) => {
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
                      {ak.masked_key || `${ak.key_prefix}••••••••`}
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
                      {pinnedProj ? `Locked: ${pinnedProj.slug}` : "Workspace-Wide"}
                    </span>
                  </div>
                  <div style={{ display: "flex", gap: "0.4rem", flexWrap: "wrap", alignItems: "center" }}>
                    {ak.retrievable && onRevealOrbitKey && (
                      <button
                        type="button"
                        className="btn"
                        style={{ minHeight: 30, padding: "0 0.55rem", fontSize: "0.75rem" }}
                        onClick={() =>
                          runAction(async () => {
                            const r = await onRevealOrbitKey(ak.key_id);
                            await navigator.clipboard.writeText(r.api_key);
                            pushToast({ title: "Full key copied", variant: "success" });
                          })
                        }
                      >
                        <Copy size={12} /> Copy Key
                      </button>
                    )}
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
            };
            return (
              <div style={{ display: "flex", flexDirection: "column", gap: "0.65rem" }}>
                {projScopedKeys.length > 0 && (
                  <div style={{ display: "flex", flexDirection: "column", gap: "0.45rem" }}>
                    {projScopedKeys.map(renderKeyRow)}
                  </div>
                )}
                {globalWsKeys.length > 0 && (
                  <div
                    data-testid="global-keys-accordion"
                    style={{
                      border: "1px solid rgba(244, 234, 213, 0.12)",
                      borderRadius: "8px",
                      background: "#08090C",
                      overflow: "hidden",
                    }}
                  >
                    <button
                      type="button"
                      aria-expanded={showGlobalKeys}
                      onClick={() => setShowGlobalKeys((v) => !v)}
                      style={{
                        width: "100%",
                        display: "flex",
                        justifyContent: "space-between",
                        alignItems: "center",
                        padding: "0.65rem 0.85rem",
                        background: "transparent",
                        border: 0,
                        color: "#B0B8C9",
                        fontSize: "0.8rem",
                        fontWeight: 600,
                        cursor: "pointer",
                      }}
                    >
                      <span style={{ display: "inline-flex", alignItems: "center", gap: "0.4rem" }}>
                        {showGlobalKeys ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                        Advanced: Global Workspace Keys (Multi-Project)
                      </span>
                      <span className="mono" style={{ fontSize: "0.72rem", color: "#8B95A5" }}>
                        {globalWsKeys.length} {globalWsKeys.length === 1 ? "key" : "keys"}
                      </span>
                    </button>
                    {showGlobalKeys && (
                      <div style={{ padding: "0 0.85rem 0.85rem", display: "flex", flexDirection: "column", gap: "0.45rem" }}>
                        <p style={{ margin: "0 0 0.25rem", fontSize: "0.75rem", color: "#E5A95C" }}>
                          Global keys (<code>orb_ws_...</code>) require <code>X-Orbit-Project</code> and can access every project in this workspace.
                        </p>
                        {globalWsKeys.map(renderKeyRow)}
                      </div>
                    )}
                  </div>
                )}
              </div>
            );
          })()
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
                  ["ai_prompt", "AI Setup Prompt"],
                  ["handoff", "2-Step Handoff (Key 1 → Key 2)"],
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
