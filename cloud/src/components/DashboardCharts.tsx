import React, { useState } from "react";
import type { TenantDashboardData } from "../lib/consoleApi";
import { type DisplayUnit, formatMoney, formatTokens } from "../lib/units";

type ActivityMetric = "requests" | "tokens" | "provider_bill" | "orbit_coins";

interface DashboardChartsProps {
  data: TenantDashboardData;
  unit: DisplayUnit;
  inrPerUsd: number;
}

export const DashboardCharts: React.FC<DashboardChartsProps> = ({
  data,
  unit,
  inrPerUsd,
}) => {
  const [activityMetric, setActivityMetric] = useState<ActivityMetric>("requests");
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [safetyHoverIdx, setSafetyHoverIdx] = useState<number | null>(null);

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
    { label: "Gateway Calls", value: bd.gateway_calls, color: "#F5F6F8" },
    { label: "Durable Steps", value: bd.durable_steps, color: "#E5984B" },
    { label: "Security / PII Checks", value: bd.security_checks, color: "#10B981" },
    { label: "Sandbox Compute", value: bd.sandbox_compute, color: "#60A5FA" },
    { label: "Storage (GB-Day)", value: bd.storage_gb_day, color: "#8F99AD" },
  ];

  return (
    <div
      style={{
        display: "grid",
        gridTemplateColumns: "repeat(auto-fit, minmax(340px, 1fr))",
        gap: "1rem",
      }}
    >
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
            <div style={{ fontWeight: 600, fontSize: "0.95rem" }}>Activity &amp; Spend Over Time</div>
            <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
              {buckets.length} bucket{buckets.length === 1 ? "" : "s"} in range
            </div>
          </div>
          <div style={{ display: "flex", gap: "0.25rem", flexWrap: "wrap" }}>
            {(
              [
                ["requests", "Requests"],
                ["tokens", "Tokens"],
                ["provider_bill", "Provider Bill"],
                ["orbit_coins", "ORBIT Coins"],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                onClick={() => setActivityMetric(id)}
                className="mono"
                style={{
                  padding: "0.28rem 0.55rem",
                  fontSize: "0.72rem",
                  borderRadius: "5px",
                  border: "1px solid #1F232D",
                  background: activityMetric === id ? "#F5F6F8" : "#0C0E13",
                  color: activityMetric === id ? "#08090C" : "#B0B8C9",
                  cursor: "pointer",
                }}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        {buckets.length === 0 ? (
          <div className="mono" style={{ padding: "2rem 0", textAlign: "center", color: "#8F99AD", fontSize: "0.8rem" }}>
            No activity recorded in this window yet.
          </div>
        ) : (
          <div style={{ position: "relative" }}>
            <svg viewBox="0 0 420 140" style={{ width: "100%", height: "140px", display: "block" }}>
              {buckets.map((b, i) => {
                const val =
                  activityMetric === "requests"
                    ? b.requests
                    : activityMetric === "tokens"
                      ? b.tokens_in + b.tokens_out + b.tokens_cached
                      : activityMetric === "provider_bill"
                        ? b.approx_provider_bill_nano_usd
                        : b.orbit_deducted_nano_usd;
                const barW = Math.max(8, Math.floor(380 / Math.max(1, buckets.length)) - 4);
                const x = 18 + i * (380 / Math.max(1, buckets.length));
                const h = Math.max(4, Math.round((val / maxActivity) * 105));
                const y = 122 - h;
                return (
                  <g
                    key={b.bucket_ts}
                    onMouseEnter={() => setHoverIdx(i)}
                    onMouseLeave={() => setHoverIdx(null)}
                    style={{ cursor: "pointer" }}
                  >
                    <rect
                      x={x}
                      y={y}
                      width={barW}
                      height={h}
                      rx={3}
                      fill={hoverIdx === i ? "#FF6B2B" : "#E5984B"}
                      opacity={hoverIdx === i ? 1 : 0.85}
                    />
                  </g>
                );
              })}
              <line x1="12" y1="124" x2="408" y2="124" stroke="#1F232D" strokeWidth="1" />
            </svg>
            {hoverIdx !== null && buckets[hoverIdx] && (
              <div
                className="mono"
                style={{
                  marginTop: "0.35rem",
                  padding: "0.4rem 0.6rem",
                  background: "#08090C",
                  border: "1px solid #1F232D",
                  borderRadius: "6px",
                  fontSize: "0.74rem",
                  color: "#F5F6F8",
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
          <div style={{ fontWeight: 600, fontSize: "0.95rem" }}>Work Distribution by Named Key</div>
          <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
            Succeeded (green) · 429 Rate-Limited (amber) · Failed (red)
          </div>
        </div>
        {data.provider_key_stats.length === 0 ? (
          <div className="mono" style={{ padding: "2rem 0", textAlign: "center", color: "#8F99AD", fontSize: "0.8rem" }}>
            Add an AI provider key to see traffic distribution.
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: "0.65rem" }}>
            {data.provider_key_stats.map((k) => {
              const tot = Math.max(1, k.requests);
              const okPct = (k.succeeded / tot) * 100;
              const rlPct = (k.rate_limited_429 / tot) * 100;
              const errPct = ((k.upstream_errors_5xx + k.auth_quota_errors) / tot) * 100;
              return (
                <div key={k.key_id}>
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      fontSize: "0.78rem",
                      marginBottom: "0.25rem",
                    }}
                  >
                    <span style={{ fontWeight: 500 }}>
                      {k.name}{" "}
                      <span className="mono" style={{ color: "#8F99AD", fontSize: "0.7rem" }}>
                        ({k.provider})
                      </span>
                    </span>
                    <span className="mono" style={{ color: "#B0B8C9" }}>
                      {k.requests} reqs ({k.traffic_share_pct.toFixed(0)}%)
                    </span>
                  </div>
                  <div
                    style={{
                      display: "flex",
                      height: "8px",
                      borderRadius: "4px",
                      overflow: "hidden",
                      background: "#08090C",
                      border: "1px solid #1F232D",
                    }}
                  >
                    <div style={{ width: `${okPct}%`, background: "#10B981" }} title={`Succeeded: ${k.succeeded}`} />
                    <div style={{ width: `${rlPct}%`, background: "#F59E0B" }} title={`429: ${k.rate_limited_429}`} />
                    <div style={{ width: `${errPct}%`, background: "#EF4444" }} title={`Failed: ${k.upstream_errors_5xx + k.auth_quota_errors}`} />
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* Chart 3: Crashes, Failovers & Guardrail Saves Timeline */}
      <div className="card" style={{ display: "flex", flexDirection: "column", gap: "0.75rem" }}>
        <div>
          <div style={{ fontWeight: 600, fontSize: "0.95rem" }}>
            Crashes, Failovers &amp; Guardrail Saves
          </div>
          <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
            Crashes · Key Failovers · Loops Stopped · PII Masked · Pauses
          </div>
        </div>
        {buckets.length === 0 ? (
          <div className="mono" style={{ padding: "2rem 0", textAlign: "center", color: "#8F99AD", fontSize: "0.8rem" }}>
            Zero incidents recorded in this period.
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
                    fill={total > 0 ? "#10B981" : "#1F232D"}
                    onMouseEnter={() => setSafetyHoverIdx(i)}
                    onMouseLeave={() => setSafetyHoverIdx(null)}
                    style={{ cursor: "pointer" }}
                  />
                );
              })}
              <line x1="12" y1="106" x2="408" y2="106" stroke="#1F232D" strokeWidth="1" />
            </svg>
            {safetyHoverIdx !== null && buckets[safetyHoverIdx] && (
              <div
                className="mono"
                style={{
                  marginTop: "0.35rem",
                  padding: "0.4rem 0.6rem",
                  background: "#08090C",
                  border: "1px solid #1F232D",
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

      {/* Chart 4: ORBIT Coin Deduction Breakdown */}
      <div className="card" style={{ display: "flex", flexDirection: "column", gap: "0.75rem" }}>
        <div>
          <div style={{ fontWeight: 600, fontSize: "0.95rem" }}>ORBIT Fee Breakdown</div>
          <div className="mono" style={{ fontSize: "0.72rem", color: "#8F99AD" }}>
            Exact wallet deductions by kernel operation
          </div>
        </div>
        <div
          style={{
            display: "flex",
            height: "12px",
            borderRadius: "6px",
            overflow: "hidden",
            background: "#08090C",
            border: "1px solid #1F232D",
          }}
        >
          {bdItems.map((it) => (
            <div
              key={it.label}
              style={{
                width: `${(it.value / totalDeducted) * 100}%`,
                background: it.color,
              }}
              title={`${it.label}: ${formatMoney(it.value, unit, inrPerUsd)}`}
            />
          ))}
        </div>
        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: "0.45rem" }}>
          {bdItems.map((it) => (
            <div
              key={it.label}
              style={{
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
                fontSize: "0.78rem",
                padding: "0.25rem 0.4rem",
                background: "#0C0E13",
                borderRadius: "6px",
                border: "1px solid #1F232D",
              }}
            >
              <span style={{ display: "inline-flex", alignItems: "center", gap: "0.4rem", color: "#B0B8C9" }}>
                <span style={{ width: 8, height: 8, borderRadius: 2, background: it.color }} />
                {it.label}
              </span>
              <span className="mono" style={{ color: "#F5F6F8", fontWeight: 600 }}>
                {formatMoney(it.value, unit, inrPerUsd)}
              </span>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
};
