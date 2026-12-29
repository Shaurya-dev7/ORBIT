import React, { useMemo, useState } from "react";
import { Activity, ChevronLeft, ChevronRight, Coins, Download, RefreshCw, ShieldAlert, ShieldCheck, Wallet } from "lucide-react";
import type { TenantDashboardData } from "../lib/consoleApi";
import { getProviderHealthMeta } from "../lib/providerHealth";
import { type DisplayUnit, formatMoney, formatSignedMoney, formatTokens } from "../lib/units";
import { ActionMenu } from "./ActionMenu";
import { DashboardCharts } from "./DashboardCharts";
import { formatLedgerTime } from "./UsageCreditsView";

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
  onOpenProject?: (projectId: string) => void;
  onNavigate?: (section: "provider-keys" | "api-keys" | "projects" | "guardrails" | "credits" | "console") => void;
  onVerifyKey: (keyId: string) => Promise<void>;
  onRenameKey: (keyId: string, name: string) => Promise<void>;
  onRenameOrbitKey: (keyId: string, name: string) => Promise<void>;
  onRevokeOrbitKey: (keyId: string) => Promise<void>;
  onExportCsv: () => Promise<void>;
}

const INCIDENT_PAGE_SIZE = 8;
const MODEL_PAGE_SIZE = 8;
const PROJECT_PAGE_SIZE = 8;
const KEY_PAGE_SIZE = 8;
const LEDGER_PAGE_SIZE = 10;

function explainIncident(
  rawCode: string | null | undefined,
  fallback: string,
): {
  title: string;
  actionLabel?: string;
  actionTarget?: "provider-keys" | "projects" | "guardrails";
} {
  const c = (rawCode ?? "").toUpperCase();
  if (c.includes("PROVIDER_KEY_MISSING")) {
    return {
      title: "No active provider key matched this request",
      actionLabel: "Fix in Provider keys",
      actionTarget: "provider-keys",
    };
  }
  if (c.includes("ALL_PROVIDERS_EXHAUSTED")) {
    return {
      title: "All eligible provider keys failed or were rate-limited",
      actionLabel: "Check Provider keys",
      actionTarget: "provider-keys",
    };
  }
  if (c.includes("ROLE_NOT_MAPPED")) {
    return {
      title: "Requested X-Orbit-Role is not mapped in project routing",
      actionLabel: "Open Projects",
      actionTarget: "projects",
    };
  }
  if (c.includes("VELOCITY_WATCHDOG") || c.includes("LOOP")) {
    return {
      title: "Loop/velocity circuit breaker paused a runaway burst",
      actionLabel: "Review Guardrails",
      actionTarget: "guardrails",
    };
  }
  return { title: fallback };
}

function classifyLedgerRow(entryType: string, operation: string, delta: number): {
  label: string;
  color: string;
  bg: string;
  border: string;
} {
  const s = `${entryType} ${operation}`.toLowerCase();
  if (s.includes("refund")) {
    return { label: "Refund", color: "var(--status-ok)", bg: "rgba(16, 185, 129, 0.12)", border: "rgba(16, 185, 129, 0.28)" };
  }
  if (s.includes("recharge") || s.includes("topup") || delta > 0) {
    return { label: "Top-up", color: "#7dd3fc", bg: "rgba(56, 189, 248, 0.12)", border: "rgba(56, 189, 248, 0.28)" };
  }
  return { label: "Usage", color: "var(--status-warn)", bg: "rgba(245, 158, 11, 0.12)", border: "rgba(245, 158, 11, 0.28)" };
}

function Pager({
  page,
  total,
  pageSize,
  onPageChange,
}: {
  page: number;
  total: number;
  pageSize: number;
  onPageChange: (next: number) => void;
}) {
  const totalPages = Math.max(1, Math.ceil(total / pageSize));
  if (total <= pageSize) return null;
  const start = (page - 1) * pageSize + 1;
  const end = Math.min(page * pageSize, total);
  return (
    <div
      style={{
        display: "flex",
        justifyContent: "space-between",
        alignItems: "center",
        gap: 10,
        paddingTop: 10,
        fontSize: 12,
        color: "var(--ink-muted)",
      }}
    >
      <span className="mono">
        Showing {start}–{end} of {total}
      </span>
      <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
        <button
          type="button"
          className="btn"
          style={{ minHeight: 28, padding: "0 8px", fontSize: 12 }}
          disabled={page <= 1}
          onClick={() => onPageChange(Math.max(1, page - 1))}
        >
          <ChevronLeft size={13} /> Previous
        </button>
        <span className="mono">
          {page} / {totalPages}
        </span>
        <button
          type="button"
          className="btn"
          style={{ minHeight: 28, padding: "0 8px", fontSize: 12 }}
          disabled={page >= totalPages}
          onClick={() => onPageChange(Math.min(totalPages, page + 1))}
        >
          Next <ChevronRight size={13} />
        </button>
      </div>
    </div>
  );
}

export const DashboardView: React.FC<DashboardViewProps> = ({
  data,
  loading,
  error,
  advancedMode: _advancedMode,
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
  onOpenProject,
  onNavigate,
  onVerifyKey,
  onRenameKey,
  onRenameOrbitKey,
  onRevokeOrbitKey,
  onExportCsv,
}) => {
  const [keyTab, setKeyTab] = useState<"provider" | "orbit">("provider");
  const [keyPage, setKeyPage] = useState(1);
  const [showRevokedOrbitKeys, setShowRevokedOrbitKeys] = useState(false);
  const [incidentFilter, setIncidentFilter] = useState<
    "all" | "crash" | "failover" | "loop" | "pii" | "budget"
  >("all");
  const [incidentPage, setIncidentPage] = useState(1);
  const [expandedIncidentIdx, setExpandedIncidentIdx] = useState<number | null>(null);
  const [showUnusedModels, setShowUnusedModels] = useState(false);
  const [modelPage, setModelPage] = useState(1);
  const [projectPage, setProjectPage] = useState(1);
  const [ledgerFilter, setLedgerFilter] = useState<"all" | "recharge" | "deduction">("all");
  const [ledgerPage, setLedgerPage] = useState(1);
  const [expandedLedgerId, setExpandedLedgerId] = useState<string | null>(null);
  const [lastUpdatedAt, setLastUpdatedAt] = useState<Date>(() => new Date());
  const [exportState, setExportState] = useState<"idle" | "done">("idle");
  const [customDateError, setCustomDateError] = useState<string | null>(null);

  React.useEffect(() => {
    if (data && !loading) {
      setLastUpdatedAt(new Date());
    }
  }, [data, loading]);

  const lastUpdatedLabel = useMemo(() => {
    const secs = Math.max(0, Math.floor((Date.now() - lastUpdatedAt.getTime()) / 1000));
    if (secs < 45) return "Updated just now";
    const mins = Math.floor(secs / 60);
    if (mins < 60) return `Updated ${mins}m ago`;
    return `Updated ${Math.floor(mins / 60)}h ago`;
  }, [lastUpdatedAt, data, loading]);

  const incidentCounts = useMemo(() => {
    const c = { all: 0, crash: 0, failover: 0, loop: 0, pii: 0, budget: 0 };
    for (const inc of data?.incident_feed ?? []) {
      c.all += 1;
      if (inc.category in c) c[inc.category as keyof typeof c] += 1;
    }
    return c;
  }, [data?.incident_feed]);

  if (loading && !data) {
    return (
      <div style={{ display: "flex", flexDirection: "column", gap: "1rem" }} aria-busy="true">
        <span className="sr-only">Loading dashboard metrics...</span>
        <div className="dash-skel" style={{ height: 56 }} />
        <div className="dash-kpi-grid">
          {[1, 2, 3, 4].map((i) => (
            <div key={i} className="dash-skel" style={{ height: 118 }} />
          ))}
        </div>
        <div className="dash-charts-grid">
          <div className="dash-skel" style={{ height: 220 }} />
          <div className="dash-skel" style={{ height: 220 }} />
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
        <div style={{ fontWeight: 600, fontSize: 14, color: "var(--status-danger)" }}>
          Unable to load dashboard
        </div>
        <p style={{ margin: 0, color: "var(--ink-muted)", fontSize: 13 }}>{error}</p>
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
        <div style={{ fontWeight: 600, color: "var(--ink-primary)" }}>Dashboard metrics unavailable</div>
        <p style={{ color: "var(--ink-secondary)", fontSize: "0.86rem" }}>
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

  const runsLabel = kpis.total_runs === 1 ? "1 run" : `${kpis.total_runs.toLocaleString("en-US")} runs`;
  const activeOrbitKeys = (data.orbit_api_key_stats ?? []).filter((ak) => !ak.revoked);
  const revokedOrbitKeys = (data.orbit_api_key_stats ?? []).filter((ak) => ak.revoked);
  const visibleOrbitKeys = showRevokedOrbitKeys ? data.orbit_api_key_stats : activeOrbitKeys;
  const p50Label = kpis.p50_latency_ms > 0 ? `p50 ${kpis.p50_latency_ms}ms` : "p50 —";
  const recoveredTotal = kpis.crashes_recovered + kpis.failovers_recovered;
  const hasSavings = kpis.estimated_saved_nano_usd > 0 || kpis.loops_stopped > 0 || kpis.pii_masked_count > 0;
  const hasBalanceCap = kpis.enforce_credits && kpis.orbit_balance_nano_usd > 0;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "1.1rem" }}>
      {/* Clean 2-Row Operational Header & Control Bar */}
      {loading && (
        <div
          aria-hidden="true"
          style={{
            height: 2,
            width: "100%",
            borderRadius: 999,
            background: "linear-gradient(90deg, transparent, var(--accent-emerald-bright), transparent)",
            opacity: 0.75,
          }}
        />
      )}
      <div style={{ display: "flex", flexDirection: "column", gap: "0.85rem" }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-end", flexWrap: "wrap", gap: "0.5rem" }}>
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
              Overview
            </h1>
            <p style={{ margin: "0.25rem 0 0", fontSize: "0.84rem", color: "var(--ink-secondary)" }}>
              Balance, provider spend, request throughput, and reliability across your workspace.
            </p>
          </div>
          <span
            className="mono"
            title={lastUpdatedAt.toLocaleString()}
            style={{ fontSize: "0.72rem", color: "var(--ink-muted)", fontVariantNumeric: "tabular-nums" }}
          >
            {loading ? "Refreshing…" : lastUpdatedLabel}
          </span>
        </div>

        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            flexWrap: "wrap",
            gap: "0.6rem",
          }}
        >
          <div style={{ display: "flex", gap: "0.5rem", alignItems: "center", flexWrap: "wrap" }}>
            <div className="dash-seg-group" role="group" aria-label="Time range">
              {(["today", "7d", "30d", "custom"] as const).map((r) => (
                <button
                  key={r}
                  type="button"
                  onClick={() => onRangeChange(r)}
                  className={`dash-seg-btn ${range === r ? "is-active" : ""}`}
                  aria-pressed={range === r}
                >
                  {r === "today" ? "Today" : r === "custom" ? "Custom" : r.toUpperCase()}
                </button>
              ))}
            </div>
            {range === "custom" && (
              <div style={{ display: "flex", gap: "0.4rem", alignItems: "center", flexWrap: "wrap" }}>
                <input
                  type="date"
                  aria-label="Start date"
                  value={customFrom}
                  onChange={(e) => {
                    const nextFrom = e.target.value;
                    if (customTo && nextFrom && nextFrom > customTo) {
                      setCustomDateError("Start date must be before end date.");
                    } else {
                      setCustomDateError(null);
                    }
                    onCustomDatesChange(nextFrom, customTo);
                  }}
                  className="input mono"
                  style={{ minHeight: 32, padding: "0 0.5rem", fontSize: "0.76rem" }}
                />
                <span style={{ color: "var(--ink-muted)", fontSize: "0.78rem" }}>to</span>
                <input
                  type="date"
                  aria-label="End date"
                  value={customTo}
                  onChange={(e) => {
                    const nextTo = e.target.value;
                    if (customFrom && nextTo && customFrom > nextTo) {
                      setCustomDateError("End date must be after start date.");
                    } else {
                      setCustomDateError(null);
                    }
                    onCustomDatesChange(customFrom, nextTo);
                  }}
                  className="input mono"
                  style={{ minHeight: 32, padding: "0 0.5rem", fontSize: "0.76rem" }}
                />
                {customDateError && (
                  <span role="alert" style={{ fontSize: "0.72rem", color: "var(--status-danger)" }}>
                    {customDateError}
                  </span>
                )}
              </div>
            )}
          </div>

          <div style={{ display: "flex", gap: "0.5rem", alignItems: "center", flexWrap: "wrap" }}>
            <select
              aria-label="Filter by project"
              value={projectId}
              onChange={(e) => onProjectChange(e.target.value)}
              className="input"
              style={{ minHeight: 32, width: 196, padding: "0 0.65rem", fontSize: "0.78rem" }}
            >
              <option value="all">All projects</option>
              {data.project_summaries.map((p) => (
                <option key={p.project_id} value={p.project_id}>
                  {p.name}
                </option>
              ))}
            </select>

            <div className="dash-seg-group" role="group" aria-label="Display currency unit">
              {(
                [
                  ["coins", "Coins"],
                  ["usd", "USD"],
                  ["inr", "INR"],
                ] as const
              ).map(([u, label]) => (
                <button
                  key={u}
                  type="button"
                  onClick={() => onUnitChange(u)}
                  className={`dash-seg-btn ${unit === u ? "is-active" : ""}`}
                  aria-pressed={unit === u}
                >
                  {label}
                </button>
              ))}
            </div>

            <button
              type="button"
              className="dash-seg-btn"
              disabled={loading}
              style={{
                minHeight: 32,
                minWidth: 88,
                padding: "0 0.65rem",
                border: "1px solid var(--border-hairline)",
                background: "var(--bg-inset)",
                display: "inline-flex",
                alignItems: "center",
                justifyContent: "center",
                gap: "0.35rem",
                opacity: loading ? 0.72 : 1,
                cursor: loading ? "wait" : "pointer",
              }}
              onClick={onRefresh}
              aria-label="Refresh dashboard"
            >
              <RefreshCw
                size={13}
                aria-hidden="true"
                style={{
                  transition: "transform 400ms ease",
                  transform: loading ? "rotate(180deg)" : "none",
                }}
              />
              <span>{loading ? "Syncing…" : "Refresh"}</span>
            </button>
          </div>
        </div>
      </div>

      {/* Balanced 4-Column KPI Strip (zero orphan card) */}
      <div className="dash-kpi-grid">
        {/* KPI 1: ORBIT Balance */}
        <div className="card" data-testid="kpi-orbit-balance" style={{ display: "flex", flexDirection: "column", justifyContent: "space-between", gap: "0.65rem", padding: "1.05rem 1.15rem", minHeight: 136 }}>
          <div>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: "0.5rem" }}>
              <span style={{ fontSize: "0.78rem", fontWeight: 500, color: "var(--ink-secondary)" }}>
                ORBIT balance
              </span>
              <span className="orbit-icon-well orbit-icon-well--bronze" aria-hidden="true">
                <Wallet size={15} strokeWidth={1.75} />
              </span>
            </div>
            <div className="mono" style={{ fontSize: "1.45rem", fontWeight: 600, marginTop: "0.28rem", color: "var(--ink-primary)" }}>
              {formatMoney(kpis.orbit_balance_nano_usd, unit, inrPerUsd)}
            </div>
          </div>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: "0.5rem" }}>
            <span style={{ fontSize: "0.74rem", color: hasBalanceCap ? "var(--status-ok)" : "var(--ink-muted)" }}>
              {kpis.enforce_credits ? "Prepaid hard-stop" : "No daily hard-stop"}
            </span>
            <button
              type="button"
              onClick={onOpenRecharge}
              style={{
                padding: "0.26rem 0.65rem",
                fontSize: "0.75rem",
                fontWeight: 600,
                borderRadius: "6px",
                background: "var(--btn-primary-bg)", color: "var(--btn-primary-ink)",
                border: "none",
                cursor: "pointer",
              }}
            >
              Recharge
            </button>
          </div>
        </div>

        {/* KPI 2: Est. Provider Spend (with Saved by ORBIT folded cleanly in footer) */}
        <div className="card" data-testid="kpi-provider-bill" style={{ display: "flex", flexDirection: "column", justifyContent: "space-between", gap: "0.65rem", padding: "1.05rem 1.15rem", minHeight: 136 }}>
          <div>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: "0.4rem" }}>
              <span style={{ display: "inline-flex", alignItems: "center", gap: "0.4rem", fontSize: "0.78rem", fontWeight: 500, color: "var(--ink-secondary)" }}>
                Est. provider spend
                <span
                  className="mono"
                  style={{
                    fontSize: "0.66rem",
                    padding: "0.08rem 0.36rem",
                    borderRadius: "4px",
                    background: "var(--glass-well)",
                    border: "1px solid var(--glass-border)",
                    color: kpis.tokens_exact_ratio >= 0.9 ? "var(--ink-secondary)" : "var(--accent-brand)",
                  }}
                >
                  {kpis.tokens_exact_ratio >= 0.9 ? "Exact" : "Est."}
                </span>
              </span>
              <span className="orbit-icon-well" aria-hidden="true">
                <Coins size={15} strokeWidth={1.75} />
              </span>
            </div>
            <div className="mono" style={{ fontSize: "1.45rem", fontWeight: 600, marginTop: "0.28rem", color: "var(--ink-primary)" }}>
              {formatMoney(kpis.approx_provider_bill_nano_usd, unit, inrPerUsd)}
            </div>
          </div>
          <div style={{ display: "flex", flexDirection: "column", gap: "0.22rem", fontSize: "0.74rem" }}>
            <span className="mono" style={{ color: "var(--ink-secondary)" }}>
              {formatTokens(kpis.tokens_in)} in · {formatTokens(kpis.tokens_out)} out · {formatTokens(kpis.tokens_cached)} cached
            </span>
            <span
              data-testid="kpi-money-saved"
              className="mono"
              style={{ color: hasSavings ? "var(--status-ok)" : "var(--ink-muted)", fontSize: "0.71rem", whiteSpace: "nowrap" }}
            >
              Saved {formatMoney(kpis.estimated_saved_nano_usd, unit, inrPerUsd)} · {kpis.loops_stopped} loops · {kpis.pii_masked_count} PII
            </span>
          </div>
        </div>

        {/* KPI 3: Requests */}
        <div className="card" data-testid="kpi-work-completed" style={{ display: "flex", flexDirection: "column", justifyContent: "space-between", gap: "0.65rem", padding: "1.05rem 1.15rem", minHeight: 136 }}>
          <div>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: "0.5rem" }}>
              <span style={{ fontSize: "0.78rem", fontWeight: 500, color: "var(--ink-secondary)" }}>
                Requests
              </span>
              <span className="orbit-icon-well orbit-icon-well--emerald" aria-hidden="true">
                <Activity size={15} strokeWidth={1.75} />
              </span>
            </div>
            <div className="mono" style={{ fontSize: "1.45rem", fontWeight: 600, marginTop: "0.28rem", color: "var(--ink-primary)" }}>
              {kpis.total_requests.toLocaleString("en-US")} reqs
            </div>
          </div>
          <div className="mono" style={{ fontSize: "0.74rem", color: "var(--ink-secondary)" }}>
            {runsLabel} · {kpis.success_rate_pct.toFixed(1)}% ok · {p50Label}
          </div>
        </div>

        {/* KPI 4: Reliability */}
        <div className="card" data-testid="kpi-crashes-failovers" style={{ display: "flex", flexDirection: "column", justifyContent: "space-between", gap: "0.65rem", padding: "1.05rem 1.15rem", minHeight: 136 }}>
          <div>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: "0.5rem" }}>
              <span style={{ fontSize: "0.78rem", fontWeight: 500, color: "var(--ink-secondary)" }}>
                Reliability
              </span>
              <span
                className={`orbit-icon-well ${recoveredTotal > 0 ? "orbit-icon-well--emerald" : ""}`}
                aria-hidden="true"
              >
                <ShieldCheck size={15} strokeWidth={1.75} />
              </span>
            </div>
            <div className="mono" style={{ fontSize: "1.45rem", fontWeight: 600, marginTop: "0.28rem", color: "var(--ink-primary)" }}>
              {recoveredTotal === 0 ? "0 issues" : `${recoveredTotal.toLocaleString("en-US")} recovered`}
            </div>
          </div>
          <div className="mono" style={{ fontSize: "0.71rem", color: recoveredTotal > 0 ? "var(--status-ok)" : "var(--ink-muted)", whiteSpace: "nowrap" }}>
            {kpis.failovers_recovered} failovers · {kpis.crashes_recovered} crashes · 0 dupes
          </div>
        </div>
      </div>

      {/* Section 2: 4 Interactive Charts */}
      <DashboardCharts
        data={data}
        unit={unit}
        inrPerUsd={inrPerUsd}
        onSwitchTo30d={() => onRangeChange("30d")}
        onOpenConsole={onNavigate ? () => onNavigate("console") : undefined}
        onOpenProviderKeys={onNavigate ? () => onNavigate("provider-keys") : undefined}
      />

      {/* Section 3: Named API Keys Health & Work Table */}
      <section className="card" style={{ display: "flex", flexDirection: "column", gap: "0.85rem" }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
          <h3 style={{ margin: 0, fontSize: "0.98rem", fontWeight: 600, color: "var(--ink-primary)" }}>
            Named API keys health &amp; work
          </h3>
          <div className="dash-seg-group" role="tablist" aria-label="Key type">
            <button
              type="button"
              role="tab"
              aria-selected={keyTab === "provider"}
              onClick={() => { setKeyTab("provider"); setKeyPage(1); }}
              className={`dash-seg-btn ${keyTab === "provider" ? "is-active" : ""}`}
            >
              Provider keys ({data.provider_key_stats.length})
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={keyTab === "orbit"}
              onClick={() => { setKeyTab("orbit"); setKeyPage(1); }}
              className={`dash-seg-btn ${keyTab === "orbit" ? "is-active" : ""}`}
            >
              ORBIT access keys ({activeOrbitKeys.length})
            </button>
          </div>
        </div>
        {keyTab === "orbit" && revokedOrbitKeys.length > 0 && (
          <div style={{ display: "flex", justifyContent: "flex-end" }}>
            <button
              type="button"
              className="mono"
              aria-pressed={showRevokedOrbitKeys}
              onClick={() => {
                setShowRevokedOrbitKeys((v) => !v);
                setKeyPage(1);
              }}
              style={{
                background: "transparent",
                border: 0,
                padding: 0,
                color: "var(--ink-muted)",
                fontSize: "0.74rem",
                cursor: "pointer",
                textDecoration: "underline",
                textUnderlineOffset: "3px",
              }}
            >
              {showRevokedOrbitKeys
                ? `Hide revoked (${revokedOrbitKeys.length})`
                : `Show revoked (${revokedOrbitKeys.length})`}
            </button>
          </div>
        )}

        {keyTab === "provider" ? (
          <>
          <div style={{ overflowX: "auto" }}>
            <table style={{ width: "100%", borderCollapse: "collapse", fontSize: "0.8rem", fontVariantNumeric: "tabular-nums" }}>
              <thead>
                <tr style={{ textAlign: "left", color: "var(--ink-muted)", borderBottom: "1px solid var(--border-hairline)" }}>
                  <th style={{ padding: "0.5rem", fontWeight: 500 }}>Key</th>
                  <th style={{ padding: "0.5rem", fontWeight: 500 }}>Reqs / share</th>
                  <th style={{ padding: "0.5rem", fontWeight: 500 }}>Tokens (in/out)</th>
                  <th style={{ padding: "0.5rem", fontWeight: 500 }}>429 / 5xx / failovers</th>
                  <th style={{ padding: "0.5rem", fontWeight: 500 }}>p50 / p95</th>
                  <th style={{ padding: "0.5rem", fontWeight: 500 }}>Approx cost</th>
                  <th style={{ padding: "0.5rem", fontWeight: 500, textAlign: "right" }}>Actions</th>
                </tr>
              </thead>
              <tbody>
                {data.provider_key_stats.length === 0 ? (
                  <tr>
                    <td colSpan={7} style={{ padding: "1.25rem", textAlign: "center", color: "var(--ink-muted)" }}>
                      No AI provider keys configured yet.
                    </td>
                  </tr>
                ) : (
                  data.provider_key_stats
                    .slice((keyPage - 1) * KEY_PAGE_SIZE, keyPage * KEY_PAGE_SIZE)
                    .map((k) => {
                      const health = getProviderHealthMeta(k.enabled, k.health_status);
                      return (
                        <tr
                          key={k.key_id}
                          className="dash-clickable-row"
                          onClick={() => onNavigate?.("provider-keys")}
                          style={{ borderBottom: "1px solid var(--border-hairline)" }}
                        >
                          <td style={{ padding: "0.55rem 0.5rem" }}>
                            <div style={{ display: "flex", alignItems: "center", gap: "0.45rem", flexWrap: "wrap" }}>
                              <span
                                aria-hidden="true"
                                style={{ width: 7, height: 7, borderRadius: "50%", background: health.dotColor, flexShrink: 0 }}
                              />
                              <span style={{ fontWeight: 600, color: "var(--ink-primary)" }}>{k.name}</span>
                              <span
                                style={{
                                  fontSize: "0.68rem",
                                  padding: "0.08rem 0.42rem",
                                  borderRadius: "999px",
                                  background: health.pillBg,
                                  border: `1px solid ${health.pillBorder}`,
                                  color: health.pillColor,
                                }}
                              >
                                {health.label}
                              </span>
                            </div>
                            <div className="mono" style={{ fontSize: "0.71rem", color: "var(--ink-muted)", marginTop: "0.15rem" }}>
                              {k.provider} · {k.key_hint} · #{k.priority_rank + 1} · {k.enabled ? "On" : "Paused"}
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
                              <div style={{ fontSize: "0.7rem", color: "var(--status-ok)" }}>
                                Rem: {formatMoney(k.estimated_remaining_nano_usd, unit, inrPerUsd)}
                              </div>
                            )}
                          </td>
                          <td style={{ padding: "0.55rem 0.5rem", textAlign: "right" }} onClick={(e) => e.stopPropagation()}>
                            <div style={{ display: "inline-flex", gap: "0.35rem", alignItems: "center" }}>
                              <button
                                type="button"
                                className="btn"
                                style={{ minHeight: 28, padding: "0 0.55rem", fontSize: "0.72rem" }}
                                onClick={() => onVerifyKey(k.key_id)}
                              >
                                Test
                              </button>
                              <ActionMenu
                                ariaLabel={`Actions for ${k.name}`}
                                items={[
                                  {
                                    id: "rename",
                                    label: "Rename",
                                    onSelect: () => {
                                      const next = window.prompt("Rename provider key:", k.name);
                                      if (next && next.trim()) void onRenameKey(k.key_id, next.trim());
                                    },
                                  },
                                  {
                                    id: "open-vault",
                                    label: "Open in Provider keys",
                                    onSelect: () => onNavigate?.("provider-keys"),
                                  },
                                ]}
                              />
                            </div>
                          </td>
                        </tr>
                      );
                    })
                )}
              </tbody>
            </table>
          </div>
          <Pager
            page={keyPage}
            total={data.provider_key_stats.length}
            pageSize={KEY_PAGE_SIZE}
            onPageChange={setKeyPage}
          />
          </>
        ) : (
          <>
          <div style={{ overflowX: "auto" }}>
            <table style={{ width: "100%", borderCollapse: "collapse", fontSize: "0.8rem", fontVariantNumeric: "tabular-nums" }}>
              <thead>
                <tr style={{ textAlign: "left", color: "var(--ink-muted)", borderBottom: "1px solid var(--border-hairline)" }}>
                  <th style={{ padding: "0.5rem", fontWeight: 500 }}>Access key</th>
                  <th style={{ padding: "0.5rem", fontWeight: 500 }}>Project scope</th>
                  <th style={{ padding: "0.5rem", fontWeight: 500 }}>Total calls</th>
                  <th style={{ padding: "0.5rem", fontWeight: 500 }}>Projects touched</th>
                  <th style={{ padding: "0.5rem", fontWeight: 500 }}>Status</th>
                  <th style={{ padding: "0.5rem", fontWeight: 500, textAlign: "right" }}>Actions</th>
                </tr>
              </thead>
              <tbody>
                {visibleOrbitKeys.length === 0 ? (
                  <tr>
                    <td colSpan={6} style={{ padding: "1.25rem", textAlign: "center", color: "var(--ink-muted)" }}>
                      No active ORBIT access keys found.
                    </td>
                  </tr>
                ) : (
                  visibleOrbitKeys
                    .slice((keyPage - 1) * KEY_PAGE_SIZE, keyPage * KEY_PAGE_SIZE)
                    .map((ak) => (
                      <tr
                        key={ak.key_id}
                        className="dash-clickable-row"
                        onClick={() =>
                          ak.project_id && onOpenProject
                            ? onOpenProject(ak.project_id)
                            : onNavigate?.("api-keys")
                        }
                        style={{
                          borderBottom: "1px solid var(--border-hairline)",
                          opacity: ak.revoked ? 0.68 : 1,
                        }}
                      >
                        <td style={{ padding: "0.55rem 0.5rem" }}>
                          <strong style={{ color: "var(--ink-primary)" }}>{ak.name}</strong>{" "}
                          <span className="mono" style={{ color: "var(--ink-muted)", fontSize: "0.72rem" }}>
                            ({ak.role})
                          </span>
                        </td>
                        <td className="mono" style={{ padding: "0.55rem 0.5rem" }}>
                          {ak.project_name ?? "All projects"}
                        </td>
                        <td className="mono" style={{ padding: "0.55rem 0.5rem" }}>{ak.requests}</td>
                        <td className="mono" style={{ padding: "0.55rem 0.5rem" }}>{ak.projects_touched}</td>
                        <td style={{ padding: "0.55rem 0.5rem" }}>
                          {ak.revoked ? (
                            <span
                              style={{
                                display: "inline-flex",
                                alignItems: "center",
                                fontSize: "0.7rem",
                                fontWeight: 600,
                                padding: "0.1rem 0.48rem",
                                borderRadius: "999px",
                                background: "var(--status-danger-bg)",
                                border: "1px solid var(--status-danger-border)",
                                color: "var(--status-danger)",
                              }}
                            >
                              Revoked
                            </span>
                          ) : (
                            <span style={{ color: "var(--status-ok)", fontWeight: 500 }}>Active</span>
                          )}
                        </td>
                        <td style={{ padding: "0.55rem 0.5rem", textAlign: "right" }} onClick={(e) => e.stopPropagation()}>
                          {!ak.revoked && (
                            <ActionMenu
                              ariaLabel={`Actions for ${ak.name}`}
                              items={[
                                {
                                  id: "rename",
                                  label: "Rename",
                                  onSelect: () => {
                                    const next = window.prompt("Rename access key:", ak.name);
                                    if (next && next.trim()) void onRenameOrbitKey(ak.key_id, next.trim());
                                  },
                                },
                                {
                                  id: "revoke",
                                  label: "Revoke key",
                                  danger: true,
                                  dividerBefore: true,
                                  onSelect: () => void onRevokeOrbitKey(ak.key_id),
                                },
                              ]}
                            />
                          )}
                        </td>
                      </tr>
                    ))
                )}
              </tbody>
            </table>
          </div>
          <Pager
            page={keyPage}
            total={visibleOrbitKeys.length}
            pageSize={KEY_PAGE_SIZE}
            onPageChange={setKeyPage}
          />
          </>
        )}
      </section>

      {/* Section 4: Crash, Recovery & Protection Log (Structured + Paginated + Click-to-Inspect) */}
      <section className="card" style={{ display: "flex", flexDirection: "column", gap: "0.75rem" }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
          <div style={{ display: "flex", alignItems: "center", gap: "0.5rem" }}>
            <ShieldAlert size={16} color="var(--accent-brand)" aria-hidden="true" />
            <h3 style={{ margin: 0, fontSize: "0.98rem", fontWeight: 600, color: "var(--ink-primary)" }}>
              Crash, recovery &amp; protection log
            </h3>
          </div>
          <div className="dash-seg-group" role="tablist" aria-label="Filter protection log">
            {(["all", "crash", "failover", "loop", "pii", "budget"] as const).map((cat) => (
              <button
                key={cat}
                type="button"
                role="tab"
                aria-selected={incidentFilter === cat}
                onClick={() => {
                  setIncidentFilter(cat);
                  setIncidentPage(1);
                  setExpandedIncidentIdx(null);
                }}
                className={`dash-seg-btn ${incidentFilter === cat ? "is-active" : ""}`}
              >
                {cat === "pii" ? "PII" : cat[0].toUpperCase() + cat.slice(1)} ({incidentCounts[cat]})
              </button>
            ))}
          </div>
        </div>
        {filteredIncidents.length === 0 ? (
          <div style={{ padding: "1.4rem 0", textAlign: "center", color: "var(--ink-muted)", fontSize: "0.82rem", display: "grid", gap: 8, justifyItems: "center" }}>
            <span>No crashes, failovers, or guardrail blocks in this filter.</span>
            {incidentFilter !== "all" && (
              <button
                type="button"
                className="proj-inline-link"
                onClick={() => {
                  setIncidentFilter("all");
                  setIncidentPage(1);
                }}
              >
                Reset filter
              </button>
            )}
          </div>
        ) : (
          <>
            <div style={{ overflowX: "auto" }}>
              <table style={{ width: "100%", borderCollapse: "collapse", fontSize: "0.8rem", fontVariantNumeric: "tabular-nums" }}>
                <thead>
                  <tr style={{ textAlign: "left", color: "var(--ink-muted)", borderBottom: "1px solid var(--border-hairline)" }}>
                    <th style={{ padding: "0.45rem 0.5rem", fontWeight: 500 }}>Severity</th>
                    <th style={{ padding: "0.45rem 0.5rem", fontWeight: 500 }}>Error / event</th>
                    <th style={{ padding: "0.45rem 0.5rem", fontWeight: 500 }}>Plain-English explanation</th>
                    <th style={{ padding: "0.45rem 0.5rem", fontWeight: 500, textAlign: "right" }}>Time</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredIncidents
                    .slice((incidentPage - 1) * INCIDENT_PAGE_SIZE, incidentPage * INCIDENT_PAGE_SIZE)
                    .map((inc, localIdx) => {
                      const absIdx = (incidentPage - 1) * INCIDENT_PAGE_SIZE + localIdx;
                      const isExpanded = expandedIncidentIdx === absIdx;
                      const explained = explainIncident(inc.raw_error_code, inc.plain_summary);
                      return (
                        <React.Fragment key={`${inc.ts}-${absIdx}`}>
                          <tr
                            className="dash-clickable-row"
                            tabIndex={0}
                            aria-expanded={isExpanded}
                            onClick={() => setExpandedIncidentIdx(isExpanded ? null : absIdx)}
                            onKeyDown={(e) => {
                              if (e.key === "Enter" || e.key === " ") {
                                e.preventDefault();
                                setExpandedIncidentIdx(isExpanded ? null : absIdx);
                              }
                            }}
                            style={{ borderBottom: "1px solid rgba(244, 234, 213, 0.05)" }}
                          >
                            <td style={{ padding: "0.55rem 0.5rem", whiteSpace: "nowrap" }}>
                              <span
                                className="severity-pill"
                                data-severity={inc.category.toLowerCase()}
                                style={{
                                  display: "inline-flex",
                                  alignItems: "center",
                                  gap: 6,
                                  padding: "2px 8px",
                                  borderRadius: 999,
                                  fontSize: 11,
                                  fontWeight: 600,
                                  background:
                                    /error|fail|blocked|denied|crash/i.test(inc.category)
                                      ? "var(--status-danger-bg)"
                                      : /warn|limit|retry|pause/i.test(inc.category)
                                        ? "var(--status-warn-bg)"
                                        : "var(--status-ok-bg)",
                                  border:
                                    /error|fail|blocked|denied|crash/i.test(inc.category)
                                      ? "1px solid var(--status-danger-border)"
                                      : /warn|limit|retry|pause/i.test(inc.category)
                                        ? "1px solid var(--status-warn-border)"
                                        : "1px solid var(--status-ok-border)",
                                  color:
                                    /error|fail|blocked|denied|crash/i.test(inc.category)
                                      ? "var(--status-danger)"
                                      : /warn|limit|retry|pause/i.test(inc.category)
                                        ? "var(--status-warn)"
                                        : "var(--status-ok)",
                                }}
                              >
                                <span
                                  style={{
                                    width: 6,
                                    height: 6,
                                    borderRadius: "50%",
                                    background:
                                      /error|fail|blocked|denied|crash/i.test(inc.category)
                                        ? "var(--status-danger)"
                                        : /warn|limit|retry|pause/i.test(inc.category)
                                          ? "var(--status-warn)"
                                          : "var(--status-ok)",
                                  }}
                                  aria-hidden="true"
                                />
                                {inc.category}
                              </span>
                            </td>
                            <td className="mono" style={{ padding: "0.55rem 0.5rem", color: "var(--ink-primary)", fontSize: 12 }}>
                              {inc.raw_error_code || inc.category.toUpperCase()}
                            </td>
                            <td style={{ padding: "0.55rem 0.5rem", color: "var(--ink-secondary)" }}>
                              <span>{explained.title}</span>
                              {inc.saved_nano_usd > 0 && (
                                <span className="mono" style={{ color: "var(--status-ok)", marginLeft: 8, fontSize: 11.5 }}>
                                  Saved {formatMoney(inc.saved_nano_usd, unit, inrPerUsd)}
                                </span>
                              )}
                            </td>
                            <td title={inc.ts} style={{ padding: "0.55rem 0.5rem", textAlign: "right", color: "var(--ink-muted)", whiteSpace: "nowrap", fontSize: 12 }}>
                              {formatLedgerTime(inc.ts)}
                            </td>
                          </tr>
                          {isExpanded && (
                            <tr style={{ background: "var(--bg-canvas)", borderBottom: "1px solid var(--border-hairline)" }}>
                              <td colSpan={4} style={{ padding: "0.7rem 0.9rem" }}>
                                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12, flexWrap: "wrap" }}>
                                  <div className="mono" style={{ fontSize: 11.5, color: "var(--ink-secondary)" }}>
                                    {inc.plain_summary} · task_id={inc.task_id ?? "none"} · epoch={inc.attempt_epoch ?? 0} · code={inc.raw_error_code ?? "none"}
                                  </div>
                                  {explained.actionLabel && explained.actionTarget && onNavigate && (
                                    <button
                                      type="button"
                                      className="proj-inline-link"
                                      style={{ color: "var(--accent-brand)" }}
                                      onClick={(e) => {
                                        e.stopPropagation();
                                        onNavigate(explained.actionTarget!);
                                      }}
                                    >
                                      {explained.actionLabel}
                                    </button>
                                  )}
                                </div>
                              </td>
                            </tr>
                          )}
                        </React.Fragment>
                      );
                    })}
                </tbody>
              </table>
            </div>
            <Pager
              page={incidentPage}
              total={filteredIncidents.length}
              pageSize={INCIDENT_PAGE_SIZE}
              onPageChange={setIncidentPage}
            />
          </>
        )}
      </section>

      {/* Section 5: Approx Provider Bill Breakdown (By Model + By Project) */}
      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(320px, 1fr))", gap: "1rem" }}>
        {(() => {
          const sortedModels = [...data.model_bill_breakdown].sort(
            (a, b) => b.approx_cost_nano_usd - a.approx_cost_nano_usd,
          );
          const usedModels = sortedModels.filter(
            (m) => m.approx_cost_nano_usd > 0 || m.tokens_in > 0 || m.tokens_out > 0,
          );
          const unusedCount = sortedModels.length - usedModels.length;
          const visibleModels = showUnusedModels ? sortedModels : usedModels;
          const maxModelCost = Math.max(1, ...visibleModels.map((m) => m.approx_cost_nano_usd));
          return (
            <div className="card" style={{ display: "flex", flexDirection: "column", gap: "0.75rem" }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <h3 style={{ margin: 0, fontSize: "0.98rem", fontWeight: 600, color: "var(--ink-primary)" }}>
                  Approx provider bill — by model
                </h3>
                {unusedCount > 0 && (
                  <button
                    type="button"
                    className="proj-inline-link mono"
                    style={{ fontSize: 11.5 }}
                    onClick={() => {
                      setShowUnusedModels((v) => !v);
                      setModelPage(1);
                    }}
                  >
                    {showUnusedModels ? "Hide unused" : `Show unused models (${unusedCount})`}
                  </button>
                )}
              </div>
              {visibleModels.length === 0 ? (
                <div style={{ color: "var(--ink-muted)", fontSize: "0.82rem", padding: "0.5rem 0" }}>
                  No active model spend in this period.
                </div>
              ) : (
                <>
                  <div style={{ display: "flex", flexDirection: "column", gap: "0.45rem" }}>
                    {visibleModels
                      .slice((modelPage - 1) * MODEL_PAGE_SIZE, modelPage * MODEL_PAGE_SIZE)
                      .map((m) => {
                        const pct = Math.min(100, (m.approx_cost_nano_usd / maxModelCost) * 100);
                        return (
                          <div
                            key={`${m.provider}:${m.model}`}
                            className="dash-clickable-row"
                            onClick={() => onNavigate?.("provider-keys")}
                            style={{
                              padding: "0.55rem 0.7rem",
                              background: "var(--bg-inset)",
                              borderRadius: "7px",
                              border: "1px solid var(--border-hairline)",
                              fontSize: "0.8rem",
                              display: "grid",
                              gap: 4,
                            }}
                          >
                            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                              <span style={{ color: "var(--ink-primary)", fontWeight: 500 }}>
                                {m.model}{" "}
                                <span className="mono" style={{ color: "var(--ink-muted)", fontSize: "0.7rem" }}>
                                  {m.provider}
                                </span>
                              </span>
                              <span className="mono" style={{ fontWeight: 600, color: "var(--ink-primary)", fontVariantNumeric: "tabular-nums" }}>
                                {formatMoney(m.approx_cost_nano_usd, unit, inrPerUsd)}
                              </span>
                            </div>
                            <div className="mono" style={{ fontSize: "0.71rem", color: "var(--ink-muted)", fontVariantNumeric: "tabular-nums" }}>
                              {formatTokens(m.tokens_in)} in · {formatTokens(m.tokens_out)} out · {m.tokens_exact ? "Exact" : "Est."}
                            </div>
                            {m.approx_cost_nano_usd > 0 && (
                              <div style={{ height: 4, borderRadius: 999, background: "var(--border-hairline)", overflow: "hidden" }}>
                                <div style={{ width: `${pct}%`, height: "100%", background: "var(--accent-brand)" }} />
                              </div>
                            )}
                          </div>
                        );
                      })}
                  </div>
                  <Pager
                    page={modelPage}
                    total={visibleModels.length}
                    pageSize={MODEL_PAGE_SIZE}
                    onPageChange={setModelPage}
                  />
                </>
              )}
            </div>
          );
        })()}

        <div className="card" style={{ display: "flex", flexDirection: "column", gap: "0.75rem" }}>
          <h3 style={{ margin: 0, fontSize: "0.98rem", fontWeight: 600, color: "var(--ink-primary)" }}>
            Daily spend vs. cap — by project
          </h3>
          {data.project_summaries.length === 0 ? (
            <div style={{ color: "var(--ink-muted)", fontSize: "0.82rem" }}>No projects created yet.</div>
          ) : (
            <>
              <div style={{ display: "flex", flexDirection: "column", gap: "0.5rem" }}>
                {data.project_summaries
                  .slice((projectPage - 1) * PROJECT_PAGE_SIZE, projectPage * PROJECT_PAGE_SIZE)
                  .map((p) => {
                    const cap = p.daily_budget_nano_usd ?? 0;
                    const pct = cap > 0 ? Math.min(100, (p.daily_spent_nano_usd / cap) * 100) : 0;
                    return (
                      <button
                        key={p.project_id}
                        type="button"
                        className="dash-clickable-row"
                        onClick={() =>
                          onOpenProject
                            ? onOpenProject(p.project_id)
                            : onNavigate?.("projects")
                        }
                        style={{
                          width: "100%",
                          textAlign: "left",
                          padding: "0.6rem 0.75rem",
                          background: "var(--bg-inset)",
                          borderRadius: "7px",
                          border: "1px solid var(--border-hairline)",
                          color: "var(--ink-primary)",
                        }}
                      >
                        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", fontSize: "0.82rem", gap: 8 }}>
                          <span style={{ fontWeight: 600 }}>{p.name}</span>
                          <span className="mono" style={{ color: "var(--ink-secondary)", display: "inline-flex", alignItems: "center", gap: 6, fontVariantNumeric: "tabular-nums" }}>
                            {formatMoney(p.daily_spent_nano_usd, unit, inrPerUsd)} /{" "}
                            {p.daily_budget_nano_usd != null
                              ? formatMoney(p.daily_budget_nano_usd, unit, inrPerUsd)
                              : "No daily cap"}
                          </span>
                        </div>
                        {cap > 0 && (
                          <div style={{ height: 5, background: "var(--border-hairline)", borderRadius: 999, marginTop: "0.4rem", overflow: "hidden" }}>
                            <div style={{ width: `${pct}%`, height: "100%", background: pct >= 95 ? "var(--status-danger)" : "var(--status-ok)" }} />
                          </div>
                        )}
                      </button>
                    );
                  })}
              </div>
              <Pager
                page={projectPage}
                total={data.project_summaries.length}
                pageSize={PROJECT_PAGE_SIZE}
                onPageChange={setProjectPage}
              />
            </>
          )}
        </div>
      </div>

      {/* Section 6: ORBIT Recharge & Coin Deduction Audit Ledger (10/page + Unified Formatting) */}
      <section className="card" style={{ display: "flex", flexDirection: "column", gap: "0.85rem" }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "0.5rem" }}>
          <h3 style={{ margin: 0, fontSize: "0.98rem", fontWeight: 600, color: "var(--ink-primary)" }}>
            ORBIT recharge &amp; deduction audit ledger
          </h3>
          <div style={{ display: "flex", gap: "0.5rem", alignItems: "center", flexWrap: "wrap" }}>
            <div className="dash-seg-group" role="tablist" aria-label="Filter ledger">
              {(["all", "recharge", "deduction"] as const).map((lf) => (
                <button
                  key={lf}
                  type="button"
                  role="tab"
                  aria-selected={ledgerFilter === lf}
                  onClick={() => { setLedgerFilter(lf); setLedgerPage(1); }}
                  className={`dash-seg-btn ${ledgerFilter === lf ? "is-active" : ""}`}
                >
                  {lf === "all" ? "All" : lf === "recharge" ? "Recharges" : "Deductions"}
                </button>
              ))}
            </div>
            <button
              type="button"
              className="btn"
              style={{ minHeight: 30, minWidth: 102, padding: "0 0.65rem", fontSize: "0.75rem", justifyContent: "center" }}
              onClick={() => {
                onExportCsv();
                setExportState("done");
                window.setTimeout(() => setExportState("idle"), 1600);
              }}
            >
              <Download size={12} /> {exportState === "done" ? "Exported" : "Export CSV"}
            </button>
            {onNavigate && (
              <button
                type="button"
                className="proj-inline-link"
                style={{ color: "var(--accent-brand)", fontSize: "0.78rem" }}
                onClick={() => onNavigate("credits")}
              >
                View full credits
              </button>
            )}
          </div>
        </div>

        <div style={{ overflowX: "auto" }}>
          <table style={{ width: "100%", borderCollapse: "collapse", fontSize: "0.8rem", fontVariantNumeric: "tabular-nums" }}>
            <thead>
              <tr style={{ textAlign: "left", color: "var(--ink-muted)", borderBottom: "1px solid var(--border-hairline)" }}>
                <th style={{ padding: "0.5rem", fontWeight: 500 }}>Time</th>
                <th style={{ padding: "0.5rem", fontWeight: 500 }}>Type</th>
                <th style={{ padding: "0.5rem", fontWeight: 500 }}>Description</th>
                <th style={{ padding: "0.5rem", fontWeight: 500, textAlign: "right" }}>Delta</th>
                <th style={{ padding: "0.5rem", fontWeight: 500, textAlign: "right" }}>Balance after</th>
              </tr>
            </thead>
            <tbody>
              {filteredLedger.length === 0 ? (
                <tr>
                  <td colSpan={5} style={{ padding: "1.25rem", textAlign: "center", color: "var(--ink-muted)" }}>
                    No ledger entries in this range.
                  </td>
                </tr>
              ) : (
                filteredLedger
                  .slice((ledgerPage - 1) * LEDGER_PAGE_SIZE, ledgerPage * LEDGER_PAGE_SIZE)
                  .map((row) => {
                    const meta = classifyLedgerRow(row.entry_type, row.operation, row.delta_nano_usd);
                    const isOpen = expandedLedgerId === row.entry_id;
                    return (
                      <React.Fragment key={row.entry_id}>
                        <tr
                          className="dash-clickable-row"
                          onClick={() => setExpandedLedgerId(isOpen ? null : row.entry_id)}
                          style={{ borderBottom: "1px solid rgba(244, 234, 213, 0.05)" }}
                        >
                          <td title={row.ts} style={{ padding: "0.5rem", fontSize: "0.75rem", color: "var(--ink-muted)", whiteSpace: "nowrap" }}>
                            {formatLedgerTime(row.ts)}
                          </td>
                          <td style={{ padding: "0.5rem", whiteSpace: "nowrap" }}>
                            <span
                              style={{
                                display: "inline-flex",
                                alignItems: "center",
                                gap: 6,
                                padding: "2px 8px",
                                borderRadius: 999,
                                fontSize: 11,
                                fontWeight: 500,
                                color: meta.color,
                                background: meta.bg,
                                border: `1px solid ${meta.border}`,
                              }}
                            >
                              <span style={{ width: 6, height: 6, borderRadius: "50%", background: meta.color }} aria-hidden="true" />
                              {meta.label}
                            </span>
                          </td>
                          <td style={{ padding: "0.5rem", color: "var(--ink-secondary)" }}>
                            {row.unit_rate_label}
                          </td>
                          <td
                            className="mono"
                            style={{
                              padding: "0.5rem",
                              textAlign: "right",
                              fontWeight: 600,
                              color: row.delta_nano_usd >= 0 ? "var(--status-ok)" : "var(--status-warn)",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {formatSignedMoney(row.delta_nano_usd, unit, inrPerUsd)}
                          </td>
                          <td className="mono" style={{ padding: "0.5rem", textAlign: "right", color: "#c9d0dc", whiteSpace: "nowrap" }}>
                            {formatMoney(row.balance_after_nano_usd, unit, inrPerUsd)}
                          </td>
                        </tr>
                        {isOpen && row.task_or_ref && (
                          <tr style={{ background: "var(--bg-canvas)", borderBottom: "1px solid var(--border-hairline)" }}>
                            <td colSpan={5} className="mono" style={{ padding: "0.5rem 0.75rem", fontSize: 11.5, color: "var(--ink-secondary)" }}>
                              ref: {row.task_or_ref} · operation: {row.operation}
                            </td>
                          </tr>
                        )}
                      </React.Fragment>
                    );
                  })
              )}
            </tbody>
          </table>
        </div>
        <Pager
          page={ledgerPage}
          total={filteredLedger.length}
          pageSize={LEDGER_PAGE_SIZE}
          onPageChange={setLedgerPage}
        />
      </section>
    </div>
  );
};
