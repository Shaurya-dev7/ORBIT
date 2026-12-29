import React, { useState } from "react";
import { AlertOctagon, AlertTriangle, RefreshCw, X } from "lucide-react";
import type { ConsoleProject, NamedOrbitApiKey, ProjectLogEntry } from "../lib/consoleApi";

export interface ProjectLogsPanelProps {
  project: ConsoleProject;
  projectKeys: NamedOrbitApiKey[];
  logs: ProjectLogEntry[];
  criticalCount: number;
  warningCount: number;
  loading: boolean;
  error?: string | null;
  severityFilter: "all" | "critical" | "warning" | "info";
  apiKeyFilter: string;
  searchQuery: string;
  onSeverityChange: (sev: "all" | "critical" | "warning" | "info") => void;
  onApiKeyFilterChange: (keyId: string) => void;
  onSearchChange: (q: string) => void;
  onRefresh: () => void;
  onClose: () => void;
  inline?: boolean;
}

export const ProjectLogsPanel: React.FC<ProjectLogsPanelProps> = ({
  project,
  projectKeys,
  logs,
  criticalCount,
  warningCount,
  loading,
  error,
  severityFilter,
  apiKeyFilter,
  searchQuery,
  onSeverityChange,
  onApiKeyFilterChange,
  onSearchChange,
  onRefresh,
  onClose,
  inline = false,
}) => {
  const [expandedLogId, setExpandedLogId] = useState<string | null>(null);

  const panelBody = (
      <div
        onClick={(e) => e.stopPropagation()}
        style={
          inline
            ? {
                width: "100%",
                background: "var(--bg-surface)",
                border: "1px solid var(--border-hairline)",
                borderRadius: "8px",
                padding: "1.1rem",
                display: "flex",
                flexDirection: "column",
                gap: "0.85rem",
              }
            : {
                width: "min(640px, 100vw)",
                height: "100%",
                background: "var(--bg-surface)",
                borderLeft: "1px solid var(--border-hairline)",
                display: "flex",
                flexDirection: "column",
                overflow: "hidden",
              }
        }
      >
        <div
          style={
            inline
              ? { display: "flex", justifyContent: "space-between", alignItems: "center", gap: "0.5rem" }
              : {
                  position: "sticky",
                  top: 0,
                  zIndex: 2,
                  flexShrink: 0,
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                  gap: "0.5rem",
                  padding: "1.1rem 1.2rem 0.85rem",
                  background: "var(--bg-surface)",
                  borderBottom: "1px solid rgba(244, 234, 213, 0.1)",
                }
          }
        >
          <div>
            <h3 style={{ margin: 0, fontSize: "1.02rem", color: "var(--ink-primary)" }}>
              Project Logs · {project.name}
            </h3>
            <div className="mono" style={{ fontSize: "0.72rem", color: "var(--ink-muted)", marginTop: 2 }}>
              slug: {project.slug} · {criticalCount} critical · {warningCount} warnings
            </div>
          </div>
          {!inline && (
            <button type="button" className="btn" aria-label="Close project logs" style={{ minHeight: 32, padding: "0 0.5rem", flexShrink: 0 }} onClick={onClose}>
              <X size={15} />
            </button>
          )}
        </div>

        <div
          style={
            inline
              ? { display: "flex", flexDirection: "column", gap: "0.85rem" }
              : {
                  flex: 1,
                  overflowY: "auto",
                  padding: "0.85rem 1.2rem 1.2rem",
                  display: "flex",
                  flexDirection: "column",
                  gap: "0.85rem",
                }
          }
        >

        {/* Filter Bar */}
        <div style={{ display: "flex", gap: "0.4rem", flexWrap: "wrap", alignItems: "center" }}>
          {(
            [
              ["all", "All"],
              ["critical", `Critical Only (${criticalCount})`],
              ["warning", `Warnings (${warningCount})`],
            ] as const
          ).map(([val, label]) => (
            <button
              key={val}
              type="button"
              className="mono"
              onClick={() => onSeverityChange(val)}
              style={{
                padding: "0.3rem 0.6rem",
                fontSize: "0.72rem",
                borderRadius: "5px",
                border:
                  severityFilter === val
                    ? val === "critical"
                      ? "1px solid var(--status-danger)"
                      : "1px solid var(--accent-brand)"
                    : "1px solid var(--border-hairline)",
                background:
                  severityFilter === val
                    ? val === "critical"
                      ? "rgba(239, 68, 68, 0.18)"
                      : "rgba(229, 169, 92, 0.16)"
                    : "var(--bg-inset)",
                color:
                  severityFilter === val
                    ? val === "critical"
                      ? "var(--status-danger)"
                      : "var(--ink-primary)"
                    : "var(--ink-muted)",
                cursor: "pointer",
              }}
            >
              {label}
            </button>
          ))}
          <select
            aria-label="Filter logs by API key"
            className="input"
            value={apiKeyFilter}
            onChange={(e) => onApiKeyFilterChange(e.target.value)}
            style={{ minHeight: 30, padding: "2px 8px", fontSize: "0.74rem" }}
          >
            <option value="all">All API Keys</option>
            {projectKeys.map((k) => (
              <option key={k.key_id} value={k.key_id}>
                {k.name}
              </option>
            ))}
          </select>
          <input
            type="search"
            aria-label="Search project logs"
            className="input"
            placeholder="Search code, model, key…"
            value={searchQuery}
            onChange={(e) => onSearchChange(e.target.value)}
            style={{ minHeight: 30, flex: 1, minWidth: 140, padding: "2px 8px", fontSize: "0.74rem" }}
          />
          <button
            type="button"
            className="btn"
            style={{ minHeight: 30, padding: "0 0.55rem", fontSize: "0.74rem" }}
            onClick={onRefresh}
            disabled={loading}
          >
            <RefreshCw size={12} /> Refresh
          </button>
        </div>

        {error && (
          <div role="alert" style={{ padding: "0.65rem", borderRadius: "6px", background: "rgba(239,68,68,0.12)", color: "var(--status-danger)", fontSize: "0.78rem" }}>
            {error}
          </div>
        )}

        {criticalCount > 0 && severityFilter !== "warning" && (
          <div
            style={{
              display: "flex",
              alignItems: "center",
              gap: "0.5rem",
              padding: "0.6rem 0.8rem",
              borderRadius: "7px",
              background: "rgba(239, 68, 68, 0.14)",
              border: "1px solid rgba(239, 68, 68, 0.4)",
              color: "var(--status-danger)",
              fontSize: "0.78rem",
            }}
          >
            <AlertOctagon size={15} />
            <strong>{criticalCount} critical event{criticalCount === 1 ? "" : "s"}</strong> detected on this project.
          </div>
        )}

        {loading && logs.length === 0 ? (
          <div className="mono" style={{ fontSize: "0.78rem", color: "var(--ink-muted)" }}>
            Loading project logs…
          </div>
        ) : logs.length === 0 ? (
          <div style={{ padding: "1rem", borderRadius: "8px", background: "var(--bg-inset)", border: "1px dashed var(--border-hairline)", color: "var(--ink-muted)", fontSize: "0.8rem" }}>
            No matching log events recorded for this project yet.
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: "0.5rem" }}>
            {logs.map((entry) => {
              const isCritical = entry.severity === "critical";
              const isWarning = entry.severity === "warning";
              const isOpen = expandedLogId === entry.log_id;
              return (
                <div
                  key={entry.log_id}
                  data-severity={entry.severity}
                  onClick={() => setExpandedLogId(isOpen ? null : entry.log_id)}
                  style={{
                    padding: "0.65rem 0.8rem",
                    borderRadius: "7px",
                    background: isCritical
                      ? "rgba(239, 68, 68, 0.08)"
                      : isWarning
                        ? "rgba(245, 158, 11, 0.07)"
                        : "var(--bg-inset)",
                    border: "1px solid var(--border-hairline)",
                    borderLeft: isCritical
                      ? "4px solid var(--status-danger)"
                      : isWarning
                        ? "4px solid var(--status-warn)"
                        : "4px solid rgba(148, 163, 184, 0.35)",
                    cursor: "pointer",
                    display: "flex",
                    flexDirection: "column",
                    gap: "0.3rem",
                  }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: "0.45rem", flexWrap: "wrap" }}>
                    <div style={{ display: "flex", alignItems: "center", gap: "0.4rem", flexWrap: "wrap" }}>
                      {isCritical ? (
                        <span
                          className="mono"
                          style={{
                            display: "inline-flex",
                            alignItems: "center",
                            gap: "0.2rem",
                            fontSize: "0.66rem",
                            fontWeight: 700,
                            padding: "0.1rem 0.42rem",
                            borderRadius: "4px",
                            background: "var(--status-danger)",
                            color: "#FFFFFF",
                          }}
                        >
                          <AlertOctagon size={10} /> CRITICAL
                        </span>
                      ) : isWarning ? (
                        <span
                          className="mono"
                          style={{
                            display: "inline-flex",
                            alignItems: "center",
                            gap: "0.2rem",
                            fontSize: "0.66rem",
                            fontWeight: 700,
                            padding: "0.1rem 0.42rem",
                            borderRadius: "4px",
                            background: "rgba(245, 158, 11, 0.2)",
                            color: "var(--status-warn)",
                          }}
                        >
                          <AlertTriangle size={10} /> WARNING
                        </span>
                      ) : (
                        <span className="mono" style={{ fontSize: "0.66rem", color: "var(--ink-secondary)" }}>
                          INFO
                        </span>
                      )}
                      {entry.code ? (
                        <code className="mono" style={{ fontSize: "0.74rem", color: "var(--ink-primary)" }}>
                          {entry.code}
                        </code>
                      ) : null}
                      {entry.api_key_name ? (
                        <span className="mono" style={{ fontSize: "0.68rem", color: "var(--accent-brand)" }}>
                          key: {entry.api_key_name}
                        </span>
                      ) : null}
                    </div>
                    <span className="mono" style={{ fontSize: "0.68rem", color: "var(--ink-muted)" }}>
                      {entry.timestamp.slice(0, 19).replace("T", " ")}
                    </span>
                  </div>
                  <div style={{ fontSize: "0.78rem", color: "var(--ink-primary)" }}>{entry.message}</div>
                  {isOpen && (
                    <pre
                      className="mono"
                      style={{
                        margin: "0.25rem 0 0",
                        padding: "0.55rem",
                        borderRadius: "5px",
                        background: "var(--bg-inset)",
                        color: "var(--ink-secondary)",
                        fontSize: "0.7rem",
                        overflowX: "auto",
                      }}
                    >
                      {JSON.stringify(
                        {
                          api_key_name: entry.api_key_name,
                          model: entry.model,
                          provider_key_name: entry.provider_key_name,
                          http_status: entry.http_status,
                          latency_ms: entry.latency_ms,
                          cost_usd: `$${(entry.cost_nano_usd / 1_000_000_000).toFixed(6)}`,
                          code: entry.code,
                          details: entry.details,
                        },
                        null,
                        2,
                      )}
                    </pre>
                  )}
                </div>
              );
            })}
          </div>
        )}
        </div>
      </div>
  );

  if (inline) {
    return (
      <div data-testid="project-logs-panel" style={{ width: "100%" }}>
        {panelBody}
      </div>
    );
  }

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={`Logs for ${project.name}`}
      data-testid="project-logs-panel"
      onClick={onClose}
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 70,
        background: "rgba(5, 7, 11, 0.76)",
        display: "flex",
        justifyContent: "flex-end",
      }}
    >
      {panelBody}
    </div>
  );
};
