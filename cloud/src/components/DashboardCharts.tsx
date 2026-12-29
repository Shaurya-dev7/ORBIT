import React, { useState } from "react";
import type { TenantDashboardData } from "../lib/consoleApi";
import { type DisplayUnit, formatMoney, formatTokens } from "../lib/units";

type ActivityMetric = "requests" | "tokens" | "provider_bill" | "orbit_coins";

interface DashboardChartsProps {
  data: TenantDashboardData;
  unit: DisplayUnit;
  inrPerUsd: number;
  onSwitchTo30d?: () => void;
  onOpenConsole?: () => void;
  onOpenProviderKeys?: () => void;
}

export const DashboardCharts: React.FC<DashboardChartsProps> = ({
  data,
  unit,
  inrPerUsd,
  onSwitchTo30d,
  onOpenConsole,
  onOpenProviderKeys,
}) => {
  const [activityMetric, setActivityMetric] = useState<ActivityMetric>("requests");
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [safetyHoverIdx, setSafetyHoverIdx] = useState<number | null>(null);
  const [activeFeeIdx, setActiveFeeIdx] = useState<number | null>(null);

  const buckets = data.timeseries ?? [];
  const maxActivity = Math.max(
    1,
    ...buckets.map((b) => {
      if (activityMetric === "requests") return b.requests;
      if (activityMetric === "tokens") return b.tokens_in + b.tokens_out + b.tokens_cached;
      if (activityMetric === "provider_bill") return b.approx_provider_bill_nano_usd;
      return b.orbit_deducted_nano_usd;
    }),
  );

  const maxSafety = Math.max(
    1,
    ...buckets.map(
      (b) =>
        b.crashes_recovered +
        b.failovers +
        b.loops_stopped +
        b.pii_masked +
        b.outcome_unknown_paused,
    ),
  );

  const bd = data.orbit_deduction_breakdown ?? {
    gateway_calls: 0,
    durable_steps: 0,
    security_checks: 0,
    sandbox_compute: 0,
    storage_gb_day: 0,
  };
  const totalDeducted = Math.max(
    1,
    bd.gateway_calls +
      bd.durable_steps +
      bd.security_checks +
      bd.sandbox_compute +
      bd.storage_gb_day,
  );
  const bdItems = [
    { label: "Gateway Calls", value: bd.gateway_calls, color: "#10b981" },
    { label: "Durable Steps", value: bd.durable_steps, color: "#e7dfd1" },
    { label: "Security / PII Checks", value: bd.security_checks, color: "#e0283a" },
    { label: "Sandbox Compute", value: bd.sandbox_compute, color: "#2dd4bf" },
    { label: "Storage (GB-Day)", value: bd.storage_gb_day, color: "#64748b" },
  ];
  const rawTotalDeducted = bdItems.reduce((s, it) => s + it.value, 0);

  const totalSafetyIncidents = buckets.reduce(
    (sum, b) =>
      sum +
      b.crashes_recovered +
      b.failovers +
      b.loops_stopped +
      b.pii_masked +
      b.outcome_unknown_paused,
    0,
  );
  const sortedProviderKeys = [...(data.provider_key_stats ?? [])].sort(
    (a, b) => b.requests - a.requests,
  );

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "0.85rem" }}>
      <div className="dash-charts-grid">
      {/* Chart 1: Activity & Spend Over Time */}
      <div className="card" style={{ display: "flex", flexDirection: "column", gap: "0.75rem" }}>
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            flexWrap: "wrap",
            gap: "0.5rem",
          }}
        >
          <div>
            <div style={{ fontWeight: 600, fontSize: "0.95rem", color: "var(--ink-primary)" }}>
              Activity &amp; spend over time
            </div>
            <div className="mono" style={{ fontSize: "0.72rem", color: "var(--ink-muted)" }}>
              {buckets.length} bucket{buckets.length === 1 ? "" : "s"} in range
            </div>
          </div>
          <div className="dash-seg-group" role="group" aria-label="Activity metric">
            {(
              [
                ["requests", "Requests"],
                ["tokens", "Tokens"],
                ["provider_bill", "Provider bill"],
                ["orbit_coins", "ORBIT coins"],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                onClick={() => setActivityMetric(id)}
                className={`dash-seg-btn ${activityMetric === id ? "is-active" : ""}`}
                aria-pressed={activityMetric === id}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        {buckets.length === 0 ? (
          <div style={{ padding: "2rem 1rem", textAlign: "center", display: "grid", gap: 8, justifyItems: "center" }}>
            <div style={{ fontSize: "0.86rem", fontWeight: 500, color: "var(--ink-primary)" }}>
              No activity in this period
            </div>
            <div style={{ fontSize: "0.76rem", color: "var(--ink-muted)", maxWidth: 340 }}>
              Try expanding the timeframe to 30D or send a governed test call from Console.
            </div>
            <div style={{ display: "flex", gap: 8, flexWrap: "wrap", justifyContent: "center", marginTop: 4 }}>
              {onSwitchTo30d && (
                <button type="button" className="btn" style={{ minHeight: 30, fontSize: "0.75rem" }} onClick={onSwitchTo30d}>
                  Switch to 30D
                </button>
              )}
              {onOpenConsole && (
                <button type="button" className="btn btn-primary" style={{ minHeight: 30, fontSize: "0.75rem" }} onClick={onOpenConsole}>
                  Open Console
                </button>
              )}
            </div>
          </div>
        ) : (
          <div style={{ position: "relative" }}>
            <svg viewBox="0 0 460 168" style={{ width: "100%", height: "168px", display: "block" }}>
              <defs>
                <linearGradient id="orbitEmeraldBarGrad" x1="0" y1="0" x2="0" y2="1">
                  <stop offset="0%" stopColor="var(--accent-emerald-bright)" />
                  <stop offset="100%" stopColor="var(--accent-emerald)" stopOpacity="0.72" />
                </linearGradient>
              </defs>
              {/* 4 Horizontal Hairline Gridlines + Right-Aligned Y-Axis Ticks */}
              {[0, 1, 2, 3].map((step) => {
                const ratio = step / 3;
                const y = 132 - ratio * 108;
                const tickRaw = maxActivity * ratio;
                const tickLabel =
                  activityMetric === "tokens"
                    ? formatTokens(Math.round(tickRaw))
                    : activityMetric === "provider_bill" || activityMetric === "orbit_coins"
                      ? formatMoney(Math.round(tickRaw), unit, inrPerUsd)
                      : Math.round(tickRaw).toLocaleString("en-US");
                return (
                  <g key={step}>
                    <line
                      x1="12"
                      y1={y}
                      x2="404"
                      y2={y}
                      stroke="var(--border-hairline)"
                      strokeWidth="1"
                    />
                    <text
                      x="412"
                      y={y + 3.5}
                      fill="var(--ink-muted)"
                      fontSize="9.5"
                      fontFamily="ui-monospace, SFMono-Regular, Menlo, monospace"
                    >
                      {tickLabel}
                    </text>
                  </g>
                );
              })}

              {/* Capped <= 48px Rounded-Top Bars + X-Axis Labels */}
              {buckets.map((b, i) => {
                const val =
                  activityMetric === "requests"
                    ? b.requests
                    : activityMetric === "tokens"
                      ? b.tokens_in + b.tokens_out + b.tokens_cached
                      : activityMetric === "provider_bill"
                        ? b.approx_provider_bill_nano_usd
                        : b.orbit_deducted_nano_usd;
                const plotW = 384;
                const slotW = plotW / Math.max(1, buckets.length);
                const barW = Math.min(48, Math.max(10, Math.floor(slotW * 0.56)));
                const centerX = 16 + slotW * (i + 0.5);
                const x = centerX - barW / 2;
                const h = val <= 0 ? 2 : Math.max(6, Math.round((val / maxActivity) * 108));
                const y = 132 - h;
                const showLabel =
                  buckets.length <= 8 || i === 0 || i === buckets.length - 1 || i % Math.ceil(buckets.length / 6) === 0;
                const xLabel = b.bucket_ts.slice(5, 16).replace("T", " ");
                return (
                  <g
                    key={b.bucket_ts}
                    role="button"
                    tabIndex={0}
                    aria-label={`${xLabel}: ${b.requests} requests, ${formatTokens(b.tokens_in + b.tokens_out)} tokens`}
                    onMouseEnter={() => setHoverIdx(i)}
                    onMouseLeave={() => setHoverIdx(null)}
                    onFocus={() => setHoverIdx(i)}
                    onBlur={() => setHoverIdx(null)}
                    onClick={() => setHoverIdx(hoverIdx === i ? null : i)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        setHoverIdx(hoverIdx === i ? null : i);
                      }
                    }}
                    style={{ cursor: "pointer", outline: "none" }}
                  >
                    <rect
                      x={x}
                      y={y}
                      width={barW}
                      height={h}
                      rx={5}
                      fill="url(#orbitEmeraldBarGrad)"
                      opacity={hoverIdx === i ? 1 : 0.9}
                    />
                    {showLabel && (
                      <text
                        x={centerX}
                        y={152}
                        textAnchor="middle"
                        fill="var(--ink-muted)"
                        fontSize="9.5"
                        fontFamily="ui-monospace, SFMono-Regular, Menlo, monospace"
                      >
                        {xLabel}
                      </text>
                    )}
                  </g>
                );
              })}
            </svg>
            {hoverIdx !== null && buckets[hoverIdx] && (
              <div
                className="mono"
                style={{
                  marginTop: "0.35rem",
                  padding: "0.45rem 0.65rem",
                  background: "var(--bg-inset)",
                  border: "1px solid var(--border-hairline)",
                  borderRadius: "7px",
                  fontSize: "0.73rem",
                  color: "var(--ink-primary)",
                  fontVariantNumeric: "tabular-nums",
                }}
              >
                {buckets[hoverIdx].bucket_ts.slice(0, 16).replace("T", " ")} ·{" "}
                {buckets[hoverIdx].requests} reqs ·{" "}
                {formatTokens(buckets[hoverIdx].tokens_in + buckets[hoverIdx].tokens_out)} toks ·{" "}
                Est. {formatMoney(buckets[hoverIdx].approx_provider_bill_nano_usd, unit, inrPerUsd)} ·{" "}
                ORBIT {formatMoney(buckets[hoverIdx].orbit_deducted_nano_usd, unit, inrPerUsd)}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Chart 2: Work Distribution by Named API Key */}
      <div className="card" style={{ display: "flex", flexDirection: "column", gap: "0.75rem" }}>
        <div>
          <div style={{ fontWeight: 600, fontSize: "0.95rem", color: "var(--ink-primary)" }}>
            Work distribution by key
          </div>
          <div
            style={{
              display: "flex",
              alignItems: "center",
              gap: "0.75rem",
              flexWrap: "wrap",
              marginTop: "0.25rem",
              fontSize: "0.72rem",
              color: "var(--ink-secondary)",
            }}
          >
            <span style={{ display: "inline-flex", alignItems: "center", gap: "0.3rem" }}>
              <span aria-hidden="true" style={{ width: 6, height: 6, borderRadius: "50%", background: "var(--status-ok)" }} />
              Succeeded
            </span>
            <span style={{ display: "inline-flex", alignItems: "center", gap: "0.3rem" }}>
              <span aria-hidden="true" style={{ width: 6, height: 6, borderRadius: "50%", background: "var(--status-warn)" }} />
              Rate-limited
            </span>
            <span style={{ display: "inline-flex", alignItems: "center", gap: "0.3rem" }}>
              <span aria-hidden="true" style={{ width: 6, height: 6, borderRadius: "50%", background: "var(--status-danger)" }} />
              Failed
            </span>
          </div>
        </div>
        {sortedProviderKeys.length === 0 ? (
          <div style={{ padding: "2rem 0", textAlign: "center", color: "var(--ink-muted)", fontSize: "0.8rem" }}>
            Add an AI provider key to see traffic distribution.
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: "0.65rem" }}>
            {sortedProviderKeys.map((k) => {
              const tot = Math.max(1, k.requests);
              const okPct = (k.succeeded / tot) * 100;
              const rlPct = (k.rate_limited_429 / tot) * 100;
              const errPct = ((k.upstream_errors_5xx + k.auth_quota_errors) / tot) * 100;
              const isInvalid = k.health_status === "invalid_key";
              return (
                <div
                  key={k.key_id}
                  role={onOpenProviderKeys ? "button" : undefined}
                  tabIndex={onOpenProviderKeys ? 0 : undefined}
                  onClick={onOpenProviderKeys}
                  onKeyDown={(e) => {
                    if (onOpenProviderKeys && (e.key === "Enter" || e.key === " ")) {
                      e.preventDefault();
                      onOpenProviderKeys();
                    }
                  }}
                  style={{ cursor: onOpenProviderKeys ? "pointer" : "default", borderRadius: 6, padding: "2px 4px", margin: "-2px -4px" }}
                >
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      gap: "0.5rem",
                      fontSize: "0.78rem",
                      marginBottom: "0.28rem",
                    }}
                  >
                    <span style={{ fontWeight: 500, display: "inline-flex", alignItems: "center", gap: "0.4rem", flexWrap: "wrap" }}>
                      {k.name}
                      <span className="mono" style={{ color: "var(--ink-muted)", fontSize: "0.7rem" }}>
                        {k.provider}
                      </span>
                      {isInvalid && (
                        <span
                          style={{
                            display: "inline-flex",
                            alignItems: "center",
                            gap: "0.25rem",
                            fontSize: "0.68rem",
                            color: "var(--status-danger)",
                            background: "var(--status-danger-bg)",
                            border: "1px solid var(--status-danger-border)",
                            borderRadius: "999px",
                            padding: "0.05rem 0.4rem",
                          }}
                        >
                          <span aria-hidden="true" style={{ width: 5, height: 5, borderRadius: "50%", background: "var(--status-danger)" }} />
                          Invalid key
                        </span>
                      )}
                    </span>
                    <span className="mono" style={{ color: "var(--ink-secondary)", whiteSpace: "nowrap" }}>
                      {k.requests} reqs ({k.traffic_share_pct.toFixed(0)}%)
                    </span>
                  </div>
                  <div
                    style={{
                      display: "flex",
                      height: "6px",
                      borderRadius: "999px",
                      overflow: "hidden",
                      background: "var(--bg-inset)",
                      border: "1px solid var(--border-hairline)",
                    }}
                  >
                    <div style={{ width: `${okPct}%`, background: "var(--status-ok)" }} title={`Succeeded: ${k.succeeded}`} />
                    <div style={{ width: `${rlPct}%`, background: "var(--status-warn)" }} title={`429: ${k.rate_limited_429}`} />
                    <div style={{ width: `${errPct}%`, background: "var(--status-danger)" }} title={`Failed: ${k.upstream_errors_5xx + k.auth_quota_errors}`} />
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>
      </div>

      <div className="dash-charts-grid">
      {/* Chart 3: Crashes, Failovers & Guardrail Saves Timeline */}
      <div className="card" style={{ display: "flex", flexDirection: "column", gap: "0.75rem" }}>
        <div>
          <div style={{ fontWeight: 600, fontSize: "0.95rem", color: "var(--ink-primary)" }}>
            Crashes, failovers &amp; guardrail saves
          </div>
          <div style={{ fontSize: "0.72rem", color: "var(--ink-muted)" }}>
            Monitors crash recoveries, key failovers, loops stopped, PII masks, and approval pauses.
          </div>
        </div>
        {buckets.length === 0 || totalSafetyIncidents === 0 ? (
          <div
            style={{
              padding: "1.65rem 1rem",
              textAlign: "center",
            }}
          >
            <div style={{ fontSize: "0.84rem", fontWeight: 500, color: "var(--ink-primary)" }}>
              No incidents recorded in this period
            </div>
            <div style={{ fontSize: "0.75rem", color: "var(--ink-muted)", marginTop: "0.25rem" }}>
              ORBIT automatically logs crash recoveries, 429 failovers, runaway loop stops, and PII masks here.
            </div>
          </div>
        ) : (
          <div>
            <svg viewBox="0 0 420 120" style={{ width: "100%", height: "120px", display: "block" }}>
              {buckets.map((b, i) => {
                const total =
                  b.crashes_recovered +
                  b.failovers +
                  b.loops_stopped +
                  b.pii_masked +
                  b.outcome_unknown_paused;
                const barW = Math.max(8, Math.floor(380 / Math.max(1, buckets.length)) - 4);
                const x = 18 + i * (380 / Math.max(1, buckets.length));
                const h = total === 0 ? 3 : Math.max(6, Math.round((total / maxSafety) * 90));
                const y = 104 - h;
                return (
                  <rect
                    key={b.bucket_ts}
                    x={x}
                    y={y}
                    width={barW}
                    height={h}
                    rx={3}
                    fill={total > 0 ? "var(--status-ok)" : "var(--border-hairline)"}
                    onMouseEnter={() => setSafetyHoverIdx(i)}
                    onMouseLeave={() => setSafetyHoverIdx(null)}
                    style={{ cursor: "pointer" }}
                  />
                );
              })}
              <line x1="12" y1="106" x2="408" y2="106" stroke="var(--border-hairline)" strokeWidth="1" />
            </svg>
            {safetyHoverIdx !== null && buckets[safetyHoverIdx] && (
              <div
                className="mono"
                style={{
                  marginTop: "0.35rem",
                  padding: "0.4rem 0.6rem",
                  background: "var(--bg-inset)",
                  border: "1px solid var(--border-hairline)",
                  borderRadius: "6px",
                  fontSize: "0.74rem",
                }}
              >
                {buckets[safetyHoverIdx].bucket_ts.slice(0, 10)} · Failovers:{" "}
                {buckets[safetyHoverIdx].failovers} · Crashes:{" "}
                {buckets[safetyHoverIdx].crashes_recovered} · Loops:{" "}
                {buckets[safetyHoverIdx].loops_stopped} · PII:{" "}
                {buckets[safetyHoverIdx].pii_masked}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Chart 4: ORBIT Fee Breakdown */}
      <div className="card" style={{ display: "flex", flexDirection: "column", gap: "0.85rem", paddingBottom: "1.25rem" }}>
        <div>
          <div style={{ fontWeight: 600, fontSize: "0.95rem", color: "var(--ink-primary)" }}>
            ORBIT fee breakdown
          </div>
          <div style={{ fontSize: "0.74rem", color: "var(--ink-muted)", marginTop: "0.15rem" }}>
            Exact wallet deductions by kernel operation
          </div>
        </div>
        <div
          style={{
            display: "flex",
            height: "8px",
            borderRadius: "999px",
            overflow: "hidden",
            background: "var(--border-hairline)",
            gap: "2px",
          }}
        >
          {rawTotalDeducted === 0 ? (
            <div style={{ width: "100%", background: "var(--accent-emerald-soft)" }} />
          ) : (
            bdItems.map((it, idx) => {
              const pct = (it.value / totalDeducted) * 100;
              if (pct <= 0) return null;
              return (
                <div
                  key={it.label}
                  onMouseEnter={() => setActiveFeeIdx(idx)}
                  onMouseLeave={() => setActiveFeeIdx(null)}
                  style={{
                    width: `${pct}%`,
                    background: it.color,
                    opacity: activeFeeIdx === null || activeFeeIdx === idx ? 1 : 0.35,
                    transition: "opacity 140ms ease",
                  }}
                  title={`${it.label}: ${formatMoney(it.value, unit, inrPerUsd)} (${pct.toFixed(1)}%)`}
                />
              );
            })
          )}
        </div>
        <div style={{ display: "grid", gap: "0.15rem" }}>
          {bdItems.map((it, idx) => {
            const pct = rawTotalDeducted > 0 ? (it.value / totalDeducted) * 100 : 0;
            const isHighlighted = activeFeeIdx === idx;
            return (
              <div
                key={it.label}
                tabIndex={0}
                onMouseEnter={() => setActiveFeeIdx(idx)}
                onMouseLeave={() => setActiveFeeIdx(null)}
                onFocus={() => setActiveFeeIdx(idx)}
                onBlur={() => setActiveFeeIdx(null)}
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                  fontSize: "0.8rem",
                  padding: "0.38rem 0.25rem",
                  borderRadius: 4,
                  background: isHighlighted ? "var(--bg-inset)" : "transparent",
                  borderBottom: "1px solid var(--border-hairline)",
                  fontVariantNumeric: "tabular-nums",
                  transition: "background-color 140ms ease",
                }}
              >
                <span style={{ display: "inline-flex", alignItems: "center", gap: "0.5rem", color: "var(--ink-secondary)" }}>
                  <span style={{ width: 7, height: 7, borderRadius: "50%", background: it.color, flexShrink: 0 }} />
                  {it.label}
                </span>
                <span className="mono" style={{ display: "inline-flex", alignItems: "center", gap: "0.6rem" }}>
                  <span style={{ color: "var(--ink-primary)", fontWeight: 500 }}>
                    {formatMoney(it.value, unit, inrPerUsd)}
                  </span>
                  <span style={{ color: "var(--ink-muted)", fontSize: "0.72rem", minWidth: "36px", textAlign: "right" }}>
                    {pct.toFixed(0)}%
                  </span>
                </span>
              </div>
            );
          })}
        </div>
      </div>
      </div>
    </div>
  );
};
