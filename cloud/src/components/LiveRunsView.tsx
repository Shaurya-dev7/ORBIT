import React, { useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronLeft, ChevronRight, Copy, Eye, RefreshCw, RotateCcw, Send, X, XCircle } from "lucide-react";
import type { CloudStreamStatus } from "../lib/useCloudStream";
import { ActionMenu } from "./ActionMenu";
import { VirtualList } from "./VirtualList";

export interface ActiveAgentRunItem {
  task_id: string;
  agent_id: string;
  attempt_epoch: number;
  provider?: string;
  model?: string;
  current_step?: string;
  state: string;
  elapsed_ms: number;
}

export interface WorkflowItem {
  workflow_id: string;
  status: string;
  total_tasks: number;
  completed_tasks: number;
  running_tasks: number;
  paused_tasks: number;
  failed_tasks: number;
  progress_pct: number;
  started_at: string;
  elapsed_ms: number;
  eta_ms?: number | null;
  active_agents?: ActiveAgentRunItem[];
  spent_nano_usd?: number;
  saved_nano_usd?: number;
}

export interface ExecutionEventItem {
  seq_id?: number;
  kind: string;
  task_id?: string;
  attempt_epoch?: number;
  ts?: string;
  payload?: unknown;
}

interface LiveRunsViewProps {
  workflows: WorkflowItem[];
  loading: boolean;
  error: string | null;
  streamStatus: CloudStreamStatus;
  onRefresh: () => void;
  onLoadEvents: (executionId: string) => Promise<ExecutionEventItem[]>;
  onSteerTask: (taskId: string, message: string) => Promise<void>;
  onReplayExecution: (executionId: string) => Promise<void>;
  onCancelTask: (taskId: string) => Promise<void>;
  onOpenConnect: () => void;
  gatewayRunsPanel?: React.ReactNode;
}

export function formatDurationMs(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "0ms";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const totalSec = ms / 1000;
  if (totalSec < 60) return `${totalSec.toFixed(1)}s`;
  const totalMin = Math.floor(totalSec / 60);
  const remSec = Math.round(totalSec % 60);
  if (totalMin < 60) return remSec > 0 ? `${totalMin}m ${remSec}s` : `${totalMin}m`;
  const hours = Math.floor(totalMin / 60);
  const remMin = totalMin % 60;
  return remMin > 0 ? `${hours}h ${remMin}m` : `${hours}h`;
}

export function formatCompactId(id: string): string {
  if (id.length <= 16) return id;
  return `${id.slice(0, 8)}…${id.slice(-6)}`;
}

function getStatusMeta(rawStatus: string): {
  label: string;
  pillClass: string;
  dotColor: string;
} {
  const s = rawStatus.toLowerCase();
  if (s === "completed" || s === "succeeded" || s === "done") {
    return { label: "Completed", pillClass: "is-completed", dotColor: "var(--status-ok)" };
  }
  if (s === "failed" || s === "error" || s === "cancelled" || s === "canceled") {
    return {
      label: s === "cancelled" || s === "canceled" ? "Cancelled" : "Failed",
      pillClass: "is-failed",
      dotColor: "var(--status-danger)",
    };
  }
  if (s === "running" || s === "in_progress" || s === "active") {
    return { label: "Running", pillClass: "is-running", dotColor: "var(--status-ok)" };
  }
  if (s === "paused" || s === "waiting_approval" || s === "outcome_unknown") {
    return { label: "Paused", pillClass: "is-paused", dotColor: "var(--status-warn)" };
  }
  const label = rawStatus ? rawStatus[0].toUpperCase() + rawStatus.slice(1).toLowerCase() : "Unknown";
  return { label, pillClass: "is-neutral", dotColor: "var(--ink-muted)" };
}

function formatRelativeTime(iso: string | undefined): string | null {
  if (!iso) return null;
  const ts = Date.parse(iso);
  if (!Number.isFinite(ts)) return null;
  const diffSec = Math.max(0, Math.round((Date.now() - ts) / 1000));
  if (diffSec < 60) return `${diffSec}s ago`;
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}m ago`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h ago`;
  return `${Math.floor(diffHr / 24)}d ago`;
}

const RUNS_PAGE_SIZE = 10;

function isTerminalStatus(status: string): boolean {
  const s = status.toLowerCase();
  return s === "completed" || s === "failed" || s === "cancelled" || s === "canceled" || s === "succeeded";
}

export const LiveRunsView: React.FC<LiveRunsViewProps> = ({
  workflows,
  loading,
  error,
  streamStatus,
  onRefresh,
  onLoadEvents,
  onSteerTask,
  onReplayExecution,
  onCancelTask,
  onOpenConnect,
  gatewayRunsPanel,
}) => {
  const [statusFilter, setStatusFilter] = useState<string>(() => {
    if (typeof window !== "undefined") {
      const s = new URLSearchParams(window.location.search).get("status");
      if (s && ["all", "running", "paused", "completed", "failed"].includes(s)) return s;
    }
    return "all";
  });
  const [search, setSearch] = useState("");
  const [page, setPage] = useState(1);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [selectedWf, setSelectedWf] = useState<WorkflowItem | null>(null);
  const [selectedTaskId, setSelectedTaskId] = useState<string>("");
  const [events, setEvents] = useState<ExecutionEventItem[]>([]);
  const [eventsLoading, setEventsLoading] = useState(false);
  const [expandedEventKey, setExpandedEventKey] = useState<string | number | null>(null);
  const [steerInput, setSteerInput] = useState("");
  const [confirmCancel, setConfirmCancel] = useState(false);
  const [drawerMsg, setDrawerMsg] = useState<string | null>(null);
  const [drawerErr, setDrawerErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [lastUpdatedAt, setLastUpdatedAt] = useState<Date>(() => new Date());
  const reqTokenRef = useRef(0);
  const prevFocusRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (!loading) setLastUpdatedAt(new Date());
  }, [workflows, loading]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      const url = new URL(window.location.href);
      if (statusFilter === "all") url.searchParams.delete("status");
      else url.searchParams.set("status", statusFilter);
      if (selectedWf) url.searchParams.set("run", selectedWf.workflow_id);
      else url.searchParams.delete("run");
      window.history.replaceState({}, "", url.toString());
    } catch {
      // ignore history errors
    }
  }, [statusFilter, selectedWf]);

  useEffect(() => {
    if (!selectedWf) {
      if (prevFocusRef.current) {
        prevFocusRef.current.focus();
        prevFocusRef.current = null;
      }
      return;
    }
    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = "hidden";
    const onEsc = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setSelectedWf(null);
      }
    };
    window.addEventListener("keydown", onEsc);
    return () => {
      document.body.style.overflow = prevOverflow;
      window.removeEventListener("keydown", onEsc);
    };
  }, [selectedWf]);

  const counts = useMemo(() => {
    const c = { all: workflows.length, running: 0, paused: 0, completed: 0, failed: 0 };
    for (const w of workflows) {
      const s = w.status.toLowerCase();
      if (s === "running") c.running += 1;
      else if (s === "paused") c.paused += 1;
      else if (s === "completed") c.completed += 1;
      else if (s === "failed") c.failed += 1;
    }
    return c;
  }, [workflows]);

  const loadEventsForId = async (targetId: string) => {
    const token = ++reqTokenRef.current;
    setEventsLoading(true);
    setDrawerErr(null);
    try {
      const evs = await onLoadEvents(targetId);
      if (reqTokenRef.current !== token) return;
      setEvents(evs);
    } catch (e) {
      if (reqTokenRef.current !== token) return;
      setDrawerErr(e instanceof Error ? e.message : "Failed to load execution timeline");
      setEvents([]);
    } finally {
      if (reqTokenRef.current === token) setEventsLoading(false);
    }
  };

  const openInspector = async (wf: WorkflowItem) => {
    if (!selectedWf && typeof document !== "undefined") {
      prevFocusRef.current = document.activeElement as HTMLElement | null;
    }
    const primaryTask = wf.active_agents?.[0]?.task_id ?? wf.workflow_id;
    setSelectedWf(wf);
    setSelectedTaskId(primaryTask);
    setConfirmCancel(false);
    setExpandedEventKey(null);
    setDrawerMsg(null);
    setDrawerErr(null);
    setEvents([]);
    await loadEventsForId(primaryTask);
  };

  const copyWorkflowId = async (id: string) => {
    try {
      await navigator.clipboard.writeText(id);
      setCopiedId(id);
      window.setTimeout(() => setCopiedId((prev) => (prev === id ? null : prev)), 1600);
    } catch {
      // Clipboard unavailable in restricted context
    }
  };

  const filtered = workflows.filter((w) => {
    const st = w.status.toLowerCase();
    if (statusFilter !== "all" && st !== statusFilter) return false;
    if (search.trim()) {
      const q = search.trim().toLowerCase();
      const matchWf = w.workflow_id.toLowerCase().includes(q);
      const matchTask = (w.active_agents ?? []).some((a) =>
        a.task_id.toLowerCase().includes(q),
      );
      if (!matchWf && !matchTask) return false;
    }
    return true;
  });

  const streamLabel =
    streamStatus === "connected"
      ? "Live"
      : streamStatus === "reconnecting"
        ? "Reconnecting"
        : "Offline";
  const streamColor =
    streamStatus === "connected"
      ? "var(--status-ok)"
      : streamStatus === "reconnecting"
        ? "var(--accent-brand)"
        : "var(--ink-muted)";

  return (
    <div style={{ display: "grid", gap: 20 }}>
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
          <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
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
              Live runs
            </h1>
            <span
              className="live-status-pill"
              style={{
                background:
                  streamStatus === "connected"
                    ? "rgba(16, 185, 129, 0.12)"
                    : streamStatus === "reconnecting"
                      ? "rgba(229, 169, 92, 0.12)"
                      : "var(--bg-elevated)",
                border: `1px solid ${
                  streamStatus === "connected"
                    ? "rgba(16, 185, 129, 0.28)"
                    : streamStatus === "reconnecting"
                      ? "rgba(229, 169, 92, 0.3)"
                      : "var(--border-hairline)"
                }`,
                color: streamColor,
              }}
            >
              <span
                className="live-dot"
                style={{ background: streamColor }}
                aria-hidden="true"
              />
              <span>{streamLabel}</span>
            </span>
          </div>
          <p style={{ margin: "6px 0 0", fontSize: 13.5, color: "var(--ink-secondary)" }}>
            Inspect active agent workflows, crash-recovery timelines, $0 replay, and mid-flight steering.
          </p>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
          <span
            className="mono"
            title={lastUpdatedAt.toLocaleString()}
            style={{ fontSize: 11.5, color: "var(--ink-muted)", fontVariantNumeric: "tabular-nums" }}
          >
            {loading ? "Syncing…" : "Updated just now"}
          </span>
          <button
            type="button"
            className="dash-seg-btn"
            style={{
              display: "inline-flex",
              alignItems: "center",
              justifyContent: "center",
              gap: 6,
              minWidth: 106,
              padding: "6px 12px",
              border: "1px solid var(--border-hairline)",
              background: "var(--bg-surface)",
              borderRadius: 7,
            }}
            disabled={loading}
            onClick={onRefresh}
          >
            <RefreshCw size={13} aria-hidden="true" />
            <span>{loading ? "Syncing…" : "Refresh"}</span>
          </button>
        </div>
      </div>

      {error && (
        <div
          role="alert"
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            gap: 12,
            padding: "10px 14px",
            borderRadius: 8,
            background: "rgba(239, 68, 68, 0.1)",
            border: "1px solid rgba(239, 68, 68, 0.32)",
            color: "var(--status-danger)",
            fontSize: 13,
          }}
        >
          <span>{error}</span>
          <button
            type="button"
            className="btn"
            style={{ minHeight: 28, fontSize: 12, padding: "0 10px" }}
            onClick={onRefresh}
          >
            Retry
          </button>
        </div>
      )}

      <div style={{ display: "flex", gap: 10, justifyContent: "space-between", alignItems: "center", flexWrap: "wrap" }}>
        <div className="dash-seg-group" role="tablist" aria-label="Filter runs by status">
          {(["all", "running", "paused", "completed", "failed"] as const).map((s) => (
            <button
              key={s}
              type="button"
              role="tab"
              aria-selected={statusFilter === s}
              className={`dash-seg-btn ${statusFilter === s ? "is-active" : ""}`}
              onClick={() => {
                setStatusFilter(s);
                setPage(1);
              }}
            >
              <span>{s[0].toUpperCase() + s.slice(1)}</span>{" "}
              <span className="mono" style={{ opacity: 0.72, fontSize: 11, fontVariantNumeric: "tabular-nums" }}>
                {counts[s]}
              </span>
            </button>
          ))}
        </div>

        <input
          type="search"
          aria-label="Filter by workflow or task ID"
          className="input mono"
          style={{ maxWidth: 290, minHeight: 34, fontSize: 12.5, padding: "0 10px" }}
          placeholder="Filter by workflow or task ID…"
          value={search}
          onChange={(e) => {
            setSearch(e.target.value);
            setPage(1);
          }}
        />
      </div>

      {loading && workflows.length === 0 ? (
        <section className="acct-card" style={{ padding: 16, display: "grid", gap: 10 }} aria-busy="true">
          {[1, 2, 3, 4].map((i) => (
            <div key={i} className="dash-skel" style={{ height: 42 }} />
          ))}
        </section>
      ) : filtered.length === 0 ? (
        <section className="acct-card" style={{ padding: "28px 22px", display: "grid", gap: 12 }}>
          <div style={{ fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
            {workflows.length > 0 ? "No workflows match this filter" : "No runs recorded yet"}
          </div>
          <p style={{ margin: 0, fontSize: 13.5, color: "var(--ink-secondary)", maxWidth: "56ch", lineHeight: 1.55 }}>
            {workflows.length > 0
              ? "Try switching status tabs or clearing your search query to see all workflow runs."
              : "Connect an agent via your scoped orb_... API key or MCP endpoint to stream live executions here."}
          </p>
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
            {workflows.length > 0 ? (
              <button
                type="button"
                className="btn"
                style={{ minHeight: 34, fontSize: 13 }}
                onClick={() => {
                  setStatusFilter("all");
                  setSearch("");
                }}
              >
                Clear filter
              </button>
            ) : (
              <button
                type="button"
                className="btn btn-primary"
                style={{ minHeight: 34, fontSize: 13 }}
                onClick={onOpenConnect}
              >
                Connect agent / API keys
              </button>
            )}
          </div>
        </section>
      ) : (
        <section className="acct-card" aria-label="Workflow runs">
          <div className="table-wrap">
            <table style={{ fontVariantNumeric: "tabular-nums" }}>
              <thead>
                <tr>
                  <th>Workflow</th>
                  <th>Status</th>
                  <th>Progress</th>
                  <th>Active agent / provider</th>
                  <th>Elapsed</th>
                  <th style={{ textAlign: "right" }}>Actions</th>
                </tr>
              </thead>
              <tbody>
                {filtered
                  .slice((page - 1) * RUNS_PAGE_SIZE, page * RUNS_PAGE_SIZE)
                  .map((wf) => {
                  const agent = wf.active_agents?.[0];
                  const statusMeta = getStatusMeta(wf.status);
                  const total = Math.max(1, wf.total_tasks || 0);
                  const okPct = Math.min(100, Math.max(0, (wf.completed_tasks / total) * 100));
                  const failPct = Math.min(100 - okPct, Math.max(0, (wf.failed_tasks / total) * 100));
                  const progressLabel =
                    wf.failed_tasks > 0
                      ? `${wf.completed_tasks}/${wf.total_tasks} · ${wf.failed_tasks} failed`
                      : `${wf.completed_tasks}/${wf.total_tasks} done`;
                  const rel = formatRelativeTime(wf.started_at);
                  const isCopied = copiedId === wf.workflow_id;

                  return (
                    <tr
                      key={wf.workflow_id}
                      className="live-row-clickable"
                      onClick={() => void openInspector(wf)}
                    >
                      <td>
                        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                          <span
                            className="mono"
                            title={wf.workflow_id}
                            style={{ fontSize: 12.5, color: "var(--ink-primary)" }}
                          >
                            {formatCompactId(wf.workflow_id)}
                          </span>
                          <button
                            type="button"
                            aria-label={`Copy workflow ID ${wf.workflow_id}`}
                            title={isCopied ? "Copied" : "Copy workflow ID"}
                            onClick={(e) => {
                              e.stopPropagation();
                              void copyWorkflowId(wf.workflow_id);
                            }}
                            style={{
                              display: "inline-flex",
                              alignItems: "center",
                              justifyContent: "center",
                              width: 22,
                              height: 22,
                              borderRadius: 4,
                              border: 0,
                              background: "transparent",
                              color: isCopied ? "var(--status-ok)" : "var(--ink-muted)",
                              cursor: "pointer",
                            }}
                          >
                            {isCopied ? <Check size={12} /> : <Copy size={12} />}
                          </button>
                        </div>
                        {rel && (
                          <div style={{ fontSize: 11.5, color: "var(--ink-muted)", marginTop: 1 }}>
                            {rel}
                          </div>
                        )}
                      </td>
                      <td>
                        <span className={`live-status-pill ${statusMeta.pillClass}`}>
                          <span
                            className="live-dot"
                            style={{ background: statusMeta.dotColor }}
                            aria-hidden="true"
                          />
                          <span>{statusMeta.label}</span>
                        </span>
                      </td>
                      <td>
                        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                          <div className="live-prog-track" aria-hidden="true">
                            {okPct > 0 && <div className="live-prog-ok" style={{ width: `${okPct}%` }} />}
                            {failPct > 0 && <div className="live-prog-fail" style={{ width: `${failPct}%` }} />}
                          </div>
                          <span className="mono" style={{ fontSize: 12, color: "var(--ink-secondary)" }}>
                            {progressLabel}
                          </span>
                        </div>
                      </td>
                      <td className="mono" style={{ fontSize: 12, color: "var(--ink-secondary)" }}>
                        {agent
                          ? `${agent.agent_id} · e${agent.attempt_epoch} · ${agent.provider || "auto"}`
                          : "—"}
                      </td>
                      <td
                        className="mono"
                        title={`${(wf.elapsed_ms / 1000).toFixed(2)}s`}
                        style={{ fontSize: 12.5, color: "var(--ink-secondary)" }}
                      >
                        {formatDurationMs(wf.elapsed_ms)}
                        {wf.eta_ms ? ` · ETA ${formatDurationMs(wf.eta_ms)}` : ""}
                      </td>
                      <td style={{ textAlign: "right" }} onClick={(e) => e.stopPropagation()}>
                        <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                          <button
                            type="button"
                            className="btn"
                            style={{ minHeight: 28, padding: "0 10px", fontSize: 12 }}
                            onClick={() => void openInspector(wf)}
                          >
                            Inspect
                          </button>
                          <ActionMenu
                            ariaLabel={`Actions for ${wf.workflow_id}`}
                            items={[
                              {
                                id: "inspect",
                                label: "Inspect timeline",
                                icon: <Eye size={13} />,
                                onSelect: () => void openInspector(wf),
                              },
                              {
                                id: "copy",
                                label: "Copy workflow ID",
                                icon: <Copy size={13} />,
                                onSelect: () => void copyWorkflowId(wf.workflow_id),
                              },
                            ]}
                          />
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
          {filtered.length > RUNS_PAGE_SIZE && (
            <div
              style={{
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
                gap: 10,
                padding: "10px 14px",
                borderTop: "1px solid var(--border-hairline)",
                fontSize: 12,
                color: "var(--ink-muted)",
              }}
            >
              <span className="mono">
                Showing {(page - 1) * RUNS_PAGE_SIZE + 1}–
                {Math.min(page * RUNS_PAGE_SIZE, filtered.length)} of {filtered.length}
              </span>
              <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                <button
                  type="button"
                  className="btn"
                  style={{ minHeight: 28, padding: "0 8px", fontSize: 12 }}
                  disabled={page <= 1}
                  onClick={() => setPage((p) => Math.max(1, p - 1))}
                >
                  <ChevronLeft size={13} /> Previous
                </button>
                <span className="mono">
                  {page} / {Math.max(1, Math.ceil(filtered.length / RUNS_PAGE_SIZE))}
                </span>
                <button
                  type="button"
                  className="btn"
                  style={{ minHeight: 28, padding: "0 8px", fontSize: 12 }}
                  disabled={page >= Math.ceil(filtered.length / RUNS_PAGE_SIZE)}
                  onClick={() =>
                    setPage((p) =>
                      Math.min(Math.ceil(filtered.length / RUNS_PAGE_SIZE), p + 1),
                    )
                  }
                >
                  Next <ChevronRight size={13} />
                </button>
              </div>
            </div>
          )}
        </section>
      )}

      {selectedWf && (
        <div
          style={{
            position: "fixed",
            inset: 0,
            background: "rgba(4, 6, 10, 0.72)",
            backdropFilter: "blur(2px)",
            zIndex: 60,
            display: "flex",
            justifyContent: "flex-end",
          }}
          onClick={() => setSelectedWf(null)}
        >
          <aside
            role="dialog"
            aria-modal="true"
            aria-label="Execution Trace and Control Drawer"
            style={{
              width: "min(540px, 100vw)",
              height: "100%",
              background: "var(--bg-code)",
              borderLeft: "1px solid var(--border-hairline)",
              padding: 24,
              overflowY: "auto",
              display: "grid",
              gap: 18,
              alignContent: "start",
            }}
            onClick={(e) => e.stopPropagation()}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12 }}>
              <div>
                <div style={{ fontSize: 11.5, color: "var(--ink-muted)", fontWeight: 500 }}>
                  Trace &amp; control
                </div>
                <div className="mono" style={{ fontSize: 13.5, color: "var(--ink-primary)", marginTop: 4 }}>
                  {selectedWf.workflow_id}
                </div>
              </div>
              <button
                type="button"
                aria-label="Close trace drawer"
                className="btn"
                style={{ minHeight: 32, padding: "0 8px" }}
                onClick={() => setSelectedWf(null)}
              >
                <X size={15} />
              </button>
            </div>

            <div aria-live="polite" style={{ display: drawerMsg || drawerErr ? "block" : "none" }}>
              {drawerMsg && <div className="console-banner-ok">{drawerMsg}</div>}
              {drawerErr && (
                <div role="alert" className="console-banner-err">
                  {drawerErr}
                </div>
              )}
            </div>

            <div className="acct-card" style={{ padding: 14, display: "grid", gap: 10 }}>
              <div className="mono" style={{ fontSize: 12, color: "var(--ink-secondary)" }}>
                Task: {selectedTaskId} · Status: {selectedWf.status} · Epoch:{" "}
                {selectedWf.active_agents?.[0]?.attempt_epoch ?? 1}
              </div>

              {selectedWf.active_agents && selectedWf.active_agents.length > 1 && (
                <select
                  aria-label="Select task in workflow"
                  className="input mono"
                  value={selectedTaskId}
                  onChange={(e) => {
                    const nextId = e.target.value;
                    setSelectedTaskId(nextId);
                    void loadEventsForId(nextId);
                  }}
                  style={{ minHeight: 32, fontSize: 12 }}
                >
                  {selectedWf.active_agents.map((a) => (
                    <option key={a.task_id} value={a.task_id}>
                      {a.agent_id} ({a.task_id.slice(0, 8)}…) · {a.state}
                    </option>
                  ))}
                </select>
              )}

              {isTerminalStatus(selectedWf.status) ? (
                <div style={{ fontSize: 12.5, color: "var(--ink-secondary)", lineHeight: 1.45 }}>
                  This run has finished. You can replay it at $0 or inspect its timeline below.
                </div>
              ) : null}

              <div style={{ display: "flex", gap: 8, flexWrap: "wrap", marginTop: 2 }}>
                <button
                  type="button"
                  className="btn"
                  style={{ minHeight: 32, fontSize: 12.5 }}
                  disabled={busy}
                  onClick={async () => {
                    setBusy(true);
                    setDrawerMsg(null);
                    setDrawerErr(null);
                    try {
                      await onReplayExecution(selectedTaskId);
                      setDrawerMsg("$0 Recorded Replay triggered.");
                      await loadEventsForId(selectedTaskId);
                    } catch (e) {
                      setDrawerErr(e instanceof Error ? e.message : "Replay failed");
                    } finally {
                      setBusy(false);
                    }
                  }}
                >
                  <RotateCcw size={13} aria-hidden="true" />
                  <span>$0 recorded replay</span>
                </button>

                {!isTerminalStatus(selectedWf.status) &&
                  (!confirmCancel ? (
                    <button
                      type="button"
                      className="btn"
                      style={{ minHeight: 32, fontSize: 12.5 }}
                      onClick={() => setConfirmCancel(true)}
                    >
                      <XCircle size={13} aria-hidden="true" />
                      <span>Cancel run</span>
                    </button>
                  ) : (
                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                      <button
                        type="button"
                        className="btn btn-danger btn-sm"
                        disabled={busy}
                        onClick={async () => {
                          setBusy(true);
                          setDrawerErr(null);
                          try {
                            await onCancelTask(selectedTaskId);
                            setConfirmCancel(false);
                            setDrawerMsg(`Cancelled ${selectedTaskId}.`);
                          } catch (e) {
                            setDrawerErr(e instanceof Error ? e.message : "Cancel failed");
                          } finally {
                            setBusy(false);
                          }
                        }}
                      >
                        Cancel run
                      </button>
                      <button
                        type="button"
                        className="btn"
                        style={{ minHeight: 30, fontSize: 12 }}
                        disabled={busy}
                        onClick={() => setConfirmCancel(false)}
                      >
                        Keep running
                      </button>
                    </div>
                  ))}
              </div>
            </div>

            {!isTerminalStatus(selectedWf.status) && (
              <form
                onSubmit={async (e) => {
                  e.preventDefault();
                  if (!steerInput.trim()) return;
                  setBusy(true);
                  setDrawerMsg(null);
                  setDrawerErr(null);
                  try {
                    await onSteerTask(selectedTaskId, steerInput.trim());
                    setSteerInput("");
                    setDrawerMsg("Steering directive delivered to active task.");
                  } catch (err) {
                    setDrawerErr(err instanceof Error ? err.message : "Steering failed");
                  } finally {
                    setBusy(false);
                  }
                }}
                style={{ display: "grid", gap: 8 }}
              >
                <label style={{ fontSize: 12, fontWeight: 500, color: "var(--ink-secondary)" }} htmlFor="steer-msg">
                  Mid-flight steering directive
                </label>
                <div style={{ display: "flex", gap: 8 }}>
                  <input
                    id="steer-msg"
                    className="input"
                    style={{ flex: 1, minHeight: 36 }}
                    value={steerInput}
                    onChange={(e) => setSteerInput(e.target.value)}
                    placeholder="Switch approach or constrain scope…"
                  />
                  <button type="submit" className="btn btn-primary" disabled={busy || !steerInput.trim()}>
                    <Send size={13} aria-hidden="true" />
                    <span>Steer</span>
                  </button>
                </div>
              </form>
            )}

            <div>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 8 }}>
                <div style={{ fontSize: 12, fontWeight: 500, color: "var(--ink-secondary)" }}>
                  Causal event timeline ({events.length})
                </div>
                <button
                  type="button"
                  className="proj-inline-link mono"
                  style={{ fontSize: 11.5 }}
                  disabled={eventsLoading}
                  onClick={() => void loadEventsForId(selectedTaskId)}
                >
                  {eventsLoading ? "Syncing…" : "Refresh events"}
                </button>
              </div>
              {eventsLoading ? (
                <div style={{ display: "grid", gap: 8 }} aria-busy="true">
                  {[1, 2, 3].map((i) => (
                    <div key={i} className="dash-skel" style={{ height: 52 }} />
                  ))}
                </div>
              ) : events.length === 0 ? (
                <div style={{ fontSize: 12.5, color: "var(--ink-muted)", lineHeight: 1.5 }}>
                  No granular execution events were recorded for this task (for example, direct gateway pass-through calls or tasks that failed prior to step dispatch).
                </div>
              ) : (
                <VirtualList
                  items={events}
                  rowHeight={68}
                  height={420}
                  getKey={(ev, idx) => ev.seq_id ?? idx}
                  renderRow={(ev, idx) => {
                    const rowKey = ev.seq_id ?? idx;
                    const isAlert =
                      ev.kind.includes("unknown") ||
                      ev.kind.includes("crash") ||
                      ev.kind.includes("failed");
                    const isOpen = expandedEventKey === rowKey;
                    return (
                      <div
                        style={{
                          padding: "10px 12px",
                          marginBottom: 8,
                          borderRadius: 8,
                          background: "var(--bg-surface)",
                          border: isAlert
                            ? "1px solid var(--status-warn-border, rgba(229, 169, 92, 0.45))"
                            : "1px solid var(--border-hairline)",
                          fontSize: 12.5,
                        }}
                      >
                        <div style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
                          <span className="mono" style={{ color: isAlert ? "var(--status-warn)" : "var(--ink-primary)" }}>
                            {ev.kind}
                          </span>
                          <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                            <span className="mono" style={{ color: "var(--ink-muted)" }}>
                              {ev.attempt_epoch ? `e${ev.attempt_epoch}` : ""}
                            </span>
                            {ev.payload !== undefined && (
                              <button
                                type="button"
                                className="proj-inline-link mono"
                                style={{ fontSize: 10.5 }}
                                onClick={() => setExpandedEventKey(isOpen ? null : rowKey)}
                              >
                                {isOpen ? "Hide JSON" : "Payload JSON"}
                              </button>
                            )}
                          </div>
                        </div>
                        {ev.ts && (
                          <div className="mono" style={{ fontSize: 11, color: "var(--ink-muted)", marginTop: 3 }}>
                            {ev.ts}
                          </div>
                        )}
                        {isOpen && ev.payload !== undefined && (
                          <pre
                            className="mono"
                            style={{
                              margin: "6px 0 0",
                              padding: 8,
                              borderRadius: 6,
                              background: "var(--bg-code)",
                              color: "var(--bg-code-ink)",
                              fontSize: 11,
                              overflowX: "auto",
                            }}
                          >
                            {JSON.stringify(ev.payload, null, 2)}
                          </pre>
                        )}
                      </div>
                    );
                  }}
                />
              )}
            </div>
          </aside>
        </div>
      )}

      {gatewayRunsPanel}
    </div>
  );
};
