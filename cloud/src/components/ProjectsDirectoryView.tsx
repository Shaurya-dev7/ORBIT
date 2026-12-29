import React, { useMemo, useState } from "react";
import {
  Copy,
  ExternalLink,
  FolderKanban,
  KeyRound,
  PauseCircle,
  PlayCircle,
  Plus,
  ScrollText,
  Search,
  Settings,
  Trash2,
  X,
} from "lucide-react";
import type {
  ConsoleProject,
  ConsoleSummary,
  NamedOrbitApiKey,
  ProjectLogEntry,
} from "../lib/consoleApi";
import { type DisplayUnit, formatMoney } from "../lib/units";
import { ActionMenu } from "./ActionMenu";
import { ConfirmActionModal } from "./ConfirmActionModal";
import {
  ProjectDetailView,
  type ProjectDetailTab,
  type ProjectMemoryItem,
  type ProjectUpdatePayload,
} from "./ProjectDetailView";
import type { ProjectConnectionTestResult } from "./ProjectKeysPanel";
import type { GatewayRunRecord } from "../lib/consoleApi";

export interface ProjectsDirectoryViewProps {
  summary: ConsoleSummary | null;
  loading: boolean;
  unit: DisplayUnit;
  inrPerUsd: number;
  apiBaseUrl: string;
  mcpUrl: string;
  onCreateProject: (input: {
    name: string;
    slug: string;
    daily_budget_nano_usd: number | null;
    protection_enabled: boolean;
  }) => Promise<ConsoleProject | void>;
  onUpdateProject: (
    projectId: string,
    payload: ProjectUpdatePayload,
  ) => Promise<void>;
  onDeleteProject: (projectId: string, force?: boolean) => Promise<void>;
  onTestConnection?: (projectId: string) => Promise<ProjectConnectionTestResult>;
  onLoadGatewayRuns?: (projectId: string) => Promise<GatewayRunRecord[]>;
  onOpenLiveRuns?: () => void;
  workspaceGuardrailLabel?: string;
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
  ) => Promise<{ logs: ProjectLogEntry[]; critical_count: number; warning_count: number }>;
  onNotify?: (title: string, variant?: "success" | "error") => void;
}

function slugifyProject(name: string): string {
  return name
    .toLowerCase()
    .trim()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 48);
}

export const ProjectsDirectoryView: React.FC<ProjectsDirectoryViewProps> = ({
  summary,
  loading,
  unit,
  inrPerUsd,
  apiBaseUrl,
  mcpUrl,
  onCreateProject,
  onUpdateProject,
  onDeleteProject,
  onTestConnection,
  onLoadGatewayRuns,
  onOpenLiveRuns,
  workspaceGuardrailLabel,
  onGenerateKey,
  onRevealKey,
  onRevokeKey,
  onRotateKey,
  onLoadMemory,
  onUpsertMemory,
  onDeleteMemoryKey,
  onClearMemory,
  onLoadLogs,
  onNotify,
}) => {
  const projects = summary?.projects ?? [];
  const allApiKeys: NamedOrbitApiKey[] = summary?.api_keys ?? [];
  const providerKeys = summary?.provider_keys ?? [];

  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(null);
  const [selectedTab, setSelectedTab] = useState<ProjectDetailTab>("keys");
  const [search, setSearch] = useState("");
  const [statusFilter, setStatusFilter] = useState<"all" | "active" | "paused">("all");
  const [busyId, setBusyId] = useState<string | null>(null);

  // Create modal state
  const [showCreateModal, setShowCreateModal] = useState(false);
  const [newName, setNewName] = useState("");
  const [newSlug, setNewSlug] = useState("");
  const [newCapEnabled, setNewCapEnabled] = useState(false);
  const [newCapUsd, setNewCapUsd] = useState("");
  const [createError, setCreateError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);

  // Delete modal state
  const [deleteTarget, setDeleteTarget] = useState<ConsoleProject | null>(null);
  const [deleting, setDeleting] = useState(false);

  const activeKeyCountByProject = useMemo(() => {
    const map: Record<string, number> = {};
    for (const k of allApiKeys) {
      if (!k.revoked_at && k.project_id) {
        map[k.project_id] = (map[k.project_id] ?? 0) + 1;
      }
    }
    return map;
  }, [allApiKeys]);

  const filteredProjects = useMemo(() => {
    const q = search.trim().toLowerCase();
    return projects.filter((p) => {
      if (statusFilter === "active" && p.status === "paused") return false;
      if (statusFilter === "paused" && p.status !== "paused") return false;
      if (!q) return true;
      return (
        p.name.toLowerCase().includes(q) ||
        p.slug.toLowerCase().includes(q)
      );
    });
  }, [projects, search, statusFilter]);

  const selectedProject = selectedProjectId
    ? projects.find((p) => p.project_id === selectedProjectId) ?? null
    : null;

  if (selectedProject) {
    const projectKeys = allApiKeys.filter(
      (k) => k.project_id === selectedProject.project_id,
    );
    return (
      <ProjectDetailView
        key={`${selectedProject.project_id}:${selectedTab}`}
        project={selectedProject}
        providerKeys={providerKeys}
        projectKeys={projectKeys}
        apiBaseUrl={apiBaseUrl}
        mcpUrl={mcpUrl}
        criticalCount={0}
        initialTab={selectedTab}
        busy={busyId === selectedProject.project_id}
        onBack={() => setSelectedProjectId(null)}
        onGenerateKey={onGenerateKey}
        onRevealKey={onRevealKey}
        onRevokeKey={onRevokeKey}
        onRotateKey={onRotateKey}
        onLoadMemory={onLoadMemory}
        onUpsertMemory={onUpsertMemory}
        onDeleteMemoryKey={onDeleteMemoryKey}
        onClearMemory={onClearMemory}
        onLoadLogs={onLoadLogs}
        onTestConnection={onTestConnection}
        onLoadGatewayRuns={onLoadGatewayRuns}
        onOpenLiveRuns={onOpenLiveRuns}
        workspaceGuardrailLabel={workspaceGuardrailLabel}
        onUpdateProject={onUpdateProject}
        onDeleteProject={async (pid, force) => {
          await onDeleteProject(pid, force);
          setSelectedProjectId(null);
        }}
        onNotify={onNotify}
      />
    );
  }

  const openProject = (proj: ConsoleProject, tab: ProjectDetailTab = "keys") => {
    setSelectedTab(tab);
    setSelectedProjectId(proj.project_id);
  };

  const handleCopySlug = async (slug: string) => {
    try {
      await navigator.clipboard.writeText(slug);
      onNotify?.(`Copied slug "${slug}"`, "success");
    } catch {
      onNotify?.("Could not copy slug to clipboard", "error");
    }
  };

  const handleTogglePause = async (proj: ConsoleProject) => {
    const nextStatus = proj.status === "paused" ? "active" : "paused";
    setBusyId(proj.project_id);
    try {
      await onUpdateProject(proj.project_id, { status: nextStatus });
      onNotify?.(
        nextStatus === "paused"
          ? `Paused "${proj.name}"`
          : `Resumed "${proj.name}"`,
        "success",
      );
    } catch (err) {
      onNotify?.(
        err instanceof Error ? err.message : "Failed to update project status",
        "error",
      );
    } finally {
      setBusyId(null);
    }
  };

  const handleCreateSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setCreateError(null);
    const cleanName = newName.trim();
    const cleanSlug = slugifyProject(newSlug.trim() || cleanName);
    if (!cleanName) {
      setCreateError("Project name is required.");
      return;
    }
    if (!cleanSlug) {
      setCreateError("Enter a valid lowercase slug.");
      return;
    }
    let capNano: number | null = null;
    if (newCapEnabled && newCapUsd.trim()) {
      const parsed = Number(newCapUsd);
      if (!Number.isFinite(parsed) || parsed <= 0) {
        setCreateError("Daily spend cap must be greater than $0.00.");
        return;
      }
      capNano = Math.round(parsed * 1_000_000_000);
    }
    setCreating(true);
    try {
      const created = await onCreateProject({
        name: cleanName,
        slug: cleanSlug,
        daily_budget_nano_usd: capNano,
        protection_enabled: true,
      });
      setShowCreateModal(false);
      setNewName("");
      setNewSlug("");
      setNewCapEnabled(false);
      setNewCapUsd("");
      onNotify?.(`Created project "${cleanName}"`, "success");
      if (created?.project_id) {
        setSelectedTab("keys");
        setSelectedProjectId(created.project_id);
      }
    } catch (err) {
      setCreateError(
        err instanceof Error ? err.message : "Failed to create project.",
      );
    } finally {
      setCreating(false);
    }
  };

  const statusCounts = useMemo(() => {
    let active = 0;
    let paused = 0;
    for (const p of projects) {
      if (p.status === "paused") paused += 1;
      else active += 1;
    }
    return { all: projects.length, active, paused };
  }, [projects]);

  React.useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      const url = new URL(window.location.href);
      const sel = selectedProjectId
        ? projects.find((p) => p.project_id === selectedProjectId) ?? null
        : null;
      if (sel) {
        url.searchParams.set("project", sel.slug);
        url.searchParams.set("tab", selectedTab);
      } else {
        url.searchParams.delete("project");
        url.searchParams.delete("tab");
      }
      window.history.replaceState({}, "", url.toString());
    } catch {
      // ignore history errors
    }
  }, [selectedProjectId, selectedTab, projects]);

  const deleteActiveKeys = deleteTarget
    ? activeKeyCountByProject[deleteTarget.project_id] ?? 0
    : 0;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "1.1rem" }}>
      {/* Clean Header */}
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "flex-end",
          flexWrap: "wrap",
          gap: "0.75rem",
        }}
      >
        <div>
          <h1
            style={{
              margin: 0,
              fontFamily: "var(--font-serif)",
              fontSize: "clamp(1.75rem, 2.8vw, 2.15rem)",
              fontWeight: 600,
              color: "var(--ink-primary)",
              letterSpacing: "-0.02em",
              lineHeight: 1.1,
            }}
          >
            Projects
          </h1>
          <p style={{ margin: "0.25rem 0 0", fontSize: "0.84rem", color: "var(--ink-secondary)" }}>
            Isolate agent API keys, routing policies, spend ceilings, and project memory.
          </p>
        </div>

        <button
          type="button"
          onClick={() => {
            setCreateError(null);
            setShowCreateModal(true);
          }}
          style={{
            minHeight: 34,
            padding: "0 0.85rem",
            borderRadius: 7,
            border: "none",
            background: "var(--btn-primary-bg)", color: "var(--btn-primary-ink)",
            fontSize: "0.8rem",
            fontWeight: 600,
            display: "inline-flex",
            alignItems: "center",
            gap: 6,
            cursor: "pointer",
          }}
        >
          <Plus size={14} aria-hidden="true" /> New project
        </button>
      </div>

      {/* Toolbar: Search + Status Filter + Count */}
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: "0.65rem",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: "0.6rem", flexWrap: "wrap", flex: 1 }}>
          <div style={{ position: "relative", minWidth: 220, maxWidth: 320, flex: 1 }}>
            <Search
              size={14}
              aria-hidden="true"
              style={{
                position: "absolute",
                left: 10,
                top: "50%",
                transform: "translateY(-50%)",
                color: "var(--ink-muted)",
                pointerEvents: "none",
              }}
            />
            <input
              type="text"
              className="input"
              aria-label="Filter projects by name or slug"
              autoComplete="off"
              placeholder="Filter by name or slug…"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              style={{ minHeight: 34, paddingLeft: 32, fontSize: "0.8rem", width: "100%" }}
            />
          </div>

          <div className="dash-seg-group" role="tablist" aria-label="Filter by project status">
            {(
              [
                ["all", "All"],
                ["active", "Active"],
                ["paused", "Paused"],
              ] as const
            ).map(([val, label]) => (
              <button
                key={val}
                type="button"
                role="tab"
                className={`dash-seg-btn ${statusFilter === val ? "is-active" : ""}`}
                aria-selected={statusFilter === val}
                onClick={() => setStatusFilter(val)}
              >
                <span>{label}</span>{" "}
                <span className="mono" style={{ opacity: 0.72, fontSize: 11, fontVariantNumeric: "tabular-nums" }}>
                  {statusCounts[val]}
                </span>
              </button>
            ))}
          </div>
        </div>

        <span className="mono" style={{ fontSize: "0.75rem", color: "var(--ink-muted)" }}>
          {filteredProjects.length} {filteredProjects.length === 1 ? "project" : "projects"}
        </span>
      </div>

      {/* Directory Grid */}
      {loading && projects.length === 0 ? (
        <div className="proj-dir-grid" aria-busy="true">
          {[1, 2, 3].map((i) => (
            <div key={i} className="dash-skel" style={{ height: 176 }} />
          ))}
        </div>
      ) : filteredProjects.length === 0 ? (
        <div
          className="card"
          style={{
            padding: "2.4rem 1.5rem",
            textAlign: "center",
            display: "grid",
            justifyItems: "center",
            gap: "0.55rem",
          }}
        >
          <FolderKanban size={22} color="var(--ink-muted)" aria-hidden="true" />
          <div style={{ fontSize: "0.95rem", fontWeight: 600, color: "var(--ink-primary)" }}>
            {projects.length === 0 ? "No projects yet" : "No projects match your filter"}
          </div>
          <div style={{ fontSize: "0.8rem", color: "var(--ink-secondary)", maxWidth: 380 }}>
            {projects.length === 0
              ? "Create your first project to generate a scoped API key, set optional spend caps, and isolate agent memory."
              : "Try clearing the search query or switching the status filter."}
          </div>
          {projects.length === 0 ? (
            <button
              type="button"
              onClick={() => setShowCreateModal(true)}
              className="btn"
              style={{ marginTop: "0.4rem", minHeight: 34, fontSize: "0.8rem" }}
            >
              <Plus size={14} /> New project
            </button>
          ) : (
            <button
              type="button"
              onClick={() => {
                setSearch("");
                setStatusFilter("all");
              }}
              className="btn"
              style={{ marginTop: "0.4rem", minHeight: 34, fontSize: "0.8rem" }}
            >
              Reset filters
            </button>
          )}
        </div>
      ) : (
        <div className="proj-dir-grid">
          {filteredProjects.map((proj) => {
            const isPaused = proj.status === "paused";
            const activeKeys = activeKeyCountByProject[proj.project_id] ?? 0;
            const pinnedCount = proj.pinned_provider_key_ids?.length ?? 0;
            const routingLabel =
              pinnedCount > 0
                ? `${pinnedCount} pinned ${pinnedCount === 1 ? "key" : "keys"}`
                : proj.routing_mode === "advanced_role_routing"
                  ? "Role routing"
                  : "Auto-failover";
            const capNano = proj.daily_budget_nano_usd ?? null;
            const spentNano = proj.daily_spent_nano_usd ?? 0;
            const pct =
              capNano && capNano > 0
                ? Math.min(100, Math.round((spentNano / capNano) * 100))
                : 0;

            return (
              <article
                key={proj.project_id}
                role="button"
                tabIndex={0}
                onClick={() => openProject(proj, "keys")}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    openProject(proj, "keys");
                  }
                }}
                className="card proj-dir-card"
                aria-label={`Open project ${proj.name}`}
              >
                {/* Top row: title + slug + single status pill + 3-dot ActionMenu */}
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 10 }}>
                  <div style={{ minWidth: 0 }}>
                    <div
                      style={{
                        fontSize: "0.96rem",
                        fontWeight: 600,
                        color: "var(--ink-primary)",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {proj.name}
                    </div>
                    <code className="mono" style={{ fontSize: "0.73rem", color: "var(--ink-muted)" }}>
                      {proj.slug}
                    </code>
                  </div>

                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                    <span
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 5,
                        fontSize: "0.71rem",
                        fontWeight: 500,
                        padding: "2px 8px",
                        borderRadius: "999px",
                        border: isPaused
                          ? "1px solid rgba(245, 158, 11, 0.32)"
                          : "1px solid rgba(16, 185, 129, 0.28)",
                        background: isPaused
                          ? "rgba(245, 158, 11, 0.1)"
                          : "rgba(16, 185, 129, 0.1)",
                        color: isPaused ? "var(--status-warn)" : "var(--status-ok)",
                      }}
                    >
                      <span
                        aria-hidden="true"
                        style={{
                          width: 6,
                          height: 6,
                          borderRadius: "50%",
                          background: isPaused ? "var(--status-warn)" : "var(--status-ok)",
                        }}
                      />
                      {isPaused ? "Paused" : "Active"}
                    </span>

                    <ActionMenu
                      ariaLabel={`Actions for ${proj.name}`}
                      items={[
                        {
                          id: "open",
                          label: "Open project",
                          icon: <ExternalLink size={14} />,
                          onSelect: () => openProject(proj, "keys"),
                        },
                        {
                          id: "keys",
                          label: "Keys & connect",
                          icon: <KeyRound size={14} />,
                          onSelect: () => openProject(proj, "keys"),
                        },
                        {
                          id: "logs",
                          label: "View logs",
                          icon: <ScrollText size={14} />,
                          onSelect: () => openProject(proj, "logs"),
                        },
                        {
                          id: "copy-slug",
                          label: "Copy slug",
                          icon: <Copy size={14} />,
                          onSelect: () => void handleCopySlug(proj.slug),
                        },
                        {
                          id: "edit",
                          label: "Edit settings & daily cap",
                          icon: <Settings size={14} />,
                          dividerBefore: true,
                          onSelect: () => openProject(proj, "settings"),
                        },
                        {
                          id: "toggle-status",
                          label: isPaused ? "Resume project" : "Pause project",
                          icon: isPaused ? <PlayCircle size={14} /> : <PauseCircle size={14} />,
                          disabled: busyId === proj.project_id,
                          onSelect: () => void handleTogglePause(proj),
                        },
                        {
                          id: "delete",
                          label: "Delete project…",
                          icon: <Trash2 size={14} />,
                          danger: true,
                          dividerBefore: true,
                          onSelect: () => setDeleteTarget(proj),
                        },
                      ]}
                    />
                  </div>
                </div>

                {/* Middle 3-column mini-metrics */}
                <div
                  style={{
                    display: "grid",
                    gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
                    gap: 10,
                    padding: "10px 0 6px",
                  }}
                >
                  <div>
                    <div style={{ fontSize: "0.7rem", color: "var(--ink-muted)" }}>Today&apos;s spend</div>
                    <div className="mono" style={{ fontSize: "0.84rem", fontWeight: 600, color: "var(--ink-primary)", marginTop: 2 }}>
                      {formatMoney(spentNano, unit, inrPerUsd)}
                    </div>
                    <div className="mono" style={{ fontSize: "0.68rem", color: "var(--ink-muted)" }}>
                      {capNano != null
                        ? `of ${formatMoney(capNano, unit, inrPerUsd)}`
                        : "No daily cap"}
                    </div>
                    {capNano != null && (
                      <div
                        style={{
                          height: 3,
                          borderRadius: 999,
                          background: "var(--bg-inset)",
                          overflow: "hidden",
                          marginTop: 4,
                        }}
                      >
                        <div
                          style={{
                            width: `${pct}%`,
                            height: "100%",
                            background: pct >= 90 ? "var(--status-danger)" : "var(--accent-brand)",
                          }}
                        />
                      </div>
                    )}
                  </div>
                  <div>
                    <div style={{ fontSize: "0.7rem", color: "var(--ink-muted)" }}>API keys</div>
                    <div className="mono" style={{ fontSize: "0.84rem", fontWeight: 600, color: "var(--ink-primary)", marginTop: 2 }}>
                      {activeKeys} active
                    </div>
                  </div>
                  <div>
                    <div style={{ fontSize: "0.7rem", color: "var(--ink-muted)" }}>Routing</div>
                    <div style={{ fontSize: "0.8rem", fontWeight: 500, color: "#d1d5db", marginTop: 2 }}>
                      {routingLabel}
                    </div>
                  </div>
                </div>

                {/* Footer row */}
                <div
                  style={{
                    display: "flex",
                    justifyContent: "space-between",
                    alignItems: "center",
                    gap: 8,
                    paddingTop: 10,
                    borderTop: "1px solid var(--border-hairline)",
                    fontSize: "0.73rem",
                  }}
                >
                  <span style={{ color: "var(--ink-muted)" }}>
                    Isolated memory · PII: {proj.pii_preset_override || "Inherited"}
                  </span>
                  <div
                    style={{ display: "inline-flex", gap: 10 }}
                    onClick={(e) => e.stopPropagation()}
                  >
                    <button
                      type="button"
                      className="proj-inline-link"
                      onClick={() => openProject(proj, "keys")}
                    >
                      Keys &amp; connect
                    </button>
                    <button
                      type="button"
                      className="proj-inline-link"
                      onClick={() => openProject(proj, "logs")}
                    >
                      Logs
                    </button>
                  </div>
                </div>
              </article>
            );
          })}
        </div>
      )}

      {/* Create Project Modal */}
      {showCreateModal && (
        <div
          role="dialog"
          aria-modal="true"
          aria-labelledby="create-project-title"
          onClick={() => {
            if (!creating) setShowCreateModal(false);
          }}
          style={{
            position: "fixed",
            inset: 0,
            background: "rgba(5, 6, 9, 0.72)",
            backdropFilter: "blur(4px)",
            display: "grid",
            placeItems: "center",
            padding: 16,
            zIndex: 100,
          }}
        >
          <form
            onSubmit={handleCreateSubmit}
            onClick={(e) => e.stopPropagation()}
            style={{
              width: "100%",
              maxWidth: 440,
              background: "var(--bg-surface)",
              border: "1px solid var(--border-hairline)",
              borderRadius: 12,
              padding: "20px 22px",
              display: "grid",
              gap: 14,
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <h2 id="create-project-title" style={{ margin: 0, fontSize: "1.02rem", fontWeight: 600, color: "var(--ink-primary)" }}>
                New project
              </h2>
              <button
                type="button"
                aria-label="Close modal"
                onClick={() => setShowCreateModal(false)}
                style={{ background: "transparent", border: "none", color: "var(--ink-muted)", cursor: "pointer" }}
              >
                <X size={16} />
              </button>
            </div>

            {createError && (
              <div role="alert" style={{ fontSize: "0.78rem", color: "var(--status-danger)" }}>
                {createError}
              </div>
            )}

            <label style={{ display: "grid", gap: 5, fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
              <span>Project name</span>
              <input
                type="text"
                className="input"
                autoFocus
                required
                placeholder="e.g. Support Agent"
                value={newName}
                onChange={(e) => {
                  setNewName(e.target.value);
                  if (!newSlug) {
                    setNewSlug(slugifyProject(e.target.value));
                  }
                }}
                style={{ minHeight: 36 }}
              />
            </label>

            <label style={{ display: "grid", gap: 5, fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
              <span>Slug</span>
              <input
                type="text"
                className="input mono"
                placeholder="support-agent"
                value={newSlug}
                onChange={(e) => setNewSlug(slugifyProject(e.target.value))}
                style={{ minHeight: 36 }}
              />
            </label>

            <label style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: "0.8rem", color: "#d1d5db", cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={newCapEnabled}
                onChange={(e) => setNewCapEnabled(e.target.checked)}
              />
              Set optional daily spend cap (USD)
            </label>

            {newCapEnabled && (
              <input
                type="number"
                step="0.01"
                min="0.01"
                className="input mono"
                placeholder="25.00"
                aria-label="Daily spend cap in USD"
                value={newCapUsd}
                onChange={(e) => setNewCapUsd(e.target.value)}
                style={{ minHeight: 36 }}
              />
            )}

            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 4 }}>
              <button
                type="button"
                className="btn"
                disabled={creating}
                onClick={() => setShowCreateModal(false)}
              >
                Cancel
              </button>
              <button
                type="submit"
                className="btn btn-primary"
                disabled={creating}
              >
                {creating ? "Creating..." : "Create project"}
              </button>
            </div>
          </form>
        </div>
      )}

      {/* Impact Delete Confirmation Modal */}
      <ConfirmActionModal
        open={Boolean(deleteTarget)}
        title={deleteTarget ? `Delete project "${deleteTarget.name}"?` : "Delete project?"}
        impacts={[
          `${deleteActiveKeys} active orb_proj_... API ${deleteActiveKeys === 1 ? "key" : "keys"} will stop working immediately.`,
          `Isolated project memory namespace (${deleteTarget ? `proj:${deleteTarget.slug}:*` : ""}) will be cleared.`,
        ]}
        safeNote="Workspace Provider Vault keys, billing history, and tax invoices are kept intact."
        confirmLabel="Delete project"
        cancelLabel="Keep project"
        requireTextMatch={deleteTarget?.slug}
        busy={deleting}
        onCancel={() => setDeleteTarget(null)}
        onConfirm={async () => {
          if (!deleteTarget) return;
          setDeleting(true);
          try {
            await onDeleteProject(deleteTarget.project_id, true);
            onNotify?.(`Deleted project "${deleteTarget.name}"`, "success");
            setDeleteTarget(null);
          } catch (err) {
            onNotify?.(
              err instanceof Error ? err.message : "Failed to delete project",
              "error",
            );
          } finally {
            setDeleting(false);
          }
        }}
      />
    </div>
  );
};
