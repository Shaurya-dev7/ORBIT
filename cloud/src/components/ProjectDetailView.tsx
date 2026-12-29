import React, { useEffect, useState } from "react";
import {
  ArrowLeft,
  Brain,
  KeyRound,
  PauseCircle,
  PlayCircle,
  Plus,
  ScrollText,
  Settings,
  ShieldAlert,
  Trash2,
} from "lucide-react";
import type {
  ConsoleProject,
  NamedOrbitApiKey,
  NamedProviderKey,
  ProjectLogEntry,
} from "../lib/consoleApi";
import { ProjectKeysPanel } from "./ProjectKeysPanel";
import { ProjectLogsPanel } from "./ProjectLogsPanel";

export type ProjectDetailTab = "keys" | "memory" | "logs" | "settings";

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

export interface ProjectDetailViewProps {
  project: ConsoleProject;
  providerKeys: NamedProviderKey[];
  projectKeys: NamedOrbitApiKey[];
  apiBaseUrl: string;
  mcpUrl: string;
  criticalCount: number;
  initialTab?: ProjectDetailTab;
  busy?: boolean;
  onBack: () => void;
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
  onUpdateProject: (
    projectId: string,
    payload: {
      name?: string;
      daily_budget_nano_usd?: number | null;
      protection_enabled?: boolean;
      default_model?: string | null;
      pinned_provider_key_ids?: string[] | null;
      status?: "active" | "paused";
    },
  ) => Promise<void>;
  onDeleteProject: (projectId: string, force?: boolean) => Promise<void>;
  onNotify?: (title: string, variant?: "success" | "error") => void;
}

export const ProjectDetailView: React.FC<ProjectDetailViewProps> = ({
  project,
  providerKeys,
  projectKeys,
  apiBaseUrl,
  mcpUrl,
  criticalCount,
  initialTab = "keys",
  busy = false,
  onBack,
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
  const [tab, setTab] = useState<ProjectDetailTab>(initialTab);

  // Memory & Prompts state
  const [memLoading, setMemLoading] = useState(false);
  const [memEntries, setMemEntries] = useState<ProjectMemoryItem[]>([]);
  const [showAddMem, setShowAddMem] = useState(false);
  const [memKey, setMemKey] = useState("");
  const [memValue, setMemValue] = useState("");
  const [memPinned, setMemPinned] = useState(true);
  const [confirmClearMem, setConfirmClearMem] = useState(false);

  // Logs state
  const [logsLoading, setLogsLoading] = useState(false);
  const [logsError, setLogsError] = useState<string | null>(null);
  const [logs, setLogs] = useState<ProjectLogEntry[]>([]);
  const [logsCritical, setLogsCritical] = useState(criticalCount);
  const [logsWarning, setLogsWarning] = useState(0);
  const [logsSeverity, setLogsSeverity] = useState<"all" | "critical" | "warning" | "info">("all");
  const [logsKeyFilter, setLogsKeyFilter] = useState("all");
  const [logsSearch, setLogsSearch] = useState("");

  // Settings & Danger Zone state
  const [editName, setEditName] = useState(project.name);
  const [editHasBudget, setEditHasBudget] = useState(project.daily_budget_nano_usd != null);
  const [editBudgetUsd, setEditBudgetUsd] = useState(
    project.daily_budget_nano_usd != null
      ? (project.daily_budget_nano_usd / 1_000_000_000).toString()
      : "",
  );
  const [editProtection, setEditProtection] = useState(project.protection_enabled);
  const [editDefaultModel, setEditDefaultModel] = useState(project.default_model ?? "");
  const [editPinnedIds, setEditPinnedIds] = useState<string[]>(
    project.pinned_provider_key_ids ?? [],
  );
  const [deleteSlugInput, setDeleteSlugInput] = useState("");
  const [savingSettings, setSavingSettings] = useState(false);
  const [deleting, setDeleting] = useState(false);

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

  useEffect(() => {
    if (tab === "memory") {
      void refreshMemory();
    } else if (tab === "logs") {
      void refreshLogs();
    }
  }, [tab, project.project_id]);

  const spentUsd = (project.daily_spent_nano_usd / 1_000_000_000).toFixed(4);
  const budgetLabel =
    project.daily_budget_nano_usd == null
      ? "Unlimited"
      : `$${(project.daily_budget_nano_usd / 1_000_000_000).toFixed(2)}/day`;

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

  const handleSaveSettings = async (e: React.FormEvent) => {
    e.preventDefault();
    setSavingSettings(true);
    try {
      let dailyNano: number | null = null;
      if (editHasBudget && editBudgetUsd.trim()) {
        const parsed = Number(editBudgetUsd);
        if (!Number.isFinite(parsed) || parsed < 0) {
          onNotify?.("Enter a valid non-negative USD daily limit", "error");
          setSavingSettings(false);
          return;
        }
        dailyNano = Math.round(parsed * 1_000_000_000);
      }
      await onUpdateProject(project.project_id, {
        name: editName.trim() || project.name,
        daily_budget_nano_usd: editHasBudget ? dailyNano : null,
        protection_enabled: editProtection,
        default_model: editDefaultModel.trim() || null,
        pinned_provider_key_ids: editPinnedIds.length > 0 ? editPinnedIds : null,
      });
      onNotify?.("Project settings saved", "success");
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to save settings", "error");
    } finally {
      setSavingSettings(false);
    }
  };

  const handleConfirmDelete = async () => {
    if (deleteSlugInput.trim() !== project.slug) return;
    setDeleting(true);
    try {
      await onDeleteProject(project.project_id, true);
      onNotify?.(`Deleted project '${project.slug}' and revoked its keys`, "success");
      onBack();
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to delete project", "error");
    } finally {
      setDeleting(false);
    }
  };

  const togglePinnedKey = (keyId: string) => {
    setEditPinnedIds((prev) =>
      prev.includes(keyId) ? prev.filter((id) => id !== keyId) : [...prev, keyId],
    );
  };

  const activeKeyCount = projectKeys.filter((k) => !k.revoked_at).length;
  const isPaused = project.status === "paused";
  const [togglingPause, setTogglingPause] = useState(false);

  const handleTogglePause = async () => {
    setTogglingPause(true);
    try {
      const nextStatus: "active" | "paused" = isPaused ? "active" : "paused";
      await onUpdateProject(project.project_id, { status: nextStatus });
      onNotify?.(
        nextStatus === "paused"
          ? `Paused project '${project.name}'`
          : `Resumed project '${project.name}'`,
        "success",
      );
    } catch (err) {
      onNotify?.(err instanceof Error ? err.message : "Failed to update project status", "error");
    } finally {
      setTogglingPause(false);
    }
  };

  return (
    <div
      data-testid="project-detail-view"
      style={{ display: "flex", flexDirection: "column", gap: "1rem" }}
    >
      {/* Top Header */}
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "flex-start",
          flexWrap: "wrap",
          gap: "0.75rem",
          padding: "1rem 1.15rem",
          background: "var(--bg-surface)",
          border: "1px solid var(--border-hairline)",
          borderRadius: "10px",
        }}
      >
        <div style={{ display: "flex", flexDirection: "column", gap: "0.35rem" }}>
          <button
            type="button"
            className="btn"
            onClick={onBack}
            style={{
              alignSelf: "flex-start",
              minHeight: 30,
              padding: "0 0.65rem",
              fontSize: "0.78rem",
            }}
          >
            <ArrowLeft size={14} /> Back to Projects
          </button>
          <h2 style={{ margin: 0, fontSize: "1.25rem", color: "var(--ink-primary)" }}>
            {project.name}
          </h2>
          <div className="mono" style={{ fontSize: "0.76rem", color: "var(--ink-muted)" }}>
            slug: {project.slug} · Today: ${spentUsd} / {budgetLabel} ·{" "}
            {project.protection_enabled ? "Guard ON" : "Guard Paused"}
          </div>
        </div>
        <div style={{ display: "flex", gap: "0.45rem", flexWrap: "wrap", alignItems: "center" }}>
          <span
            className="mono"
            style={{
              fontSize: "0.72rem",
              padding: "0.2rem 0.55rem",
              borderRadius: "999px",
              border: isPaused ? "1px solid var(--accent-brand)" : "1px solid rgba(16, 185, 129, 0.35)",
              background: isPaused ? "rgba(229, 169, 92, 0.16)" : "rgba(16, 185, 129, 0.12)",
              color: isPaused ? "var(--accent-brand)" : "var(--status-ok)",
            }}
          >
            {isPaused ? "PAUSED" : "ACTIVE"}
          </span>
          <span
            className="mono"
            style={{
              fontSize: "0.72rem",
              padding: "0.2rem 0.55rem",
              borderRadius: "999px",
              border: "1px solid var(--border-hairline)",
              color: "var(--ink-primary)",
            }}
          >
            {activeKeyCount} {activeKeyCount === 1 ? "Key" : "Keys"}
          </span>
          <span
            className="mono"
            style={{
              fontSize: "0.72rem",
              padding: "0.2rem 0.55rem",
              borderRadius: "999px",
              border: "1px solid rgba(229, 169, 92, 0.3)",
              color: "var(--accent-brand)",
            }}
          >
            Memory: Isolated
          </span>
          {logsCritical > 0 && (
            <button
              type="button"
              onClick={() => setTab("logs")}
              className="mono"
              style={{
                fontSize: "0.72rem",
                padding: "0.2rem 0.55rem",
                borderRadius: "999px",
                border: "1px solid var(--status-danger)",
                background: "rgba(239, 68, 68, 0.18)",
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
            style={{ minHeight: 32, padding: "0 0.65rem", fontSize: "0.76rem" }}
          >
            {isPaused ? <PlayCircle size={13} /> : <PauseCircle size={13} />}
            {isPaused ? "Resume Project" : "Pause Project"}
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => setTab("settings")}
            style={{ minHeight: 32, padding: "0 0.65rem", fontSize: "0.76rem" }}
          >
            <Settings size={13} /> Settings
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => setTab("settings")}
            style={{
              minHeight: 32,
              padding: "0 0.65rem",
              fontSize: "0.76rem",
              borderColor: "rgba(248, 113, 113, 0.45)",
              color: "var(--status-danger)",
            }}
          >
            <Trash2 size={13} /> Delete
          </button>
        </div>
      </div>

      {/* 4 Tabs */}
      <div
        role="tablist"
        aria-label="Project workspace tabs"
        style={{ display: "flex", gap: "0.45rem", flexWrap: "wrap" }}
      >
        {(
          [
            ["keys", "Keys & Connect", KeyRound],
            ["memory", "Memory & Prompts", Brain],
            ["logs", logsCritical > 0 ? `Logs (${logsCritical})` : "Logs", ScrollText],
            ["settings", "Settings & Danger Zone", Settings],
          ] as const
        ).map(([id, label, Icon]) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            className="btn"
            onClick={() => setTab(id)}
            style={{
              minHeight: 36,
              padding: "0 0.85rem",
              fontSize: "0.82rem",
              borderColor:
                tab === id
                  ? id === "logs" && logsCritical > 0
                    ? "var(--status-danger)"
                    : "var(--accent-brand)"
                  : "var(--border-hairline)",
              background:
                tab === id ? "rgba(229, 169, 92, 0.14)" : "var(--bg-surface)",
              color: tab === id ? "var(--ink-primary)" : "var(--ink-muted)",
            }}
          >
            <Icon size={14} /> {label}
          </button>
        ))}
      </div>

      {/* Tab 1: Keys & Connect */}
      {tab === "keys" && (
        <ProjectKeysPanel
          project={project}
          keys={projectKeys}
          apiBaseUrl={apiBaseUrl}
          mcpUrl={mcpUrl}
          busy={busy}
          onGenerateKey={onGenerateKey}
          onRevealKey={onRevealKey}
          onRevokeKey={onRevokeKey}
          onRotateKey={onRotateKey}
          onNotify={onNotify}
        />
      )}

      {/* Tab 2: Memory & Prompts */}
      {tab === "memory" && (
        <div
          data-testid="project-memory-tab"
          style={{
            background: "var(--bg-surface)",
            border: "1px solid var(--border-hairline)",
            borderRadius: "8px",
            padding: "1.1rem",
            display: "flex",
            flexDirection: "column",
            gap: "0.85rem",
          }}
        >
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
            <div>
              <h3 style={{ margin: 0, fontSize: "0.98rem", color: "var(--ink-primary)" }}>
                Isolated Memory &amp; Project Prompts
              </h3>
              <div className="mono" style={{ fontSize: "0.72rem", color: "var(--ink-muted)", marginTop: 2 }}>
                Namespace: proj:{project.slug}: · {memEntries.length} entries
              </div>
            </div>
            <div style={{ display: "flex", gap: "0.45rem", flexWrap: "wrap" }}>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => setShowAddMem((v) => !v)}
                style={{ minHeight: 34, fontSize: "0.78rem" }}
              >
                <Plus size={14} /> Add Prompt / Memory Note
              </button>
              {memEntries.length > 0 && !confirmClearMem && (
                <button
                  type="button"
                  className="btn"
                  onClick={() => setConfirmClearMem(true)}
                  style={{
                    minHeight: 34,
                    fontSize: "0.78rem",
                    borderColor: "rgba(248, 113, 113, 0.45)",
                    color: "var(--status-danger)",
                  }}
                >
                  <Trash2 size={13} /> Clear All Project Memory
                </button>
              )}
              {confirmClearMem && (
                <div style={{ display: "flex", gap: "0.35rem", alignItems: "center" }}>
                  <button
                    type="button"
                    className="btn"
                    style={{
                      minHeight: 34,
                      fontSize: "0.76rem",
                      background: "rgba(239, 68, 68, 0.22)",
                      borderColor: "var(--status-danger)",
                      color: "var(--status-danger)",
                    }}
                    onClick={async () => {
                      await onClearMemory(project.project_id);
                      setConfirmClearMem(false);
                      onNotify?.("Cleared all project memory", "success");
                      await refreshMemory();
                    }}
                  >
                    Confirm Clear
                  </button>
                  <button
                    type="button"
                    className="btn"
                    style={{ minHeight: 34, fontSize: "0.76rem" }}
                    onClick={() => setConfirmClearMem(false)}
                  >
                    Cancel
                  </button>
                </div>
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
                borderRadius: "6px",
                display: "flex",
                flexDirection: "column",
                gap: "0.6rem",
              }}
            >
              <label style={{ display: "flex", flexDirection: "column", gap: "0.25rem", fontSize: "0.78rem", color: "var(--ink-secondary)" }}>
                Key (e.g. system_prompt, research_rules)
                <input
                  type="text"
                  className="input"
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
                    Save Entry
                  </button>
                </div>
              </div>
            </form>
          )}

          {memLoading ? (
            <div className="mono" style={{ fontSize: "0.78rem", color: "var(--ink-muted)" }}>
              Loading isolated memory...
            </div>
          ) : memEntries.length === 0 ? (
            <div style={{ padding: "1.2rem", textAlign: "center", color: "var(--ink-muted)", fontSize: "0.84rem", border: "1px dashed var(--border-hairline)", borderRadius: "6px" }}>
              No memory entries or project prompts saved yet under <code>proj:{project.slug}:</code>.
            </div>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: "0.5rem" }}>
              {memEntries.map((entry) => (
                <div
                  key={`${entry.scope}:${entry.scope_id}:${entry.key}`}
                  style={{
                    padding: "0.75rem",
                    background: "var(--bg-inset)",
                    border: "1px solid rgba(244, 234, 213, 0.1)",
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
                        <span className="mono" style={{ fontSize: "0.66rem", color: "var(--accent-brand)", border: "1px solid rgba(229, 169, 92, 0.35)", borderRadius: "4px", padding: "0 0.35rem" }}>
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
                    style={{ minHeight: 30, padding: "0 0.5rem", borderColor: "rgba(248, 113, 113, 0.35)", color: "var(--status-danger)" }}
                    onClick={async () => {
                      await onDeleteMemoryKey(project.project_id, entry.key);
                      onNotify?.(`Deleted memory '${entry.key}'`, "success");
                      await refreshMemory();
                    }}
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {/* Tab 3: Logs (inline) */}
      {tab === "logs" && (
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
      )}

      {/* Tab 4: Settings & Danger Zone */}
      {tab === "settings" && (
        <div
          data-testid="project-settings-tab"
          style={{ display: "flex", flexDirection: "column", gap: "1rem" }}
        >
          <form
            onSubmit={handleSaveSettings}
            style={{
              background: "var(--bg-surface)",
              border: "1px solid var(--border-hairline)",
              borderRadius: "8px",
              padding: "1.1rem",
              display: "flex",
              flexDirection: "column",
              gap: "0.85rem",
            }}
          >
            <h3 style={{ margin: 0, fontSize: "0.98rem", color: "var(--ink-primary)" }}>
              Project Settings
            </h3>
            <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))", gap: "0.75rem" }}>
              <label style={{ display: "flex", flexDirection: "column", gap: "0.3rem", fontSize: "0.78rem", color: "var(--ink-secondary)" }}>
                Project Name
                <input
                  type="text"
                  className="input"
                  value={editName}
                  onChange={(e) => setEditName(e.target.value)}
                  required
                />
              </label>
              <label style={{ display: "flex", flexDirection: "column", gap: "0.3rem", fontSize: "0.78rem", color: "var(--ink-secondary)" }}>
                Default Model (optional)
                <input
                  type="text"
                  className="input"
                  value={editDefaultModel}
                  onChange={(e) => setEditDefaultModel(e.target.value)}
                  placeholder="e.g. gpt-6.2-sol or gemini-4-neon"
                />
              </label>
            </div>
            <div style={{ display: "flex", gap: "1.2rem", flexWrap: "wrap", alignItems: "center" }}>
              <label className="mono" style={{ display: "inline-flex", alignItems: "center", gap: "0.4rem", fontSize: "0.76rem", color: "var(--ink-secondary)" }}>
                <input
                  type="checkbox"
                  checked={editHasBudget}
                  onChange={(e) => setEditHasBudget(e.target.checked)}
                />
                Set Daily Spend Limit (unchecked = Unlimited)
              </label>
              {editHasBudget && (
                <input
                  type="number"
                  step="0.01"
                  min="0"
                  className="input"
                  value={editBudgetUsd}
                  onChange={(e) => setEditBudgetUsd(e.target.value)}
                  placeholder="USD per day"
                  style={{ width: 140 }}
                />
              )}
              <label className="mono" style={{ display: "inline-flex", alignItems: "center", gap: "0.4rem", fontSize: "0.76rem", color: "var(--ink-secondary)" }}>
                <input
                  type="checkbox"
                  checked={editProtection}
                  onChange={(e) => setEditProtection(e.target.checked)}
                />
                Protection ON (Pause Guard if unchecked)
              </label>
            </div>
            {providerKeys.length > 0 && (
              <div style={{ display: "flex", flexDirection: "column", gap: "0.4rem" }}>
                <div className="mono" style={{ fontSize: "0.74rem", color: "var(--ink-muted)" }}>
                  Pinned Provider Keys (leave all unchecked to allow all workspace keys)
                </div>
                <div style={{ display: "flex", gap: "0.45rem", flexWrap: "wrap" }}>
                  {providerKeys.map((pk) => {
                    const checked = editPinnedIds.includes(pk.key_id);
                    return (
                      <button
                        key={pk.key_id}
                        type="button"
                        onClick={() => togglePinnedKey(pk.key_id)}
                        className="mono"
                        style={{
                          padding: "0.3rem 0.6rem",
                          fontSize: "0.72rem",
                          borderRadius: "5px",
                          border: checked
                            ? "1px solid var(--accent-brand)"
                            : "1px solid var(--border-hairline)",
                          background: checked ? "rgba(229, 169, 92, 0.16)" : "var(--bg-inset)",
                          color: checked ? "var(--ink-primary)" : "var(--ink-muted)",
                          cursor: "pointer",
                        }}
                      >
                        {checked ? "✓ " : ""}
                        {pk.name} ({pk.provider})
                      </button>
                    );
                  })}
                </div>
              </div>
            )}
            <div>
              <button type="submit" className="btn btn-primary" disabled={savingSettings}>
                {savingSettings ? "Saving..." : "Save Changes"}
              </button>
            </div>
          </form>

          {/* Danger Zone */}
          <div
            style={{
              background: "rgba(248, 113, 113, 0.06)",
              border: "1px solid rgba(248, 113, 113, 0.35)",
              borderRadius: "8px",
              padding: "1.1rem",
              display: "flex",
              flexDirection: "column",
              gap: "0.65rem",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: "0.45rem", color: "var(--status-danger)" }}>
              <ShieldAlert size={16} />
              <h3 style={{ margin: 0, fontSize: "0.96rem" }}>Danger Zone</h3>
            </div>
            <p style={{ margin: 0, fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
              Deleting this project immediately revokes all <code>orb_proj_...</code> API keys scoped to it and wipes all isolated memory under <code>proj:{project.slug}:</code>. Type{" "}
              <code style={{ color: "var(--status-danger)" }}>{project.slug}</code> to confirm.
            </p>
            <div style={{ display: "flex", gap: "0.5rem", flexWrap: "wrap", alignItems: "center" }}>
              <input
                type="text"
                className="input"
                value={deleteSlugInput}
                onChange={(e) => setDeleteSlugInput(e.target.value)}
                placeholder={project.slug}
                aria-label="Confirm project slug to delete"
                style={{ width: 220 }}
              />
              <button
                type="button"
                className="btn"
                disabled={deleting || deleteSlugInput.trim() !== project.slug}
                onClick={handleConfirmDelete}
                style={{
                  borderColor: "var(--status-danger)",
                  background:
                    deleteSlugInput.trim() === project.slug
                      ? "rgba(239, 68, 68, 0.25)"
                      : "transparent",
                  color: "var(--status-danger)",
                }}
              >
                <Trash2 size={14} /> {deleting ? "Deleting..." : "Delete Project"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
