import React, { useState } from "react";
import { Download, RefreshCw, ShieldAlert } from "lucide-react";
import type { TenantDashboardData } from "../lib/consoleApi";
import { getProviderHealthMeta } from "../lib/providerHealth";
import { type DisplayUnit, formatMoney, formatSignedMoney, formatTokens } from "../lib/units";
import { DashboardCharts } from "./DashboardCharts";

export interface DashboardViewProps {
  data: TenantDashboardData | null;
  loading: boolean;
  error: string | null;
  advancedMode: boolean;
  unit: DisplayUnit;
  onUnitChange: (unit: DisplayUnit) => void;
  inrPerUsd: number;
  range: "today" | "7d" | "30d" | "custom";
  onRangeChange: (range: "today" | "7d" | "30d" | "custom") => void;
  customFrom: string;
  customTo: string;
  onCustomDatesChange: (from: string, to: string) => void;
  projectId: string;
  onProjectChange: (projectId: string) => void;
  onRefresh: () => void;
  onOpenRecharge: () => void;
  onVerifyKey: (keyId: string) => Promise<void>;
  onRenameKey: (keyId: string, name: string) => Promise<void>;
  onRenameOrbitKey: (keyId: string, name: string) => Promise<void>;
  onRevokeOrbitKey: (keyId: string) => Promise<void>;
  onExportCsv: () => Promise<void>;
}

export const DashboardView: React.FC<DashboardViewProps> = ({
  data,
  loading,
  error,
  advancedMode,
  unit,
  onUnitChange,
  inrPerUsd,
  range,
  onRangeChange,
  customFrom,
  customTo,
  onCustomDatesChange,
  projectId,
  onProjectChange,
  onRefresh,
  onOpenRecharge,
  onVerifyKey,
  onRenameKey,
  onRenameOrbitKey,
  onRevokeOrbitKey,
  onExportCsv,
}) => {
  const [keyTab, setKeyTab] = useState<"provider" | "orbit">("provider");
  const [incidentFilter, setIncidentFilter] = useState<
    "all" | "crash" | "failover" | "loop" | "pii" | "budget"
  >("all");
  const [ledgerFilter, setLedgerFilter] = useState<"all" | "recharge" | "deduction">("all");
  const [expandedIncidentIdx, setExpandedIncidentIdx] = useState<number | null>(null);

  if (loading && !data) {
    return (
      <div style={{ display: "flex", flexDirection: "column", gap: "1rem" }}>
        <div className="card" style={{ height: 64, opacity: 0.6 }}>
          Loading dashboard metrics...
        </div>
        <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(200px, 1fr))", gap: "0.75rem" }}>
          {[1, 2, 3, 4, 5].map((i) => (
            <div key={i} className="card" style={{ height: 110, opacity: 0.5 }} />
          ))}
        </div>
      </div>
    );
  }

  if (error && !data) {
    return (
      <div
        className="acct-card"
        style={{
          borderColor: "rgba(248, 113, 113, 0.35)",
          padding: "20px 22px",
          display: "grid",
          gap: 10,
        }}
      >
        <div style={{ fontWeight: 600, fontSize: 14, color: "#FCA5A5" }}>
          Unable to load dashboard
        </div>
        <p style={{ margin: 0, color: "#8B95A5", fontSize: 13 }}>{error}</p>
        {error.includes("not found") && (
          <p style={{ margin: 0, color: "#9AA3B2", fontSize: 12.5 }}>
            Your local <code>orbitd</code> binary may be from an older build — restart it with{" "}
            <code className="mono">.\scripts\dev-stack.ps1</code> to serve the latest dashboard route.
          </p>
        )}
        <div>
          <button type="button" className="acct-solid-btn" onClick={onRefresh}>
            RETRY
          </button>
        </div>
      </div>
    );
  }

  if (!data || !data.kpis) {
    return (
      <div className="card" style={{ borderColor: "var(--border-hairline)", padding: "1.5rem" }}>
        <div style={{ fontWeight: 600, color: "#f5f6f8" }}>Dashboard metrics unavailable</div>
        <p style={{ color: "#b7becb", fontSize: "0.86rem" }}>
          The backend returned an incomplete dashboard payload. Try refreshing or check that orbitd is up to date.
        </p>
        <button type="button" className="btn btn-primary" onClick={onRefresh}>
          Retry
        </button>
      </div>
    );
  }

  const { kpis } = data;
  const filteredIncidents = (data.incident_feed ?? []).filter((inc) =>
    incidentFilter === "all" ? true : inc.category === incidentFilter,
  );
  const filteredLedger = (data.ledger ?? []).filter((row) =>
    ledgerFilter === "all" ? true : row.entry_type === ledgerFilter,
  );

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "1.25rem" }}>
      <h1 className="sr-only">Dashboard</h1>
      {/* Global Filter Bar */}
      <div
        className="card"
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: "0.75rem",
          background: "#0C0E13",
        }}
      >
        <div style={{ display: "flex", gap: "0.35rem", flexWrap: "wrap", alignItems: "center" }}>
          {(["today", "7d", "30d", "custom"] as const).map((r) => (
            <button
              key={r}
              type="button"
              onClick={() => onRangeChange(r)}
              className="mono"
              style={{
                padding: "0.35rem 0.65rem",
                fontSize: "0.76rem",
                borderRadius: "5px",
                border: "1px solid #1F232D",
                background: range === r ? "#F5F6F8" : "#08090C",
                color: range === r ? "#08090C" : "#B0B8C9",
                cursor: "pointer",
              }}
            >
              {r === "today" ? "Today" : r.toUpperCase()}
            </button>
          ))}
          {range === "custom" && (
            <div style={{ display: "flex", gap: "0.35rem", alignItems: "center" }}>
              <input
                type="date"
                value={customFrom}
                onChange={(e) => onCustomDatesChange(e.target.value, customTo)}
                className="input"
                style={{ minHeight: 34, padding: "0 0.5rem" }}
              />
              <span style={{ color: "#8F99AD" }}>→</span>
              <input
                type="date"
                value={customTo}
                onChange={(e) => onCustomDatesChange(customFrom, e.target.value)}
                className="input"
                style={{ minHeight: 34, padding: "0 0.5rem" }}
              />
            </div>
          )}
        </div>

        <div style={{ display: "flex", gap: "0.5rem", flexWrap: "wrap", alignItems: "center" }}>
          <select
            aria-label="Filter by project"
            value={projectId}
            onChange={(e) => onProjectChange(e.target.value)}
            className="input"
            style={{ minHeight: 36, minWidth: 160 }}
          >
            <option value="all">All Projects</option>
            {data.project_summaries.map((p) => (
              <option key={p.project_id} value={p.project_id}>
                {p.name}
              </option>
            ))}
          </select>

          <div
            role="group"
            aria-label="Display currency unit"
            style={{
              display: "inline-flex",
              border: "1px solid #1F232D",
              borderRadius: "6px",
              overflow: "hidden",
            }}
          >
            {(
              [
                ["coins", "ORBIT Coins"],
                ["usd", "USD ($)"],
                ["inr", "INR (₹)"],
              ] as const
            ).map(([u, label]) => (
              <button
                key={u}
                type="button"
                onClick={() => onUnitChange(u)}
                className="mono"
                style={{
                  padding: "0.35rem 0.6rem",
                  fontSize: "0.75rem",
                  border: "none",
                  background: unit === u ? "#F5F6F8" : "#08090C",
                  color: unit === u ? "#08090C" : "#B0B8C9",
                  cursor: "pointer",
                }}
              >
                {label}
              </button>
            ))}
          </div>

          <button
            type="button"
            className="btn"
            style={{ minHeight: 36, padding: "0 0.7rem", fontSize: "0.8rem" }}
            onClick={onRefresh}
          >
            <RefreshCw size={14} /> Refresh
          </button>
        </div>
      </div>

      {/* Section 1: Top 5 KPI Cards */}
      <div
        style={{
          display: "grid",
          gridTemplateColumns: "repeat(auto-fit, minmax(210px, 1fr))",
          gap: "0.85rem",
        }}
      >
        {/* KPI 1 */}
        <div className="card" data-testid="kpi-orbit-balance">
          <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
            ORBIT RECHARGE LEFT
          </div>
          <div className="mono" style={{ fontSize: "1.4rem", fontWeight: 700, marginTop: "0.3rem" }}>
            {formatMoney(kpis.orbit_balance_nano_usd, unit, inrPerUsd)}
          </div>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginTop: "0.55rem" }}>
            <span className="mono" style={{ fontSize: "0.7rem", color: "#10B981" }}>
              {kpis.enforce_credits ? "$0.00 Hard-Stop" : "Soft Tracking"}
            </span>
            <button
              type="button"
              onClick={onOpenRecharge}
              className="mono"
              style={{
                padding: "0.2rem 0.5rem",
                fontSize: "0.72rem",
                borderRadius: "4px",
                background: "#F5F6F8",
                color: "#08090C",
                border: "none",
                cursor: "pointer",
                fontWeight: 600,
              }}
            >
              + Recharge
            </button>
          </div>
        </div>

        {/* KPI 2 */}
        <div className="card" data-testid="kpi-provider-bill">
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <span className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
              APPROX AI PROVIDER BILL
            </span>
            <span
              className="mono"
              style={{
                fontSize: "0.66rem",
                padding: "0.1rem 0.35rem",
                borderRadius: "4px",
                background: "#181C27",
                color: kpis.tokens_exact_ratio >= 0.9 ? "#10B981" : "#F59E0B",
              }}
            >
              {kpis.tokens_exact_ratio >= 0.9 ? "Exact" : "Est."}
            </span>
          </div>
          <div className="mono" style={{ fontSize: "1.4rem", fontWeight: 700, marginTop: "0.3rem" }}>
            {formatMoney(kpis.approx_provider_bill_nano_usd, unit, inrPerUsd)}
          </div>
          <div className="mono" style={{ fontSize: "0.72rem", color: "#B0B8C9", marginTop: "0.45rem" }}>
            Est. via ORBIT · {formatTokens(kpis.tokens_in)} in / {formatTokens(kpis.tokens_out)} out /{" "}
            {formatTokens(kpis.tokens_cached)} cached
          </div>
        </div>

        {/* KPI 3 */}
        <div className="card" data-testid="kpi-work-completed">
          <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
            TOTAL WORK COMPLETED
          </div>
          <div className="mono" style={{ fontSize: "1.4rem", fontWeight: 700, marginTop: "0.3rem" }}>
            {kpis.total_requests.toLocaleString("en-US")} reqs
          </div>
          <div className="mono" style={{ fontSize: "0.72rem", color: "#B0B8C9", marginTop: "0.45rem" }}>
            {kpis.total_runs} runs · {kpis.success_rate_pct.toFixed(1)}% ok · p50 {kpis.p50_latency_ms}ms
          </div>
        </div>

        {/* KPI 4 */}
        <div className="card" data-testid="kpi-crashes-failovers">
          <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
            CRASHES &amp; FAILOVERS
          </div>
          <div className="mono" style={{ fontSize: "1.4rem", fontWeight: 700, marginTop: "0.3rem" }}>
            {(kpis.crashes_recovered + kpis.failovers_recovered).toLocaleString("en-US")} recovered
          </div>
          <div className="mono" style={{ fontSize: "0.72rem", color: "#10B981", marginTop: "0.45rem" }}>
            {kpis.failovers_recovered} key failovers · {kpis.crashes_recovered} crashes · 0 duplicates
          </div>
        </div>

        {/* KPI 5 */}
        <div className="card" data-testid="kpi-money-saved">
          <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
            MONEY SAVED BY ORBIT
          </div>
          <div className="mono" style={{ fontSize: "1.4rem", fontWeight: 700, marginTop: "0.3rem", color: "#10B981" }}>
            {formatMoney(kpis.estimated_saved_nano_usd, unit, inrPerUsd)}
          </div>
          <div className="mono" style={{ fontSize: "0.72rem", color: "#B0B8C9", marginTop: "0.45rem" }}>
            {kpis.loops_stopped} loops stopped · {kpis.pii_masked_count} PII masked
          </div>
        </div>
      </div>

      {/* Section 2: 4 Interactive Charts */}
      <DashboardCharts data={data} unit={unit} inrPerUsd={inrPerUsd} />

      {/* Section 3: Named API Keys Health & Work Table */}
      <section className="card" style={{ display: "flex", flexDirection: "column", gap: "0.85rem" }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
          <h3 style={{ margin: 0, fontSize: "1rem" }}>Named API Keys Health &amp; Work</h3>
          <div style={{ display: "flex", gap: "0.35rem" }}>
            <button
              type="button"
              onClick={() => setKeyTab("provider")}
              className="mono"
              style={{
                padding: "0.32rem 0.65rem",
                fontSize: "0.75rem",
                borderRadius: "5px",
                border: "1px solid #1F232D",
                background: keyTab === "provider" ? "#F5F6F8" : "#08090C",
                color: keyTab === "provider" ? "#08090C" : "#B0B8C9",
                cursor: "pointer",
              }}
            >
              AI Provider Keys ({data.provider_key_stats.length})
            </button>
            <button
              type="button"
              onClick={() => setKeyTab("orbit")}
              className="mono"
              style={{
                padding: "0.32rem 0.65rem",
                fontSize: "0.75rem",
                borderRadius: "5px",
                border: "1px solid #1F232D",
                background: keyTab === "orbit" ? "#F5F6F8" : "#08090C",
                color: keyTab === "orbit" ? "#08090C" : "#B0B8C9",
                cursor: "pointer",
              }}
            >
              ORBIT Access Keys ({data.orbit_api_key_stats.length})
            </button>
          </div>
        </div>

        {keyTab === "provider" ? (
          <div style={{ overflowX: "auto" }}>
            <table style={{ width: "100%", borderCollapse: "collapse", fontSize: "0.8rem" }}>
              <thead>
                <tr className="mono" style={{ textAlign: "left", color: "#8F99AD", borderBottom: "1px solid #1F232D" }}>
                  <th style={{ padding: "0.5rem" }}>Key</th>
                  <th style={{ padding: "0.5rem" }}>Reqs / Share</th>
                  <th style={{ padding: "0.5rem" }}>Tokens (In/Out)</th>
                  <th style={{ padding: "0.5rem" }}>429 / 5xx / Failovers</th>
                  <th style={{ padding: "0.5rem" }}>p50 / p95</th>
                  <th style={{ padding: "0.5rem" }}>Approx Cost &amp; Remaining</th>
                  <th style={{ padding: "0.5rem" }}>Actions</th>
                </tr>
              </thead>
              <tbody>
                {data.provider_key_stats.length === 0 ? (
                  <tr>
                    <td colSpan={7} style={{ padding: "1.25rem", textAlign: "center", color: "#8F99AD" }}>
                      No AI provider keys configured yet.
                    </td>
                  </tr>
                ) : (
                  data.provider_key_stats.map((k) => {
                    const health = getProviderHealthMeta(k.enabled, k.health_status);
                    return (
                    <tr key={k.key_id} style={{ borderBottom: "1px solid #1F232D" }}>
                      <td style={{ padding: "0.55rem 0.5rem" }}>
                        <div style={{ display: "flex", alignItems: "center", gap: "0.45rem", flexWrap: "wrap" }}>
                          <span
                            aria-hidden="true"
                            style={{
                              width: 8,
                              height: 8,
                              borderRadius: "50%",
                              background: health.dotColor,
                              flexShrink: 0,
                            }}
                          />
                          <span style={{ fontWeight: 600 }}>{k.name}</span>
                          <span
                            className="mono"
                            style={{
                              fontSize: "0.68rem",
                              padding: "0.1rem 0.4rem",
                              borderRadius: "999px",
                              background: health.pillBg,
                              border: `1px solid ${health.pillBorder}`,
                              color: health.pillColor,
                            }}
                          >
                            {health.label}
                          </span>
                        </div>
                        <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD", marginTop: "0.15rem" }}>
                          {k.provider} · {k.key_hint} · #{k.priority_rank + 1} · {k.enabled ? "ON" : "PAUSED"}
                        </div>
                      </td>
                      <td className="mono" style={{ padding: "0.55rem 0.5rem" }}>
                        {k.requests} ({k.traffic_share_pct.toFixed(0)}%)
                      </td>
                      <td className="mono" style={{ padding: "0.55rem 0.5rem" }}>
                        {formatTokens(k.tokens_in)} / {formatTokens(k.tokens_out)}
                      </td>
                      <td className="mono" style={{ padding: "0.55rem 0.5rem" }}>
                        {k.rate_limited_429} / {k.upstream_errors_5xx} / {k.failovers_away}
                      </td>
                      <td className="mono" style={{ padding: "0.55rem 0.5rem" }}>
                        {k.p50_ms}ms / {k.p95_ms}ms
                      </td>
                      <td className="mono" style={{ padding: "0.55rem 0.5rem" }}>
                        <div>{formatMoney(k.approx_cost_nano_usd, unit, inrPerUsd)}</div>
                        {k.estimated_remaining_nano_usd != null && (
                          <div style={{ fontSize: "0.7rem", color: "#10B981" }}>
                            Rem: {formatMoney(k.estimated_remaining_nano_usd, unit, inrPerUsd)}
                          </div>
                        )}
                      </td>
                      <td style={{ padding: "0.55rem 0.5rem" }}>
                        <div style={{ display: "flex", gap: "0.35rem" }}>
                          <button
                            type="button"
                            className="btn"
                            style={{ minHeight: 28, padding: "0 0.5rem", fontSize: "0.72rem" }}
                            onClick={() => onVerifyKey(k.key_id)}
                          >
                            Test
                          </button>
                          <button
                            type="button"
                            className="btn"
                            style={{ minHeight: 28, padding: "0 0.5rem", fontSize: "0.72rem" }}
                            onClick={() => {
                              const next = window.prompt("Rename provider key:", k.name);
                              if (next && next.trim()) void onRenameKey(k.key_id, next.trim());
                            }}
                          >
                            Rename
                          </button>
                        </div>
                      </td>
                    </tr>
                    );
                  })
                )}
              </tbody>
            </table>
          </div>
        ) : (
          <div style={{ overflowX: "auto" }}>
            <table style={{ width: "100%", borderCollapse: "collapse", fontSize: "0.8rem" }}>
              <thead>
                <tr className="mono" style={{ textAlign: "left", color: "#8F99AD", borderBottom: "1px solid #1F232D" }}>
                  <th style={{ padding: "0.5rem" }}>Access Key</th>
                  <th style={{ padding: "0.5rem" }}>Project Scope</th>
                  <th style={{ padding: "0.5rem" }}>Total Calls</th>
                  <th style={{ padding: "0.5rem" }}>Projects Touched</th>
                  <th style={{ padding: "0.5rem" }}>Status</th>
                  <th style={{ padding: "0.5rem" }}>Actions</th>
                </tr>
              </thead>
              <tbody>
                {data.orbit_api_key_stats.map((ak) => (
                  <tr key={ak.key_id} style={{ borderBottom: "1px solid #1F232D" }}>
                    <td style={{ padding: "0.55rem 0.5rem" }}>
                      <strong>{ak.name}</strong>{" "}
                      <span className="mono" style={{ color: "#8F99AD", fontSize: "0.72rem" }}>
                        ({ak.role})
                      </span>
                    </td>
                    <td className="mono" style={{ padding: "0.55rem 0.5rem" }}>
                      {ak.project_name ?? "All Projects"}
                    </td>
                    <td className="mono" style={{ padding: "0.55rem 0.5rem" }}>{ak.requests}</td>
                    <td className="mono" style={{ padding: "0.55rem 0.5rem" }}>{ak.projects_touched}</td>
                    <td className="mono" style={{ padding: "0.55rem 0.5rem", color: ak.revoked ? "#F87171" : "#10B981" }}>
                      {ak.revoked ? "Revoked" : "Active"}
                    </td>
                    <td style={{ padding: "0.55rem 0.5rem" }}>
                      {!ak.revoked && (
                        <div style={{ display: "flex", gap: "0.35rem" }}>
                          <button
                            type="button"
                            className="btn"
                            style={{ minHeight: 28, padding: "0 0.5rem", fontSize: "0.72rem" }}
                            onClick={() => {
                              const next = window.prompt("Rename access key:", ak.name);
                              if (next && next.trim()) void onRenameOrbitKey(ak.key_id, next.trim());
                            }}
                          >
                            Rename
                          </button>
                          <button
                            type="button"
                            className="btn"
                            style={{ minHeight: 28, padding: "0 0.5rem", fontSize: "0.72rem", color: "#F87171" }}
                            onClick={() => onRevokeOrbitKey(ak.key_id)}
                          >
                            Revoke
                          </button>
                        </div>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      {/* Section 4: Crash, Recovery & Protection Log */}
      <section className="card" style={{ display: "flex", flexDirection: "column", gap: "0.75rem" }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
          <div style={{ display: "flex", alignItems: "center", gap: "0.5rem" }}>
            <ShieldAlert size={17} color="#E5984B" />
            <h3 style={{ margin: 0, fontSize: "1rem" }}>Crash, Recovery &amp; Protection Log</h3>
          </div>
          <div style={{ display: "flex", gap: "0.3rem", flexWrap: "wrap" }}>
            {(["all", "crash", "failover", "loop", "pii", "budget"] as const).map((cat) => (
              <button
                key={cat}
                type="button"
                onClick={() => setIncidentFilter(cat)}
                className="mono"
                style={{
                  padding: "0.28rem 0.55rem",
                  fontSize: "0.72rem",
                  borderRadius: "5px",
                  border: "1px solid #1F232D",
                  background: incidentFilter === cat ? "#F5F6F8" : "#08090C",
                  color: incidentFilter === cat ? "#08090C" : "#B0B8C9",
                  cursor: "pointer",
                }}
              >
                {cat.toUpperCase()}
              </button>
            ))}
          </div>
        </div>
        {filteredIncidents.length === 0 ? (
          <div className="mono" style={{ padding: "1.25rem 0", textAlign: "center", color: "#8F99AD", fontSize: "0.8rem" }}>
            No crashes, failovers, or guardrail blocks in this filter.
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: "0.45rem" }}>
            {filteredIncidents.map((inc, idx) => (
              <div
                key={`${inc.ts}-${idx}`}
                style={{
                  padding: "0.65rem 0.85rem",
                  background: "#0C0E13",
                  borderRadius: "6px",
                  border: "1px solid #1F232D",
                  fontSize: "0.82rem",
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", flexWrap: "wrap", gap: "0.5rem" }}>
                  <div>
                    <span className="mono" style={{ color: "#E5984B", marginRight: "0.5rem", fontSize: "0.74rem" }}>
                      [{inc.category.toUpperCase()}]
                    </span>
                    <span>{inc.plain_summary}</span>
                  </div>
                  <div style={{ display: "flex", gap: "0.6rem", alignItems: "center" }}>
                    {inc.saved_nano_usd > 0 && (
                      <span className="mono" style={{ color: "#10B981", fontSize: "0.75rem" }}>
                        Saved {formatMoney(inc.saved_nano_usd, unit, inrPerUsd)}
                      </span>
                    )}
                    {advancedMode && (
                      <button
                        type="button"
                        className="mono"
                        style={{
                          fontSize: "0.7rem",
                          background: "transparent",
                          border: "1px solid #1F232D",
                          color: "#8F99AD",
                          borderRadius: "4px",
                          padding: "0.15rem 0.4rem",
                          cursor: "pointer",
                        }}
                        onClick={() => setExpandedIncidentIdx(expandedIncidentIdx === idx ? null : idx)}
                      >
                        {expandedIncidentIdx === idx ? "Hide Raw" : "Raw"}
                      </button>
                    )}
                  </div>
                </div>
                {advancedMode && expandedIncidentIdx === idx && (
                  <div className="mono" style={{ marginTop: "0.4rem", fontSize: "0.72rem", color: "#8F99AD" }}>
                    task_id={inc.task_id ?? "none"} · epoch={inc.attempt_epoch ?? 0} · error_code=
                    {inc.raw_error_code ?? "none"} · ts={inc.ts}
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </section>

      {/* Section 5: Approx Provider Bill Breakdown (By Model + By Project) */}
      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(320px, 1fr))", gap: "1rem" }}>
        <div className="card">
          <h3 style={{ margin: "0 0 0.75rem", fontSize: "1rem" }}>Approx Provider Bill — By Model</h3>
          {data.model_bill_breakdown.length === 0 ? (
            <div className="mono" style={{ color: "#8F99AD", fontSize: "0.8rem" }}>No model usage yet.</div>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: "0.5rem" }}>
              {data.model_bill_breakdown.map((m) => (
                <div
                  key={`${m.provider}:${m.model}`}
                  style={{
                    display: "flex",
                    justifyContent: "space-between",
                    alignItems: "center",
                    padding: "0.5rem 0.65rem",
                    background: "#0C0E13",
                    borderRadius: "6px",
                    border: "1px solid #1F232D",
                    fontSize: "0.8rem",
                  }}
                >
                  <div>
                    <strong>{m.model}</strong>{" "}
                    <span className="mono" style={{ color: "#8F99AD", fontSize: "0.7rem" }}>
                      ({m.provider} · {m.tokens_exact ? "Exact" : "Est."})
                    </span>
                    <div className="mono" style={{ fontSize: "0.72rem", color: "#B0B8C9" }}>
                      {formatTokens(m.tokens_in)} in / {formatTokens(m.tokens_out)} out · ${m.input_rate_per_1m_usd}/1M
                    </div>
                  </div>
                  <div className="mono" style={{ fontWeight: 600 }}>
                    {formatMoney(m.approx_cost_nano_usd, unit, inrPerUsd)}
                  </div>
                </div>
              ))}
            </div>
          )}
        </div>

        <div className="card">
          <h3 style={{ margin: "0 0 0.75rem", fontSize: "1rem" }}>Daily Spend vs. Cap — By Project</h3>
          {data.project_summaries.length === 0 ? (
            <div className="mono" style={{ color: "#8F99AD", fontSize: "0.8rem" }}>No projects created yet.</div>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: "0.6rem" }}>
              {data.project_summaries.map((p) => {
                const cap = p.daily_budget_nano_usd ?? 0;
                const pct = cap > 0 ? Math.min(100, (p.daily_spent_nano_usd / cap) * 100) : 0;
                return (
                  <div key={p.project_id} style={{ padding: "0.5rem 0.65rem", background: "#0C0E13", borderRadius: "6px", border: "1px solid #1F232D" }}>
                    <div style={{ display: "flex", justifyContent: "space-between", fontSize: "0.82rem" }}>
                      <strong>{p.name}</strong>
                      <span className="mono" style={{ color: "#B0B8C9" }}>
                        {formatMoney(p.daily_spent_nano_usd, unit, inrPerUsd)} /{" "}
                        {p.daily_budget_nano_usd != null
                          ? formatMoney(p.daily_budget_nano_usd, unit, inrPerUsd)
                          : "Uncapped"}
                      </span>
                    </div>
                    {cap > 0 && (
                      <div style={{ height: 6, background: "#08090C", borderRadius: 3, marginTop: "0.35rem", overflow: "hidden" }}>
                        <div style={{ width: `${pct}%`, height: "100%", background: pct >= 95 ? "#EF4444" : "#10B981" }} />
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>

      {/* Section 6: ORBIT Recharge & Coin Deduction Audit Ledger */}
      <section className="card" style={{ display: "flex", flexDirection: "column", gap: "0.85rem" }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
          <h3 style={{ margin: 0, fontSize: "1rem" }}>ORBIT Recharge &amp; Deduction Audit Ledger</h3>
          <div style={{ display: "flex", gap: "0.4rem", alignItems: "center", flexWrap: "wrap" }}>
            {(["all", "recharge", "deduction"] as const).map((lf) => (
              <button
                key={lf}
                type="button"
                onClick={() => setLedgerFilter(lf)}
                className="mono"
                style={{
                  padding: "0.28rem 0.55rem",
                  fontSize: "0.72rem",
                  borderRadius: "5px",
                  border: "1px solid #1F232D",
                  background: ledgerFilter === lf ? "#F5F6F8" : "#08090C",
                  color: ledgerFilter === lf ? "#08090C" : "#B0B8C9",
                  cursor: "pointer",
                }}
              >
                {lf === "all" ? "All" : lf === "recharge" ? "Recharges" : "Deductions"}
              </button>
            ))}
            <button
              type="button"
              className="btn"
              style={{ minHeight: 32, padding: "0 0.65rem", fontSize: "0.76rem" }}
              onClick={onExportCsv}
            >
              <Download size={13} /> Export CSV
            </button>
          </div>
        </div>

        <div style={{ overflowX: "auto" }}>
          <table style={{ width: "100%", borderCollapse: "collapse", fontSize: "0.8rem" }}>
            <thead>
              <tr className="mono" style={{ textAlign: "left", color: "#8F99AD", borderBottom: "1px solid #1F232D" }}>
                <th style={{ padding: "0.5rem" }}>Time &amp; Entry</th>
                <th style={{ padding: "0.5rem" }}>Type</th>
                <th style={{ padding: "0.5rem" }}>Description / Ref</th>
                <th style={{ padding: "0.5rem" }}>Delta</th>
                <th style={{ padding: "0.5rem" }}>Balance After</th>
              </tr>
            </thead>
            <tbody>
              {filteredLedger.length === 0 ? (
                <tr>
                  <td colSpan={5} style={{ padding: "1.25rem", textAlign: "center", color: "#8F99AD" }}>
                    No ledger entries in this range.
                  </td>
                </tr>
              ) : (
                filteredLedger.map((row) => (
                  <tr key={row.entry_id} style={{ borderBottom: "1px solid #1F232D" }}>
                    <td className="mono" style={{ padding: "0.5rem", fontSize: "0.74rem", color: "#B0B8C9" }}>
                      {row.ts.slice(0, 19).replace("T", " ")}
                    </td>
                    <td className="mono" style={{ padding: "0.5rem", fontSize: "0.74rem" }}>
                      {row.entry_type} ({row.operation})
                    </td>
                    <td style={{ padding: "0.5rem" }}>
                      {row.unit_rate_label}
                      {row.task_or_ref && (
                        <span className="mono" style={{ color: "#8F99AD", fontSize: "0.7rem", marginLeft: "0.4rem" }}>
                          [{row.task_or_ref}]
                        </span>
                      )}
                    </td>
                    <td
                      className="mono"
                      style={{
                        padding: "0.5rem",
                        fontWeight: 600,
                        color: row.delta_nano_usd >= 0 ? "#10B981" : "#F5F6F8",
                      }}
                    >
                      {formatSignedMoney(row.delta_nano_usd, unit, inrPerUsd)}
                    </td>
                    <td className="mono" style={{ padding: "0.5rem" }}>
                      {formatMoney(row.balance_after_nano_usd, unit, inrPerUsd)}
                    </td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </section>
    </div>
  );
};
