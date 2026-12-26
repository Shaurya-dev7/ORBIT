import React, { useEffect, useState } from "react";
import { RefreshCw, RotateCcw, Send, X, XCircle } from "lucide-react";
import type { CloudStreamStatus } from "../lib/useCloudStream";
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
  const [statusFilter, setStatusFilter] = useState<string>("all");
  const [search, setSearch] = useState("");
  const [selectedWf, setSelectedWf] = useState<WorkflowItem | null>(null);
  const [selectedTaskId, setSelectedTaskId] = useState<string>("");
  const [events, setEvents] = useState<ExecutionEventItem[]>([]);
  const [eventsLoading, setEventsLoading] = useState(false);
  const [steerInput, setSteerInput] = useState("");
  const [confirmCancel, setConfirmCancel] = useState(false);
  const [drawerMsg, setDrawerMsg] = useState<string | null>(null);
  const [drawerErr, setDrawerErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const onEsc = (e: KeyboardEvent) => {
      if (e.key === "Escape" && selectedWf) {
        setSelectedWf(null);
      }
    };
    window.addEventListener("keydown", onEsc);
    return () => window.removeEventListener("keydown", onEsc);
  }, [selectedWf]);

  const openInspector = async (wf: WorkflowItem) => {
    const primaryTask = wf.active_agents?.[0]?.task_id ?? wf.workflow_id;
    setSelectedWf(wf);
    setSelectedTaskId(primaryTask);
    setConfirmCancel(false);
    setDrawerMsg(null);
    setDrawerErr(null);
    setEventsLoading(true);
    try {
      const evs = await onLoadEvents(wf.workflow_id);
      setEvents(evs);
    } catch (e) {
      setDrawerErr(e instanceof Error ? e.message : "Failed to load execution timeline");
      setEvents([]);
    } finally {
      setEventsLoading(false);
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
      ? "#4ADE80"
      : streamStatus === "reconnecting"
        ? "#E5A95C"
        : "#8B95A5";

  return (
    <div style={{ display: "grid", gap: 20 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-end", gap: 12, flexWrap: "wrap" }}>
        <div>
          <div className="acct-eyebrow">KERNEL · LIVE EXECUTION</div>
          <div style={{ display: "flex", alignItems: "center", gap: 12, flexWrap: "wrap" }}>
            <h1 className="acct-display-title" style={{ marginBottom: 0 }}>
              LIVE RUNS
            </h1>
            <span className="badge" style={{ cursor: "default" }}>
              <span
                style={{
                  width: 7,
                  height: 7,
                  borderRadius: "50%",
                  background: streamColor,
                }}
                aria-hidden="true"
              />
              <span>{streamLabel}</span>
            </span>
          </div>
          <p className="acct-subtitle" style={{ marginTop: 6 }}>
            Inspect active agent workflows, causal crash-recovery timelines, $0 replay, and mid-flight steering.
          </p>
        </div>

        <button
          type="button"
          className="acct-hairline-btn"
          disabled={loading}
          onClick={onRefresh}
        >
          <RefreshCw size={13} aria-hidden="true" />
          <span>{loading ? "REFRESHING..." : "REFRESH"}</span>
        </button>
      </div>

      {error && (
        <div role="alert" className="console-banner-err">
          {error}
        </div>
      )}

      <div style={{ display: "flex", gap: 10, justifyContent: "space-between", flexWrap: "wrap" }}>
        <div className="acct-seg-group" role="tablist" aria-label="Filter runs by status">
          {(["all", "running", "paused", "completed", "failed"] as const).map((s) => (
            <button
              key={s}
              type="button"
              role="tab"
              aria-selected={statusFilter === s}
              className={`acct-seg-btn ${statusFilter === s ? "is-active" : ""}`}
              onClick={() => setStatusFilter(s)}
            >
              {s[0].toUpperCase() + s.slice(1)}
            </button>
          ))}
        </div>

        <input
          type="search"
          aria-label="Search workflow or task ID"
          className="acct-input mono"
          style={{ maxWidth: 280 }}
          placeholder="Filter by workflow or task ID..."
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
      </div>

      {filtered.length === 0 ? (
        <section className="acct-card" style={{ padding: "28px 22px", display: "grid", gap: 12 }}>
          <div style={{ fontSize: 15, fontWeight: 600, color: "#F4EAD5" }}>
            No matching runs yet
          </div>
          <p style={{ margin: 0, fontSize: 13.5, color: "#8B95A5", maxWidth: "56ch", lineHeight: 1.55 }}>
            Connect an agent via your scoped <code className="mono">orb_...</code> API key or MCP endpoint to stream live executions here.
          </p>
          <button
            type="button"
            className="acct-solid-btn"
            style={{ width: "fit-content" }}
            onClick={onOpenConnect}
          >
            CONNECT AGENT / API KEYS
          </button>
        </section>
      ) : (
        <section className="acct-card" aria-label="Workflow runs">
          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Workflow</th>
                  <th>Status</th>
                  <th>Progress</th>
                  <th>Active Agent / Provider</th>
                  <th>Elapsed</th>
                  <th>Action</th>
                </tr>
              </thead>
              <tbody>
                {filtered.map((wf) => {
                  const agent = wf.active_agents?.[0];
                  return (
                    <tr key={wf.workflow_id}>
                      <td className="mono">{wf.workflow_id}</td>
                      <td>
                        <span className="badge" style={{ cursor: "default" }}>
                          {wf.status}
                        </span>
                      </td>
                      <td className="mono">
                        {Math.round(wf.progress_pct)}% ({wf.completed_tasks}/{wf.total_tasks})
                      </td>
                      <td className="mono" style={{ fontSize: 12, color: "#8B95A5" }}>
                        {agent
                          ? `${agent.agent_id} · e${agent.attempt_epoch} · ${agent.provider || "auto"}`
                          : "—"}
                      </td>
                      <td className="mono">
                        {(wf.elapsed_ms / 1000).toFixed(1)}s
                        {wf.eta_ms ? ` (ETA ${(wf.eta_ms / 1000).toFixed(0)}s)` : ""}
                      </td>
                      <td>
                        <button
                          type="button"
                          className="acct-hairline-btn"
                          onClick={() => void openInspector(wf)}
                        >
                          INSPECT
                        </button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </section>
      )}

      {selectedWf && (
        <div
          style={{
            position: "fixed",
            inset: 0,
            background: "rgba(0, 0, 0, 0.72)",
            zIndex: 80,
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
              background: "#0B0D13",
              borderLeft: "1px solid rgba(244, 234, 213, 0.14)",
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
                <div className="acct-eyebrow">TRACE &amp; CONTROL</div>
                <div className="mono" style={{ fontSize: 14, color: "#F4EAD5", marginTop: 4 }}>
                  {selectedWf.workflow_id}
                </div>
              </div>
              <button
                type="button"
                aria-label="Close trace drawer"
                className="acct-hairline-btn"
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

            <div className="acct-card" style={{ padding: 14, display: "grid", gap: 8 }}>
              <div className="mono" style={{ fontSize: 12, color: "#8B95A5" }}>
                Task: {selectedTaskId} · Status: {selectedWf.status} · Epoch:{" "}
                {selectedWf.active_agents?.[0]?.attempt_epoch ?? 1}
              </div>

              <div style={{ display: "flex", gap: 8, flexWrap: "wrap", marginTop: 4 }}>
                <button
                  type="button"
                  className="acct-hairline-btn"
                  disabled={busy}
                  onClick={async () => {
                    setBusy(true);
                    setDrawerMsg(null);
                    setDrawerErr(null);
                    try {
                      await onReplayExecution(selectedWf.workflow_id);
                      setDrawerMsg("$0 Recorded Replay triggered.");
                      const evs = await onLoadEvents(selectedWf.workflow_id);
                      setEvents(evs);
                    } catch (e) {
                      setDrawerErr(e instanceof Error ? e.message : "Replay failed");
                    } finally {
                      setBusy(false);
                    }
                  }}
                >
                  <RotateCcw size={13} aria-hidden="true" />
                  <span>$0 RECORDED REPLAY</span>
                </button>

                {!confirmCancel ? (
                  <button
                    type="button"
                    className="acct-hairline-btn"
                    onClick={() => setConfirmCancel(true)}
                  >
                    <XCircle size={13} aria-hidden="true" />
                    <span>CANCEL TASK</span>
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
                      CONFIRM CANCEL
                    </button>
                    <button
                      type="button"
                      className="acct-hairline-btn"
                      disabled={busy}
                      onClick={() => setConfirmCancel(false)}
                    >
                      ABORT
                    </button>
                  </div>
                )}
              </div>
            </div>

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
              <label className="acct-kv-label" htmlFor="steer-msg">
                MID-FLIGHT STEERING DIRECTIVE
              </label>
              <div style={{ display: "flex", gap: 8 }}>
                <input
                  id="steer-msg"
                  className="acct-input"
                  value={steerInput}
                  onChange={(e) => setSteerInput(e.target.value)}
                  placeholder="Switch approach or constrain scope..."
                />
                <button type="submit" className="acct-solid-btn" disabled={busy || !steerInput.trim()}>
                  <Send size={13} aria-hidden="true" />
                  <span>STEER</span>
                </button>
              </div>
            </form>

            <div>
              <div className="acct-kv-label" style={{ marginBottom: 8 }}>
                CAUSAL EVENT TIMELINE ({events.length})
              </div>
              {eventsLoading ? (
                <div style={{ fontSize: 13, color: "#8B95A5" }}>Loading timeline...</div>
              ) : events.length === 0 ? (
                <div style={{ fontSize: 13, color: "#8B95A5" }}>No execution events recorded.</div>
              ) : (
                <VirtualList
                  items={events}
                  rowHeight={68}
                  height={420}
                  getKey={(ev, idx) => ev.seq_id ?? idx}
                  renderRow={(ev) => {
                    const isAlert =
                      ev.kind.includes("unknown") ||
                      ev.kind.includes("crash") ||
                      ev.kind.includes("failed");
                    return (
                      <div
                        style={{
                          padding: "10px 12px",
                          marginBottom: 8,
                          borderRadius: 8,
                          background: "#0E1117",
                          border: isAlert
                            ? "1px solid rgba(229, 169, 92, 0.45)"
                            : "1px solid rgba(244, 234, 213, 0.08)",
                          fontSize: 12.5,
                        }}
                      >
                        <div style={{ display: "flex", justifyContent: "space-between", gap: 8 }}>
                          <span className="mono" style={{ color: isAlert ? "#E5A95C" : "#F4EAD5" }}>
                            {ev.kind}
                          </span>
                          <span className="mono" style={{ color: "#8B95A5" }}>
                            {ev.attempt_epoch ? `e${ev.attempt_epoch}` : ""}
                          </span>
                        </div>
                        {ev.ts && (
                          <div className="mono" style={{ fontSize: 11, color: "#8B95A5", marginTop: 3 }}>
                            {ev.ts}
                          </div>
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
