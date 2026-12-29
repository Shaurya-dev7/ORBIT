import React, { useMemo, useState } from "react";
import { ArrowRight, Link2, RefreshCw, ShieldAlert, ShieldCheck, X } from "lucide-react";
import type { ConsoleProject, GatewayRunRecord } from "../lib/consoleApi";

export interface GatewayHandoffRunsPanelProps {
  runs: GatewayRunRecord[];
  projects: ConsoleProject[];
  loading: boolean;
  error?: string | null;
  selectedProjectId: string;
  onProjectFilterChange: (projectId: string) => void;
  onRefresh: () => void;
}

function isTainted(taintState: GatewayRunRecord["taint_state"]): {
  tainted: boolean;
  sources: string[];
} {
  if (!taintState) return { tainted: false, sources: [] };
  if (typeof taintState === "string") {
    const t = taintState.toLowerCase().includes("tainted");
    return { tainted: t, sources: [] };
  }
  const kind = (taintState.kind ?? "").toLowerCase();
  const sources = Array.isArray(taintState.sources) ? taintState.sources : [];
  return { tainted: kind === "tainted" || sources.length > 0, sources };
}

export const GatewayHandoffRunsPanel: React.FC<GatewayHandoffRunsPanelProps> = ({
  runs,
  projects,
  loading,
  error,
  selectedProjectId,
  onProjectFilterChange,
  onRefresh,
}) => {
  const [activeRun, setActiveRun] = useState<GatewayRunRecord | null>(null);
  const [page, setPage] = useState(1);
  const [copiedDigest, setCopiedDigest] = useState(false);
  const PAGE_SIZE = 8;

  React.useEffect(() => {
    if (!activeRun) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setActiveRun(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [activeRun]);

  const runsById = useMemo(() => {
    const map = new Map<string, GatewayRunRecord>();
    for (const r of runs) map.set(r.run_id, r);
    return map;
  }, [runs]);

  const projectNameById = useMemo(() => {
    const map = new Map<string, string>();
    for (const p of projects) map.set(p.project_id, p.name);
    return map;
  }, [projects]);

  return (
    <section
      className="acct-card"
      data-testid="gateway-handoff-runs-panel"
      style={{ display: "flex", flexDirection: "column", gap: "0.85rem", padding: "1.1rem 1.25rem" }}
    >
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: "0.65rem",
        }}
      >
        <div>
          <h3 style={{ margin: 0, fontSize: "0.98rem", fontWeight: 600, color: "var(--ink-primary)" }}>
            Gateway handoffs (Key 1 → Key 2 lineage)
          </h3>
          <p style={{ margin: "0.2rem 0 0", fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
            Inspect automatic context handoffs, selected key names (masked), and taint carryover across gateway calls.
          </p>
        </div>
        <div style={{ display: "inline-flex", alignItems: "center", gap: "0.5rem", flexWrap: "nowrap" }}>
          <select
            aria-label="Filter gateway runs by project"
            className="input"
            value={selectedProjectId}
            onChange={(e) => onProjectFilterChange(e.target.value)}
            style={{ minHeight: 32, padding: "4px 10px", fontSize: "0.78rem", width: "auto" }}
          >
            <option value="all">All projects</option>
            {projects.map((p) => (
              <option key={p.project_id} value={p.project_id}>
                {p.name}
              </option>
            ))}
          </select>
          <button
            type="button"
            className="btn"
            style={{ minHeight: 32, fontSize: "0.78rem", padding: "0 10px", whiteSpace: "nowrap" }}
            onClick={onRefresh}
            disabled={loading}
          >
            <RefreshCw size={13} className={loading ? "is-spinning" : ""} /> Refresh
          </button>
        </div>
      </div>

      {error ? (
        <div
          role="alert"
          style={{
            padding: "0.7rem 0.9rem",
            borderRadius: "8px",
            background: "rgba(248, 113, 113, 0.1)",
            border: "1px solid rgba(248, 113, 113, 0.3)",
            color: "var(--status-danger)",
            fontSize: "0.8rem",
          }}
        >
          {error}
        </div>
      ) : null}

      {loading && runs.length === 0 ? (
        <div className="mono" style={{ fontSize: "0.8rem", color: "var(--ink-muted)", padding: "0.8rem 0" }}>
          Loading gateway handoff runs…
        </div>
      ) : runs.length === 0 ? (
        <div
          style={{
            padding: "1rem",
            borderRadius: "8px",
            border: "1px dashed var(--border-hairline)",
            background: "var(--bg-inset)",
            color: "var(--ink-muted)",
            fontSize: "0.8rem",
          }}
        >
          No gateway handoff runs recorded yet. Send a request with{" "}
          <code className="mono">X-Orbit-Role</code> and pass its{" "}
          <code className="mono">x-orbit-run-id</code> into a second call via{" "}
          <code className="mono">X-Orbit-Context-From</code>.
        </div>
      ) : (
        <div style={{ overflowX: "auto" }}>
          <table style={{ width: "100%", borderCollapse: "collapse", fontSize: "0.78rem" }}>
            <thead>
              <tr style={{ textAlign: "left", color: "var(--ink-muted)", borderBottom: "1px solid rgba(244, 234, 213, 0.1)" }}>
                <th style={{ padding: "0.5rem 0.6rem" }}>Run ID</th>
                <th style={{ padding: "0.5rem 0.6rem" }}>Project</th>
                <th style={{ padding: "0.5rem 0.6rem" }}>Role</th>
                <th style={{ padding: "0.5rem 0.6rem" }}>Selected Key</th>
                <th style={{ padding: "0.5rem 0.6rem" }}>Model</th>
                <th style={{ padding: "0.5rem 0.6rem" }}>Taint</th>
                <th style={{ padding: "0.5rem 0.6rem" }}>Handoff From</th>
              </tr>
            </thead>
            <tbody>
              {runs.slice((page - 1) * PAGE_SIZE, page * PAGE_SIZE).map((run) => {
                const taint = isTainted(run.taint_state);
                const projLabel = run.project_id
                  ? (projectNameById.get(run.project_id) ?? run.project_id)
                  : "Workspace";
                return (
                  <tr
                    key={run.run_id}
                    onClick={() => setActiveRun(run)}
                    style={{
                      cursor: "pointer",
                      borderBottom: "1px solid var(--border-hairline)",
                    }}
                  >
                    <td className="mono" style={{ padding: "0.55rem 0.6rem", color: "var(--ink-primary)" }}>
                      {run.run_id}
                    </td>
                    <td style={{ padding: "0.55rem 0.6rem", color: "var(--ink-secondary)" }}>{projLabel}</td>
                    <td className="mono" style={{ padding: "0.55rem 0.6rem" }}>
                      {run.role ? (
                        <span
                          style={{
                            padding: "0.12rem 0.45rem",
                            borderRadius: "4px",
                            background: "var(--accent-brand-soft)",
                            border: "1px solid var(--accent-brand-border)",
                            color: "var(--accent-brand)",
                          }}
                        >
                          {run.role}
                        </span>
                      ) : (
                        <span style={{ color: "var(--ink-muted)" }}>—</span>
                      )}
                    </td>
                    <td style={{ padding: "0.55rem 0.6rem", color: "var(--ink-secondary)" }}>
                      {run.selected_key_name ?? run.selected_provider}
                    </td>
                    <td className="mono" style={{ padding: "0.55rem 0.6rem", color: "var(--ink-secondary)" }}>
                      {run.selected_model}
                    </td>
                    <td className="mono" style={{ padding: "0.55rem 0.6rem" }}>
                      <span
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: "0.25rem",
                          padding: "0.12rem 0.45rem",
                          borderRadius: "999px",
                          fontSize: "0.7rem",
                          background: taint.tainted
                            ? "rgba(245, 158, 11, 0.14)"
                            : "rgba(16, 185, 129, 0.12)",
                          color: taint.tainted ? "var(--status-warn)" : "var(--status-ok)",
                        }}
                      >
                        {taint.tainted ? <ShieldAlert size={11} /> : <ShieldCheck size={11} />}
                        {taint.tainted ? "tainted" : "clean"}
                      </span>
                    </td>
                    <td className="mono" style={{ padding: "0.55rem 0.6rem" }}>
                      {run.parent_run_ids && run.parent_run_ids.length > 0 ? (
                        <div style={{ display: "flex", gap: "0.3rem", flexWrap: "wrap" }}>
                          {run.parent_run_ids.map((pid) => {
                            const parent = runsById.get(pid);
                            return (
                              <button
                                key={pid}
                                type="button"
                                className="mono"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  if (parent) setActiveRun(parent);
                                }}
                                style={{
                                  display: "inline-flex",
                                  alignItems: "center",
                                  gap: "0.25rem",
                                  padding: "0.12rem 0.45rem",
                                  borderRadius: "4px",
                                  fontSize: "0.7rem",
                                  background: "var(--border-hairline)",
                                  border: "1px solid rgba(244, 234, 213, 0.2)",
                                  color: "var(--ink-primary)",
                                  cursor: "pointer",
                                }}
                              >
                                <Link2 size={10} />
                                {pid}
                                {parent?.role ? ` (${parent.role})` : ""}
                              </button>
                            );
                          })}
                        </div>
                      ) : (
                        <span style={{ color: "var(--ink-muted)" }}>root</span>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
          {runs.length > PAGE_SIZE && (
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", paddingTop: 10, fontSize: 12, color: "var(--ink-muted)" }}>
              <span className="mono">
                Showing {(page - 1) * PAGE_SIZE + 1}–{Math.min(page * PAGE_SIZE, runs.length)} of {runs.length}
              </span>
              <div style={{ display: "inline-flex", gap: 6 }}>
                <button type="button" className="btn" style={{ minHeight: 28, fontSize: 12 }} disabled={page <= 1} onClick={() => setPage((p) => Math.max(1, p - 1))}>
                  Previous
                </button>
                <button type="button" className="btn" style={{ minHeight: 28, fontSize: 12 }} disabled={page >= Math.ceil(runs.length / PAGE_SIZE)} onClick={() => setPage((p) => p + 1)}>
                  Next
                </button>
              </div>
            </div>
          )}
        </div>
      )}

      {activeRun && (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={`Gateway run ${activeRun.run_id}`}
          onClick={() => setActiveRun(null)}
          style={{
            position: "fixed",
            inset: 0,
            zIndex: 65,
            background: "rgba(5, 7, 11, 0.72)",
            display: "flex",
            justifyContent: "flex-end",
          }}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            style={{
              width: "min(480px, 100vw)",
              height: "100%",
              background: "var(--bg-surface)",
              borderLeft: "1px solid var(--border-hairline)",
              padding: "1.25rem",
              display: "flex",
              flexDirection: "column",
              gap: "0.9rem",
              overflowY: "auto",
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <div>
                <h3 className="mono" style={{ margin: 0, fontSize: "0.95rem", color: "var(--ink-primary)" }}>
                  {activeRun.run_id}
                </h3>
                <div className="mono" style={{ fontSize: "0.72rem", color: "var(--ink-muted)", marginTop: 2 }}>
                  {activeRun.selected_key_name ?? activeRun.selected_provider} · {activeRun.selected_model}
                </div>
              </div>
              <button
                type="button"
                className="btn"
                aria-label="Close gateway run drawer"
                style={{ minHeight: 32, padding: "0 0.5rem" }}
                onClick={() => setActiveRun(null)}
              >
                <X size={15} />
              </button>
            </div>

            {activeRun.parent_run_ids.length > 0 && (
              <div
                style={{
                  padding: "0.65rem 0.8rem",
                  borderRadius: "8px",
                  background: "var(--bg-inset)",
                  border: "1px solid rgba(244, 234, 213, 0.1)",
                  display: "flex",
                  alignItems: "center",
                  flexWrap: "wrap",
                  gap: "0.4rem",
                  fontSize: "0.74rem",
                }}
              >
                {activeRun.parent_run_ids.map((pid) => {
                  const p = runsById.get(pid);
                  return (
                    <React.Fragment key={pid}>
                      <span className="mono" style={{ color: "var(--accent-brand)" }}>
                        {pid}{p?.role ? ` (${p.role})` : ""}
                      </span>
                      <ArrowRight size={12} color="var(--ink-muted)" />
                    </React.Fragment>
                  );
                })}
                <span className="mono" style={{ color: "var(--ink-primary)", fontWeight: 600 }}>
                  {activeRun.run_id}{activeRun.role ? ` (${activeRun.role})` : ""}
                </span>
              </div>
            )}

            <div style={{ display: "flex", gap: "0.45rem", flexWrap: "wrap" }}>
              {(() => {
                const t = isTainted(activeRun.taint_state);
                return (
                  <span
                    className="mono"
                    style={{
                      fontSize: "0.72rem",
                      padding: "0.18rem 0.5rem",
                      borderRadius: "999px",
                      background: t.tainted ? "rgba(245, 158, 11, 0.14)" : "rgba(16, 185, 129, 0.12)",
                      color: t.tainted ? "var(--status-warn)" : "var(--status-ok)",
                    }}
                  >
                    Taint: {t.tainted ? `tainted${t.sources.length ? ` (${t.sources.join(", ")})` : ""}` : "clean"}
                  </span>
                );
              })()}
              {activeRun.artifact_digest ? (
                <button
                  type="button"
                  className="mono"
                  onClick={async () => {
                    try {
                      await navigator.clipboard.writeText(`orbit://artifact/${activeRun.artifact_digest}`);
                      setCopiedDigest(true);
                      window.setTimeout(() => setCopiedDigest(false), 1500);
                    } catch {
                      // silent
                    }
                  }}
                  style={{
                    fontSize: "0.72rem",
                    padding: "0.18rem 0.5rem",
                    borderRadius: "6px",
                    background: "var(--bg-inset)",
                    border: "1px solid var(--border-hairline)",
                    color: "var(--ink-primary)",
                    cursor: "pointer",
                  }}
                >
                  {copiedDigest ? "Copied artifact URI" : `orbit://artifact/${activeRun.artifact_digest}`}
                </button>
              ) : null}
            </div>

            <div style={{ display: "flex", flexDirection: "column", gap: "0.35rem" }}>
              <div style={{ fontSize: "0.76rem", color: "var(--ink-muted)", fontWeight: 600 }}>
                Summary Preview
              </div>
              <pre
                className="mono"
                style={{
                  margin: 0,
                  padding: "0.75rem",
                  borderRadius: "8px",
                  background: "var(--bg-inset)",
                  border: "1px solid rgba(244, 234, 213, 0.1)",
                  color: "var(--ink-primary)",
                  fontSize: "0.76rem",
                  whiteSpace: "pre-wrap",
                  wordBreak: "break-word",
                }}
              >
                {activeRun.summary_text || "(empty summary)"}
              </pre>
            </div>
          </div>
        </div>
      )}
    </section>
  );
};
