import React, { useEffect, useMemo, useState } from "react";
import {
  Brain,
  Check,
  Copy,
  Info,
  KeyRound,
  PauseCircle,
  PlayCircle,
  Plus,
  Route,
  ScrollText,
  Settings,
  ShieldAlert,
  ShieldCheck,
  Trash2,
  X,
} from "lucide-react";
import {
  parseProjectRoutingConfig,
  type ConsoleProject,
  type GatewayRunRecord,
  type NamedOrbitApiKey,
  type NamedProviderKey,
  type ProjectLogEntry,
  type RoleRouteTarget,
} from "../lib/consoleApi";
import {
  COMPLIANCE_EXPLAINERS,
  COMPLIANCE_PRESETS,
  COMPLIANCE_PRESET_MAP,
  type PiiPresetId,
} from "../lib/complianceCatalog";
import { ActionMenu } from "./ActionMenu";
import { ConfirmActionModal } from "./ConfirmActionModal";
import { GatewayHandoffRunsPanel } from "./GatewayHandoffRunsPanel";
import {
  ProjectKeysPanel,
  resolveGatewayBaseUrl,
  type ProjectConnectionTestResult,
} from "./ProjectKeysPanel";
import { ProjectLogsPanel } from "./ProjectLogsPanel";
import {
  draftRowsToRoleRoutes,
  ProjectRoutingEditor,
  roleRoutesToDraftRows,
  validateRoleRouteRows,
  type RoleRouteDraftRow,
} from "./ProjectRoutingEditor";

export type ProjectDetailTab = "keys" | "routing" | "guardrails" | "logs" | "memory" | "settings";

export interface ProjectMemoryItem {
  scope: string;
  scope_id: string;
  key: string;
  summary?: string | null;
  value_preview?: string | null;
  version?: number | null;
  tags: string[];
  updated_at: string;
}

export interface ProjectUpdatePayload {
  name?: string;
  daily_budget_nano_usd?: number | null;
  protection_enabled?: boolean;
  pii_preset_override?: string | null;
  default_model?: string | null;
  routing_mode?: "simple_auto_failover" | "advanced_role_routing";
  pinned_provider_key_ids?: string[] | null;
  role_routes?: Record<string, RoleRouteTarget>;
  allow_model_override?: boolean;
  status?: "active" | "paused";
}

export interface ProjectDetailViewProps {
  project: ConsoleProject;
  providerKeys: NamedProviderKey[];
  projectKeys: NamedOrbitApiKey[];
  apiBaseUrl: string;
  mcpUrl: string;
  criticalCount: number;
  initialTab?: ProjectDetailTab;
  busy?: boolean;
  gatewayRuns?: GatewayRunRecord[];
  workspaceGuardrailLabel?: string;
  onBack: () => void;
  onOpenLiveRuns?: () => void;
  onTestConnection?: (projectId: string) => Promise<ProjectConnectionTestResult>;
  onLoadGatewayRuns?: (projectId: string) => Promise<GatewayRunRecord[]>;
  onGenerateKey: (projectId: string, name: string) => Promise<void | { plaintext_key?: string }>;
  onRevealKey: (keyId: string) => Promise<string>;
  onRevokeKey: (keyId: string) => Promise<void>;
  onRotateKey: (keyId: string) => Promise<void>;
  onLoadMemory: (projectId: string) => Promise<{ entries: ProjectMemoryItem[]; total_count: number }>;
  onUpsertMemory: (
    projectId: string,
    payload: { key: string; value: string; pinned?: boolean },
  ) => Promise<void>;
  onDeleteMemoryKey: (projectId: string, key: string) => Promise<void>;
  onClearMemory: (projectId: string) => Promise<void>;
  onLoadLogs: (
    projectId: string,
    params?: { severity?: string; api_key_id?: string; search?: string; limit?: number },
  ) => Promise<{
    logs: ProjectLogEntry[];
    critical_count: number;
    warning_count: number;
  }>;
  onUpdateProject: (projectId: string, payload: ProjectUpdatePayload) => Promise<void>;
  onDeleteProject: (projectId: string, force?: boolean) => Promise<void>;
  onNotify?: (title: string, variant?: "success" | "error") => void;
}

const DAILY_CAP_CHIPS = [
  { label: "$5", value: "5" },
  { label: "$25", value: "25" },
  { label: "$100", value: "100" },
];

export const ProjectDetailView: React.FC<ProjectDetailViewProps> = ({
  project,
  providerKeys,
  projectKeys,
  apiBaseUrl,
  mcpUrl,
  criticalCount,
  initialTab = "keys",
  busy = false,
  gatewayRuns: initialGatewayRuns,
  workspaceGuardrailLabel = "Workspace default (Mask)",
  onBack,
  onOpenLiveRuns,
  onTestConnection,
  onLoadGatewayRuns,
  onGenerateKey,
  onRevealKey,
  onRevokeKey,
  onRotateKey,
  onLoadMemory,
  onUpsertMemory,
  onDeleteMemoryKey,
  onClearMemory,
  onLoadLogs,
  onUpdateProject,
  onDeleteProject,
  onNotify,
}) => {
  const normalizedInitialTab: ProjectDetailTab =
    initialTab === "settings" ? "memory" : initialTab;
  const [tab, setTab] = useState<ProjectDetailTab>(normalizedInitialTab);
  const [slugCopied, setSlugCopied] = useState(false);

  const resolvedApiBase = useMemo(
    () => resolveGatewayBaseUrl(apiBaseUrl),
    [apiBaseUrl],
  );
  const routingCfg = useMemo(
    () => parseProjectRoutingConfig(project.routing_config_json),
    [project.routing_config_json],
  );

  // Routing tab state
  const [keyScope, setKeyScope] = useState<"all" | "pin">(
    project.pinned_provider_key_ids && project.pinned_provider_key_ids.length > 0 ? "pin" : "all",
  );
  const [pinnedIds, setPinnedIds] = useState<string[]>(project.pinned_provider_key_ids ?? []);
  const [routingMode, setRoutingMode] = useState<"simple_auto_failover" | "advanced_role_routing">(
    project.routing_mode === "advanced_role_routing"
      ? "advanced_role_routing"
      : "simple_auto_failover",
  );
  const [roleRows, setRoleRows] = useState<RoleRouteDraftRow[]>(() =>
    roleRoutesToDraftRows(routingCfg.role_routes),
  );
  const [allowModelOverride, setAllowModelOverride] = useState(
    Boolean(routingCfg.allow_model_override),
  );
  const [editDefaultModel, setEditDefaultModel] = useState(project.default_model ?? "");
  const [savingRouting, setSavingRouting] = useState(false);
  const [routingError, setRoutingError] = useState<string | null>(null);

  // Guardrails & Budget tab state
  const [editHasBudget, setEditHasBudget] = useState(project.daily_budget_nano_usd != null);
  const [editBudgetUsd, setEditBudgetUsd] = useState(
    project.daily_budget_nano_usd != null
      ? (project.daily_budget_nano_usd / 1_000_000_000).toString()
      : "",
  );
  const [editProtection, setEditProtection] = useState(project.protection_enabled);
  const [editPiiOverride, setEditPiiOverride] = useState<string>(
    project.pii_preset_override ?? "inherit",
  );
  const [inspectedPresetId, setInspectedPresetId] = useState<PiiPresetId | null>(null);
  const [savingGuardrails, setSavingGuardrails] = useState(false);

  // Memory & Prompts state
  const [memLoading, setMemLoading] = useState(false);
  const [memEntries, setMemEntries] = useState<ProjectMemoryItem[]>([]);
  const [showAddMem, setShowAddMem] = useState(false);
  const [memKey, setMemKey] = useState("");
  const [memValue, setMemValue] = useState("");
  const [memPinned, setMemPinned] = useState(true);
  const [showClearMemModal, setShowClearMemModal] = useState(false);
  const [clearingMem, setClearingMem] = useState(false);

  // Logs & Handoffs state
  const [logsLoading, setLogsLoading] = useState(false);
  const [logsError, setLogsError] = useState<string | null>(null);
  const [logs, setLogs] = useState<ProjectLogEntry[]>([]);
  const [logsCritical, setLogsCritical] = useState(criticalCount);
  const [logsWarning, setLogsWarning] = useState(0);
  const [logsSeverity, setLogsSeverity] = useState<"all" | "critical" | "warning" | "info">("all");
  const [logsKeyFilter, setLogsKeyFilter] = useState("all");
  const [logsSearch, setLogsSearch] = useState("");
  const [runs, setRuns] = useState<GatewayRunRecord[]>(initialGatewayRuns ?? []);
  const [runsLoading, setRunsLoading] = useState(false);

  // Identity & Danger Zone state
  const [editName, setEditName] = useState(project.name);
  const [savingIdentity, setSavingIdentity] = useState(false);
  const [showDeleteModal, setShowDeleteModal] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [togglingPause, setTogglingPause] = useState(false);

  useEffect(() => {
    setEditName(project.name);
    setEditDefaultModel(project.default_model ?? "");
    setEditHasBudget(project.daily_budget_nano_usd != null);
    setEditBudgetUsd(
      project.daily_budget_nano_usd != null
        ? (project.daily_budget_nano_usd / 1_000_000_000).toString()
        : "",
    );
    setEditProtection(project.protection_enabled);
    setEditPiiOverride(project.pii_preset_override ?? "inherit");
    setPinnedIds(project.pinned_provider_key_ids ?? []);
    setKeyScope(
      project.pinned_provider_key_ids && project.pinned_provider_key_ids.length > 0 ? "pin" : "all",
    );
  }, [project]);

  const refreshMemory = async () => {
    setMemLoading(true);
    try {
      const res = await onLoadMemory(project.project_id);
      setMemEntries(res.entries ?? []);
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to load memory", "error");
    } finally {
      setMemLoading(false);
    }
  };

  const refreshLogs = async (
    sev: "all" | "critical" | "warning" | "info" = logsSeverity,
    kFilter: string = logsKeyFilter,
    q: string = logsSearch,
  ) => {
    setLogsLoading(true);
    setLogsError(null);
    try {
      const res = await onLoadLogs(project.project_id, {
        severity: sev === "all" ? undefined : sev,
        api_key_id: kFilter === "all" ? undefined : kFilter,
        search: q.trim() || undefined,
        limit: 100,
      });
      setLogs(res.logs ?? []);
      setLogsCritical(res.critical_count ?? 0);
      setLogsWarning(res.warning_count ?? 0);
    } catch (err) {
      setLogsError(err instanceof Error ? err.message : "Failed to load project logs");
    } finally {
      setLogsLoading(false);
    }
  };

  const refreshRuns = async () => {
    if (!onLoadGatewayRuns) return;
    setRunsLoading(true);
    try {
      const res = await onLoadGatewayRuns(project.project_id);
      setRuns(res ?? []);
    } catch {
      // keep existing runs list
    } finally {
      setRunsLoading(false);
    }
  };

  useEffect(() => {
    if (tab === "memory" || tab === "settings") {
      void refreshMemory();
    } else if (tab === "logs") {
      void refreshLogs();
      void refreshRuns();
    }
  }, [tab, project.project_id]);

  const spentUsdNum = project.daily_spent_nano_usd / 1_000_000_000;
  const spentUsd = spentUsdNum.toFixed(4);
  const capUsdNum =
    project.daily_budget_nano_usd != null
      ? project.daily_budget_nano_usd / 1_000_000_000
      : null;
  const budgetSummary =
    capUsdNum == null ? "Unlimited" : `of $${capUsdNum.toFixed(2)} cap`;
  const utilizationPct =
    capUsdNum != null && capUsdNum > 0
      ? Math.min(100, Math.round((spentUsdNum / capUsdNum) * 100))
      : 0;

  const activeKeyCount = projectKeys.filter((k) => !k.revoked_at).length;
  const isPaused = project.status === "paused";
  const pinnedCount = project.pinned_provider_key_ids?.length ?? 0;
  const routingSummary =
    pinnedCount > 0 ? `${pinnedCount} pinned ${pinnedCount === 1 ? "key" : "keys"}` : "Auto-failover (All keys)";
  const guardrailSummary = project.pii_preset_override
    ? `Override · ${COMPLIANCE_PRESET_MAP[project.pii_preset_override as PiiPresetId]?.title ?? project.pii_preset_override}`
    : `Inherited · ${workspaceGuardrailLabel}`;
  const inspectedPreset = inspectedPresetId ? COMPLIANCE_PRESET_MAP[inspectedPresetId] : null;

  const handleCopySlug = async () => {
    try {
      await navigator.clipboard.writeText(project.slug);
      setSlugCopied(true);
      onNotify?.(`Copied slug "${project.slug}"`, "success");
      window.setTimeout(() => setSlugCopied(false), 1500);
    } catch {
      onNotify?.("Could not copy slug to clipboard", "error");
    }
  };

  const handleCopyBaseUrl = async () => {
    try {
      await navigator.clipboard.writeText(resolvedApiBase);
      onNotify?.("Copied API Base URL", "success");
    } catch {
      onNotify?.("Could not copy API Base URL", "error");
    }
  };

  const handleTogglePause = async () => {
    setTogglingPause(true);
    try {
      const nextStatus: "active" | "paused" = isPaused ? "active" : "paused";
      await onUpdateProject(project.project_id, { status: nextStatus });
      onNotify?.(
        nextStatus === "paused"
          ? `Paused project "${project.name}"`
          : `Resumed project "${project.name}"`,
        "success",
      );
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to update project status", "error");
    } finally {
      setTogglingPause(false);
    }
  };

  const handleSaveRouting = async (e: React.FormEvent) => {
    e.preventDefault();
    const err = validateRoleRouteRows(keyScope, pinnedIds, routingMode, roleRows);
    if (err) {
      setRoutingError(err);
      return;
    }
    setRoutingError(null);
    setSavingRouting(true);
    try {
      await onUpdateProject(project.project_id, {
        default_model: editDefaultModel.trim() || null,
        routing_mode: routingMode,
        pinned_provider_key_ids: keyScope === "pin" && pinnedIds.length > 0 ? pinnedIds : null,
        role_routes: draftRowsToRoleRoutes(roleRows),
        allow_model_override: allowModelOverride,
      });
      onNotify?.("Routing & provider settings saved", "success");
    } catch (e2) {
      const msg = e2 instanceof Error ? e2.message : "Failed to save routing settings";
      setRoutingError(msg);
      onNotify?.(msg, "error");
    } finally {
      setSavingRouting(false);
    }
  };

  const handleSaveGuardrails = async (e: React.FormEvent) => {
    e.preventDefault();
    setSavingGuardrails(true);
    try {
      let dailyNano: number | null = null;
      if (editHasBudget && editBudgetUsd.trim()) {
        const parsed = Number(editBudgetUsd);
        if (!Number.isFinite(parsed) || parsed < 0) {
          onNotify?.("Enter a valid non-negative USD daily limit", "error");
          setSavingGuardrails(false);
          return;
        }
        dailyNano = Math.round(parsed * 1_000_000_000);
      }
      await onUpdateProject(project.project_id, {
        daily_budget_nano_usd: editHasBudget ? dailyNano : null,
        protection_enabled: editProtection,
        pii_preset_override: editPiiOverride === "inherit" ? null : editPiiOverride,
      });
      onNotify?.("Project guardrails & budget saved", "success");
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to save guardrails", "error");
    } finally {
      setSavingGuardrails(false);
    }
  };

  const handleSaveIdentity = async (e: React.FormEvent) => {
    e.preventDefault();
    setSavingIdentity(true);
    try {
      await onUpdateProject(project.project_id, {
        name: editName.trim() || project.name,
      });
      onNotify?.("Project identity updated", "success");
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to update project name", "error");
    } finally {
      setSavingIdentity(false);
    }
  };

  const handleSaveMemory = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!memKey.trim() || !memValue.trim()) return;
    try {
      await onUpsertMemory(project.project_id, {
        key: memKey.trim(),
        value: memValue.trim(),
        pinned: memPinned,
      });
      setMemKey("");
      setMemValue("");
      setShowAddMem(false);
      onNotify?.("Memory / prompt saved to project namespace", "success");
      await refreshMemory();
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to save memory note", "error");
    }
  };

  const handleConfirmDelete = async () => {
    setDeleting(true);
    try {
      await onDeleteProject(project.project_id, true);
      onNotify?.(`Deleted project "${project.slug}" and revoked its keys`, "success");
      setShowDeleteModal(false);
      onBack();
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to delete project", "error");
    } finally {
      setDeleting(false);
    }
  };

  const handleConfirmClearMemory = async () => {
    setClearingMem(true);
    try {
      await onClearMemory(project.project_id);
      setShowClearMemModal(false);
      onNotify?.("Cleared all project memory", "success");
      await refreshMemory();
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to clear memory", "error");
    } finally {
      setClearingMem(false);
    }
  };

  return (
    <div
      data-testid="project-detail-view"
      style={{ display: "flex", flexDirection: "column", gap: "1rem" }}
    >
      {/* Refined Header */}
      <header
        className="acct-card"
        style={{
          display: "flex",
          flexDirection: "column",
          gap: "0.9rem",
          padding: "1.15rem 1.3rem",
        }}
      >
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "flex-start",
            flexWrap: "wrap",
            gap: "0.75rem",
          }}
        >
          <div style={{ display: "flex", flexDirection: "column", gap: "0.35rem" }}>
            <nav aria-label="Breadcrumb" style={{ display: "flex", alignItems: "center", gap: 6, fontSize: "0.78rem", color: "var(--ink-muted)" }}>
              <button
                type="button"
                onClick={onBack}
                style={{
                  background: "transparent",
                  border: 0,
                  padding: 0,
                  color: "var(--ink-secondary)",
                  cursor: "pointer",
                  font: "inherit",
                  textDecoration: "underline",
                  textUnderlineOffset: "3px",
                }}
              >
                Projects
              </button>
              <span aria-hidden="true">/</span>
              <span className="mono" style={{ color: "var(--ink-primary)" }}>{project.slug}</span>
            </nav>

            <div style={{ display: "flex", alignItems: "center", gap: "0.6rem", flexWrap: "wrap" }}>
              <h1
                style={{
                  margin: 0,
                  fontFamily: "var(--font-serif)",
                  fontSize: "clamp(1.55rem, 2.6vw, 2rem)",
                  fontWeight: 600,
                  letterSpacing: "-0.02em",
                  color: "var(--ink-primary)",
                }}
              >
                {project.name}
              </h1>

              <button
                type="button"
                className="mono"
                onClick={() => void handleCopySlug()}
                title="Copy project slug"
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 5,
                  fontSize: "0.72rem",
                  padding: "0.18rem 0.55rem",
                  borderRadius: 6,
                  border: "1px solid var(--border-hairline)",
                  background: "var(--bg-inset)",
                  color: "var(--ink-secondary)",
                  cursor: "pointer",
                }}
              >
                {slugCopied ? <Check size={11} color="var(--status-ok)" /> : <Copy size={11} />}
                <span>{slugCopied ? "Copied" : project.slug}</span>
              </button>

              <span
                className="mono"
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 6,
                  fontSize: "0.72rem",
                  fontWeight: 600,
                  padding: "0.18rem 0.6rem",
                  borderRadius: 999,
                  border: isPaused
                    ? "1px solid var(--status-warn-border, rgba(217, 119, 6, 0.4))"
                    : "1px solid rgba(16, 185, 129, 0.35)",
                  background: isPaused
                    ? "var(--status-warn-bg, rgba(245, 158, 11, 0.14))"
                    : "rgba(16, 185, 129, 0.12)",
                  color: isPaused ? "var(--status-warn)" : "var(--status-ok)",
                }}
              >
                <span aria-hidden="true" style={{ width: 6, height: 6, borderRadius: "50%", background: "currentColor" }} />
                {isPaused ? "Paused" : "Active"}
              </span>
            </div>
          </div>

          <div style={{ display: "flex", gap: "0.45rem", alignItems: "center" }}>
            {logsCritical > 0 && (
              <button
                type="button"
                onClick={() => setTab("logs")}
                className="mono"
                style={{
                  fontSize: "0.72rem",
                  padding: "0.24rem 0.6rem",
                  borderRadius: 999,
                  border: "1px solid var(--status-danger-border)",
                  background: "var(--status-danger-bg)",
                  color: "var(--status-danger)",
                  cursor: "pointer",
                }}
              >
                {logsCritical} Critical
              </button>
            )}
            <button
              type="button"
              className="btn"
              disabled={busy || togglingPause}
              onClick={() => void handleTogglePause()}
              style={{ minHeight: 32, padding: "0 0.7rem", fontSize: "0.78rem" }}
            >
              {isPaused ? <PlayCircle size={13} /> : <PauseCircle size={13} />}
              {isPaused ? "Resume" : "Pause"}
            </button>
            <ActionMenu
              ariaLabel={`Project actions for ${project.name}`}
              items={[
                {
                  id: "copy-slug",
                  label: "Copy project slug",
                  icon: <Copy size={13} />,
                  onSelect: () => void handleCopySlug(),
                },
                {
                  id: "copy-base-url",
                  label: "Copy API Base URL",
                  icon: <Copy size={13} />,
                  onSelect: () => void handleCopyBaseUrl(),
                },
                {
                  id: "edit-details",
                  label: "Edit project details",
                  icon: <Settings size={13} />,
                  onSelect: () => setTab("memory"),
                },
                {
                  id: "toggle-pause",
                  label: isPaused ? "Resume project" : "Pause project",
                  icon: isPaused ? <PlayCircle size={13} /> : <PauseCircle size={13} />,
                  onSelect: () => void handleTogglePause(),
                },
                {
                  id: "delete-project",
                  label: "Delete project…",
                  icon: <Trash2 size={13} />,
                  danger: true,
                  dividerBefore: true,
                  onSelect: () => setShowDeleteModal(true),
                },
              ]}
            />
          </div>
        </div>

        {/* 4-Metric Mini KPI Strip */}
        <div
          style={{
            display: "grid",
            gridTemplateColumns: "repeat(auto-fit, minmax(170px, 1fr))",
            gap: "0.75rem",
            paddingTop: "0.75rem",
            borderTop: "1px solid var(--border-hairline)",
            fontVariantNumeric: "tabular-nums",
          }}
        >
          <div>
            <div style={{ fontSize: "0.7rem", color: "var(--ink-muted)" }}>Today&apos;s spend</div>
            <div className="mono" style={{ fontSize: "0.95rem", fontWeight: 600, color: "var(--ink-primary)", marginTop: 2 }}>
              ${spentUsd}
            </div>
            <div style={{ fontSize: "0.7rem", color: "var(--ink-muted)" }}>{budgetSummary}</div>
          </div>
          <div>
            <div style={{ fontSize: "0.7rem", color: "var(--ink-muted)" }}>Active keys</div>
            <div className="mono" style={{ fontSize: "0.95rem", fontWeight: 600, color: "var(--ink-primary)", marginTop: 2 }}>
              {activeKeyCount} {activeKeyCount === 1 ? "active key" : "active keys"}
            </div>
            <div style={{ fontSize: "0.7rem", color: "var(--ink-muted)" }}>Project-locked orb_proj_</div>
          </div>
          <div>
            <div style={{ fontSize: "0.7rem", color: "var(--ink-muted)" }}>Routing</div>
            <div style={{ fontSize: "0.88rem", fontWeight: 600, color: "var(--ink-primary)", marginTop: 2 }}>
              {routingSummary}
            </div>
            <div className="mono" style={{ fontSize: "0.7rem", color: "var(--ink-muted)" }}>
              {project.default_model || "Default model"}
            </div>
          </div>
          <div>
            <div style={{ fontSize: "0.7rem", color: "var(--ink-muted)" }}>Guardrails</div>
            <div style={{ fontSize: "0.88rem", fontWeight: 600, color: "var(--ink-primary)", marginTop: 2 }}>
              {guardrailSummary}
            </div>
            <div style={{ fontSize: "0.7rem", color: project.protection_enabled ? "var(--status-ok)" : "var(--status-warn)" }}>
              {project.protection_enabled ? "Loop guard ON" : "Loop guard paused"}
            </div>
          </div>
        </div>
      </header>

      {/* 5 Clear Tabs */}
      <div
        role="tablist"
        aria-label="Project workspace tabs"
        onKeyDown={(e) => {
          const order: ProjectDetailTab[] = ["keys", "routing", "guardrails", "logs", "memory"];
          const current = tab === "settings" ? "memory" : tab;
          const idx = order.indexOf(current);
          if (e.key === "ArrowRight") {
            e.preventDefault();
            setTab(order[(idx + 1) % order.length]);
          } else if (e.key === "ArrowLeft") {
            e.preventDefault();
            setTab(order[(idx - 1 + order.length) % order.length]);
          } else if (e.key === "Home") {
            e.preventDefault();
            setTab(order[0]);
          } else if (e.key === "End") {
            e.preventDefault();
            setTab(order[order.length - 1]);
          }
        }}
        style={{ display: "flex", gap: "0.4rem", flexWrap: "wrap" }}
      >
        {(
          [
            ["keys", "Keys & Connect", KeyRound],
            ["routing", "Routing & Providers", Route],
            ["guardrails", "Guardrails & Budget", ShieldCheck],
            ["logs", logsCritical > 0 ? `Logs & Handoffs (${logsCritical})` : "Logs & Handoffs", ScrollText],
            ["memory", "Memory & Settings", Brain],
          ] as const
        ).map(([id, label, Icon]) => {
          const isSelected = tab === id || (id === "memory" && tab === "settings");
          return (
            <button
              key={id}
              type="button"
              role="tab"
              aria-selected={isSelected}
              className="btn"
              onClick={() => setTab(id)}
              style={{
                minHeight: 35,
                padding: "0 0.85rem",
                fontSize: "0.8rem",
                borderColor: isSelected
                  ? id === "logs" && logsCritical > 0
                    ? "var(--status-danger)"
                    : "var(--accent-brand)"
                  : "var(--border-hairline)",
                background: isSelected ? "var(--accent-brand-soft)" : "var(--bg-surface)",
                color: isSelected ? "var(--ink-primary)" : "var(--ink-secondary)",
              }}
            >
              <Icon size={14} /> {label}
            </button>
          );
        })}
      </div>

      {/* Tab 1: Keys & Connect */}
      {tab === "keys" && (
        <ProjectKeysPanel
          project={project}
          keys={projectKeys}
          apiBaseUrl={resolvedApiBase}
          mcpUrl={mcpUrl}
          busy={busy}
          onGenerateKey={onGenerateKey}
          onRevealKey={onRevealKey}
          onRevokeKey={onRevokeKey}
          onRotateKey={onRotateKey}
          onTestConnection={
            onTestConnection ? () => onTestConnection(project.project_id) : undefined
          }
          onNotify={onNotify}
        />
      )}

      {/* Tab 2: Routing & Providers */}
      {tab === "routing" && (
        <form
          data-testid="project-routing-tab"
          onSubmit={handleSaveRouting}
          className="acct-card"
          style={{ padding: "1.15rem 1.25rem", display: "flex", flexDirection: "column", gap: "1rem" }}
        >
          <div>
            <h2 style={{ margin: 0, fontSize: "1rem", fontWeight: 600, color: "var(--ink-primary)" }}>
              Routing &amp; Providers
            </h2>
            <p style={{ margin: "4px 0 0", fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
              Pin specific BYOK provider keys to this project, set a default model override, or route by <code>X-Orbit-Role</code>.
            </p>
          </div>

          <label style={{ display: "flex", flexDirection: "column", gap: "0.3rem", fontSize: "0.78rem", color: "var(--ink-secondary)", maxWidth: 380 }}>
            Default model override (optional)
            <input
              type="text"
              className="input mono"
              value={editDefaultModel}
              onChange={(e) => setEditDefaultModel(e.target.value)}
              placeholder="e.g. gpt-4o-mini or gemini-2.5-flash"
            />
          </label>

          <ProjectRoutingEditor
            idPrefix={`proj-detail-${project.project_id}`}
            providerKeys={providerKeys}
            keyScope={keyScope}
            onKeyScopeChange={setKeyScope}
            pinnedKeyIds={pinnedIds}
            onPinnedKeyIdsChange={setPinnedIds}
            routingMode={routingMode}
            onRoutingModeChange={setRoutingMode}
            roleRows={roleRows}
            onRoleRowsChange={setRoleRows}
            allowModelOverride={allowModelOverride}
            onAllowModelOverrideChange={setAllowModelOverride}
            defaultExpanded
            validationError={routingError}
          />

          <div>
            <button type="submit" className="btn btn-primary" disabled={savingRouting}>
              {savingRouting ? "Saving…" : "Save routing"}
            </button>
          </div>
        </form>
      )}

      {/* Tab 3: Guardrails & Budget */}
      {tab === "guardrails" && (
        <form
          data-testid="project-guardrails-tab"
          onSubmit={handleSaveGuardrails}
          className="acct-card"
          style={{ padding: "1.15rem 1.25rem", display: "flex", flexDirection: "column", gap: "1.1rem" }}
        >
          <div>
            <h2 style={{ margin: 0, fontSize: "1rem", fontWeight: 600, color: "var(--ink-primary)" }}>
              Guardrails &amp; Budget
            </h2>
            <p style={{ margin: "4px 0 0", fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
              Enforce a hard daily spend cap, override the workspace compliance preset, or toggle loop self-healing for this project.
            </p>
          </div>

          {/* Daily Spend Cap */}
          <div style={{ display: "grid", gap: 8 }}>
            <label className="mono" style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: "0.78rem", color: "var(--ink-primary)", cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={editHasBudget}
                onChange={(e) => setEditHasBudget(e.target.checked)}
              />
              Enable daily spend cap (unchecked = Unlimited)
            </label>
            {editHasBudget && (
              <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
                <input
                  type="number"
                  step="any"
                  min="0"
                  className="input mono"
                  value={editBudgetUsd}
                  onChange={(e) => setEditBudgetUsd(e.target.value)}
                  placeholder="USD per day"
                  style={{ width: 140 }}
                />
                <div className="dash-seg-group" role="group" aria-label="Quick project cap chips">
                  {DAILY_CAP_CHIPS.map((c) => (
                    <button
                      key={c.label}
                      type="button"
                      className={`dash-seg-btn ${editBudgetUsd.trim() === c.value ? "is-active" : ""}`}
                      onClick={() => setEditBudgetUsd(c.value)}
                    >
                      {c.label}
                    </button>
                  ))}
                </div>
              </div>
            )}
            {capUsdNum != null && capUsdNum > 0 && (
              <div style={{ display: "grid", gap: 4, maxWidth: 420 }}>
                <div className="mono" style={{ display: "flex", justifyContent: "space-between", fontSize: "0.72rem", color: "var(--ink-muted)" }}>
                  <span>Today: ${spentUsd}</span>
                  <span>{utilizationPct}% of ${capUsdNum.toFixed(2)}</span>
                </div>
                <div style={{ height: 6, borderRadius: 999, background: "var(--bg-inset)", overflow: "hidden" }}>
                  <div
                    style={{
                      width: `${utilizationPct}%`,
                      height: "100%",
                      borderRadius: 999,
                      background:
                        utilizationPct >= 90
                          ? "var(--status-danger)"
                          : utilizationPct >= 70
                            ? "var(--status-warn)"
                            : "var(--status-ok)",
                    }}
                  />
                </div>
              </div>
            )}
          </div>

          <div style={{ height: 1, background: "var(--border-hairline)" }} />

          {/* PII Compliance Override */}
          <div style={{ display: "grid", gap: 10 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
              <div style={{ fontSize: "0.85rem", fontWeight: 600, color: "var(--ink-primary)" }}>
                PII Compliance preset override
              </div>
              <a href="/app/docs#compliance" className="proj-inline-link" style={{ fontSize: "0.76rem" }}>
                Read full Compliance &amp; PII guide in Docs
              </a>
            </div>

            <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
              <button
                type="button"
                className={`dash-seg-btn ${editPiiOverride === "inherit" ? "is-active" : ""}`}
                style={{ border: "1px solid var(--border-hairline)", borderRadius: 999, padding: "5px 12px" }}
                onClick={() => setEditPiiOverride("inherit")}
              >
                Inherit workspace default
              </button>
              {COMPLIANCE_PRESETS.map((p) => {
                const active = editPiiOverride === p.id;
                return (
                  <div key={p.id} style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                    <button
                      type="button"
                      className={`dash-seg-btn ${active ? "is-active" : ""}`}
                      style={{
                        border: active ? "1px solid var(--accent-brand)" : "1px solid var(--border-hairline)",
                        borderRadius: 999,
                        padding: "5px 12px",
                      }}
                      onClick={() => setEditPiiOverride(p.id)}
                    >
                      {p.title}
                    </button>
                    <button
                      type="button"
                      aria-label={`Details for ${p.title}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        setInspectedPresetId((cur) => (cur === p.id ? null : p.id));
                      }}
                      style={{
                        background: "transparent",
                        border: 0,
                        color: "var(--ink-muted)",
                        cursor: "pointer",
                        padding: 4,
                        display: "inline-flex",
                      }}
                    >
                      <Info size={13} aria-hidden="true" />
                    </button>
                  </div>
                );
              })}
            </div>

            {inspectedPreset && (
              <div
                style={{
                  padding: "12px 14px",
                  borderRadius: 8,
                  background: "var(--bg-inset)",
                  border: "1px solid var(--accent-brand-border)",
                  display: "grid",
                  gap: 6,
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <strong style={{ fontSize: "0.82rem", color: "var(--ink-primary)" }}>
                    {inspectedPreset.title} — {inspectedPreset.lawTitle}
                  </strong>
                  <button
                    type="button"
                    aria-label="Close preset details"
                    onClick={() => setInspectedPresetId(null)}
                    style={{ background: "transparent", border: 0, color: "var(--ink-muted)", cursor: "pointer" }}
                  >
                    <X size={14} />
                  </button>
                </div>
                <p style={{ margin: 0, fontSize: "0.78rem", color: "var(--ink-secondary)" }}>
                  {inspectedPreset.whoNeedsIt}
                </p>
                <div className="mono" style={{ fontSize: "0.72rem", color: "var(--ink-muted)" }}>
                  Example: {inspectedPreset.exampleBefore} → {inspectedPreset.exampleAfter}
                </div>
              </div>
            )}
          </div>

          <div style={{ height: 1, background: "var(--border-hairline)" }} />

          {/* Loop Guard */}
          <label style={{ display: "flex", alignItems: "flex-start", gap: 10, cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={editProtection}
              onChange={(e) => setEditProtection(e.target.checked)}
              style={{ marginTop: 3, accentColor: "var(--accent-brand)" }}
            />
            <div>
              <div style={{ fontSize: "0.85rem", fontWeight: 600, color: "var(--ink-primary)" }}>
                Protection &amp; 4-tier loop self-healing
              </div>
              <div style={{ fontSize: "0.78rem", color: "var(--ink-muted)", marginTop: 2 }}>
                {COMPLIANCE_EXPLAINERS.loopHealing}
              </div>
            </div>
          </label>

          <div>
            <button type="submit" className="btn btn-primary" disabled={savingGuardrails}>
              {savingGuardrails ? "Saving…" : "Save guardrails"}
            </button>
          </div>
        </form>
      )}

      {/* Tab 4: Logs & Handoffs */}
      {tab === "logs" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "1rem" }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
            <span style={{ fontSize: "0.82rem", color: "var(--ink-secondary)" }}>
              Project-scoped gateway logs &amp; Key 1 → Key 2 handoff lineage.
            </span>
            {onOpenLiveRuns && (
              <button type="button" className="btn" style={{ minHeight: 30, fontSize: "0.76rem" }} onClick={onOpenLiveRuns}>
                Open in Live runs
              </button>
            )}
          </div>

          <ProjectLogsPanel
            inline
            project={project}
            projectKeys={projectKeys}
            logs={logs}
            criticalCount={logsCritical}
            warningCount={logsWarning}
            loading={logsLoading}
            error={logsError}
            severityFilter={logsSeverity}
            apiKeyFilter={logsKeyFilter}
            searchQuery={logsSearch}
            onSeverityChange={(s) => {
              setLogsSeverity(s);
              void refreshLogs(s, logsKeyFilter, logsSearch);
            }}
            onApiKeyFilterChange={(k) => {
              setLogsKeyFilter(k);
              void refreshLogs(logsSeverity, k, logsSearch);
            }}
            onSearchChange={(q) => {
              setLogsSearch(q);
              void refreshLogs(logsSeverity, logsKeyFilter, q);
            }}
            onRefresh={() => void refreshLogs()}
            onClose={() => setTab("keys")}
          />

          <GatewayHandoffRunsPanel
            runs={runs}
            projects={[project]}
            loading={runsLoading}
            selectedProjectId={project.project_id}
            onProjectFilterChange={() => void refreshRuns()}
            onRefresh={() => void refreshRuns()}
          />
        </div>
      )}

      {/* Tab 5: Memory & Settings */}
      {(tab === "memory" || tab === "settings") && (
        <div
          data-testid="project-memory-tab"
          style={{ display: "flex", flexDirection: "column", gap: "1rem" }}
        >
          {/* Isolated Memory */}
          <section
            className="acct-card"
            style={{
              padding: "1.1rem 1.25rem",
              display: "flex",
              flexDirection: "column",
              gap: "0.85rem",
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
              <div>
                <h2 style={{ margin: 0, fontSize: "0.98rem", color: "var(--ink-primary)" }}>
                  Isolated Memory &amp; Project Prompts
                </h2>
                <div className="mono" style={{ fontSize: "0.72rem", color: "var(--ink-muted)", marginTop: 2 }}>
                  Namespace: proj:{project.slug}:* · {memEntries.length} entries
                </div>
              </div>
              <div style={{ display: "flex", gap: "0.45rem", flexWrap: "wrap" }}>
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => setShowAddMem((v) => !v)}
                  style={{ minHeight: 34, fontSize: "0.78rem" }}
                >
                  <Plus size={14} /> Add prompt / memory note
                </button>
                {memEntries.length > 0 && (
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setShowClearMemModal(true)}
                    style={{
                      minHeight: 34,
                      fontSize: "0.78rem",
                      borderColor: "var(--status-danger-border)",
                      color: "var(--status-danger)",
                    }}
                  >
                    <Trash2 size={13} /> Clear all project memory
                  </button>
                )}
              </div>
            </div>

            {showAddMem && (
              <form
                onSubmit={handleSaveMemory}
                style={{
                  padding: "0.85rem",
                  background: "var(--bg-inset)",
                  border: "1px solid var(--border-hairline)",
                  borderRadius: "8px",
                  display: "flex",
                  flexDirection: "column",
                  gap: "0.6rem",
                }}
              >
                <label style={{ display: "flex", flexDirection: "column", gap: "0.25rem", fontSize: "0.78rem", color: "var(--ink-secondary)" }}>
                  Key (e.g. system_prompt, research_rules)
                  <input
                    type="text"
                    className="input mono"
                    value={memKey}
                    onChange={(e) => setMemKey(e.target.value)}
                    placeholder="system_prompt"
                    required
                  />
                </label>
                <label style={{ display: "flex", flexDirection: "column", gap: "0.25rem", fontSize: "0.78rem", color: "var(--ink-secondary)" }}>
                  Content
                  <textarea
                    className="input"
                    rows={4}
                    value={memValue}
                    onChange={(e) => setMemValue(e.target.value)}
                    placeholder="Write persistent project instructions or memory notes..."
                    required
                    style={{ resize: "vertical" }}
                  />
                </label>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
                  <label className="mono" style={{ display: "inline-flex", alignItems: "center", gap: "0.4rem", fontSize: "0.74rem", color: "var(--ink-muted)" }}>
                    <input
                      type="checkbox"
                      checked={memPinned}
                      onChange={(e) => setMemPinned(e.target.checked)}
                    />
                    Pin as project prompt
                  </label>
                  <div style={{ display: "flex", gap: "0.45rem" }}>
                    <button type="button" className="btn" onClick={() => setShowAddMem(false)}>
                      Cancel
                    </button>
                    <button type="submit" className="btn btn-primary" disabled={busy}>
                      Save entry
                    </button>
                  </div>
                </div>
              </form>
            )}

            {memLoading ? (
              <div className="mono" style={{ fontSize: "0.78rem", color: "var(--ink-muted)" }}>
                Loading isolated memory…
              </div>
            ) : memEntries.length === 0 ? (
              <div style={{ padding: "1.2rem", textAlign: "center", color: "var(--ink-muted)", fontSize: "0.84rem", border: "1px dashed var(--border-hairline)", borderRadius: "6px" }}>
                No memory entries or project prompts saved yet under <code>proj:{project.slug}:*</code>.
              </div>
            ) : (
              <div style={{ display: "flex", flexDirection: "column", gap: "0.5rem" }}>
                {memEntries.map((entry) => (
                  <div
                    key={`${entry.scope}:${entry.scope_id}:${entry.key}`}
                    style={{
                      padding: "0.75rem",
                      background: "var(--bg-inset)",
                      border: "1px solid var(--border-hairline)",
                      borderRadius: "6px",
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "flex-start",
                      gap: "0.75rem",
                    }}
                  >
                    <div style={{ minWidth: 0, flex: 1 }}>
                      <div style={{ display: "flex", alignItems: "center", gap: "0.45rem", flexWrap: "wrap" }}>
                        <code className="mono" style={{ color: "var(--ink-primary)", fontSize: "0.82rem", fontWeight: 600 }}>
                          {entry.key}
                        </code>
                        {entry.tags?.includes("pinned") && (
                          <span className="mono" style={{ fontSize: "0.66rem", color: "var(--accent-brand)", border: "1px solid var(--accent-brand-border)", borderRadius: "4px", padding: "0 0.35rem" }}>
                            pinned
                          </span>
                        )}
                        {entry.version != null && (
                          <span className="mono" style={{ fontSize: "0.66rem", color: "var(--ink-muted)" }}>
                            v{entry.version}
                          </span>
                        )}
                      </div>
                      <div style={{ fontSize: "0.78rem", color: "var(--ink-secondary)", marginTop: "0.25rem", whiteSpace: "pre-wrap", wordBreak: "break-word" }}>
                        {entry.value_preview || entry.summary || "(empty)"}
                      </div>
                    </div>
                    <button
                      type="button"
                      className="btn"
                      aria-label={`Delete memory ${entry.key}`}
                      style={{ minHeight: 30, padding: "0 0.5rem", borderColor: "var(--status-danger-border)", color: "var(--status-danger)" }}
                      onClick={async () => {
                        await onDeleteMemoryKey(project.project_id, entry.key);
                        onNotify?.(`Deleted memory "${entry.key}"`, "success");
                        await refreshMemory();
                      }}
                    >
                      <Trash2 size={13} />
                    </button>
                  </div>
                ))}
              </div>
            )}
          </section>

          {/* Project Identity */}
          <form
            onSubmit={handleSaveIdentity}
            className="acct-card"
            style={{ padding: "1.1rem 1.25rem", display: "flex", flexDirection: "column", gap: "0.85rem" }}
          >
            <h2 style={{ margin: 0, fontSize: "0.98rem", color: "var(--ink-primary)" }}>
              Project identity
            </h2>
            <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))", gap: "0.75rem" }}>
              <label style={{ display: "flex", flexDirection: "column", gap: "0.3rem", fontSize: "0.78rem", color: "var(--ink-secondary)" }}>
                Project name
                <input
                  type="text"
                  className="input"
                  value={editName}
                  onChange={(e) => setEditName(e.target.value)}
                  required
                />
              </label>
              <label style={{ display: "flex", flexDirection: "column", gap: "0.3rem", fontSize: "0.78rem", color: "var(--ink-secondary)" }}>
                Immutable slug
                <input
                  type="text"
                  className="input mono"
                  value={project.slug}
                  readOnly
                  disabled
                />
              </label>
            </div>
            <div>
              <button type="submit" className="btn btn-primary" disabled={savingIdentity}>
                {savingIdentity ? "Saving…" : "Save identity"}
              </button>
            </div>
          </form>

          {/* Danger Zone */}
          <section
            style={{
              background: "var(--status-danger-bg, rgba(248, 113, 113, 0.06))",
              border: "1px solid var(--status-danger-border, rgba(248, 113, 113, 0.35))",
              borderRadius: "10px",
              padding: "1.1rem 1.25rem",
              display: "flex",
              flexDirection: "column",
              gap: "0.75rem",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: "0.45rem", color: "var(--status-danger)" }}>
              <ShieldAlert size={16} />
              <h2 style={{ margin: 0, fontSize: "0.96rem" }}>Danger zone</h2>
            </div>
            <p style={{ margin: 0, fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
              Pause traffic, wipe isolated memory, or permanently delete this project and revoke all scoped <code>orb_proj_...</code> API keys.
            </p>
            <div style={{ display: "flex", gap: "0.5rem", flexWrap: "wrap" }}>
              <button type="button" className="btn" onClick={() => void handleTogglePause()} disabled={togglingPause}>
                {isPaused ? <PlayCircle size={13} /> : <PauseCircle size={13} />}
                {isPaused ? "Resume project" : "Pause project"}
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => setShowClearMemModal(true)}
                style={{ borderColor: "var(--status-danger-border)", color: "var(--status-danger)" }}
              >
                <Trash2 size={13} /> Clear project memory
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => setShowDeleteModal(true)}
                style={{ borderColor: "var(--status-danger)", color: "var(--status-danger)" }}
              >
                <Trash2 size={13} /> Delete project…
              </button>
            </div>
          </section>
        </div>
      )}

      {/* Slug-confirmed Delete Project Modal */}
      <ConfirmActionModal
        open={showDeleteModal}
        title={`Delete project "${project.name}"?`}
        impacts={[
          `Immediately revoke all active orb_proj_... keys locked to "${project.slug}"`,
          `Permanently wipe isolated memory under proj:${project.slug}:*`,
          "Stop any future API calls using this project's credentials",
        ]}
        safeNote="Workspace billing history and other projects remain untouched."
        confirmLabel="Delete project"
        requireTextMatch={project.slug}
        requireTextLabel={`Type "${project.slug}" to confirm`}
        busy={deleting}
        onCancel={() => setShowDeleteModal(false)}
        onConfirm={handleConfirmDelete}
      />

      {/* Clear All Project Memory Modal */}
      <ConfirmActionModal
        open={showClearMemModal}
        title={`Clear all memory for "${project.name}"?`}
        impacts={[
          `Delete all ${memEntries.length} entries under proj:${project.slug}:*`,
          "Remove pinned project prompts used by agents",
        ]}
        safeNote="Project API keys, routing rules, and spend history stay intact."
        confirmLabel="Clear all memory"
        busy={clearingMem}
        onCancel={() => setShowClearMemModal(false)}
        onConfirm={handleConfirmClearMemory}
      />
    </div>
  );
};
