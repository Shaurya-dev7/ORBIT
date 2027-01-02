import React, { useCallback, useEffect, useState } from "react";
import { Flame, RefreshCw } from "lucide-react";
import { AdminApiClient, formatUsdCompact } from "../lib/api";
import type { AdminAnomaliesResponse } from "../lib/types";

interface Props {
  api: AdminApiClient;
  onInspectTenant?: (tenantId: string) => void;
}

export const AnomalyRadarPanel: React.FC<Props> = ({ api, onInspectTenant }) => {
  const [windowHours, setWindowHours] = useState<1 | 24 | 168>(24);
  const [data, setData] = useState<AdminAnomaliesResponse | null>(null);
  const [loading, setLoading] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const r = await api.get<AdminAnomaliesResponse>(
        `/api/admin/anomalies?window_hours=${windowHours}`,
      );
      setData(r);
    } catch {
      // Non-fatal secondary radar card
    } finally {
      setLoading(false);
    }
  }, [api, windowHours]);

  useEffect(() => {
    void load();
  }, [load]);

  return (
    <div className="card" style={{ display: "grid", gap: 12 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Flame size={15} color="var(--warn)" />
          <strong style={{ fontSize: 14 }}>Runaway Burn &amp; Anomaly Radar</strong>
        </div>
        <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
          {([1, 24, 168] as const).map((h) => (
            <button
              key={h}
              type="button"
              className={`btn ${windowHours === h ? "btn-primary" : ""}`}
              style={{ padding: "3px 8px", fontSize: 11 }}
              onClick={() => setWindowHours(h)}
            >
              {h === 168 ? "7d" : `${h}h`}
            </button>
          ))}
          <button
            type="button"
            className="btn"
            style={{ padding: "3px 8px", fontSize: 11 }}
            disabled={loading}
            onClick={() => void load()}
          >
            <RefreshCw size={11} />
          </button>
        </div>
      </div>

      <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
        <span className="badge badge-warn">Stuck: {data?.stuck_tasks_count ?? 0}</span>
        <span className="badge badge-warn">Conflicted: {data?.conflicted_tasks_count ?? 0}</span>
        <span className="badge badge-danger">Quarantined: {data?.quarantined_tasks_count ?? 0}</span>
        <span className="badge badge-danger">
          Regressions: {data?.open_regression_errors_count ?? 0}
        </span>
      </div>

      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))", gap: 10, fontSize: 12 }}>
        <div style={{ border: "1px solid var(--border-hairline)", borderRadius: 8, padding: 10 }}>
          <div style={{ fontWeight: 600, marginBottom: 6, color: "var(--text-secondary)" }}>
            Top Spending Tenants
          </div>
          {(data?.top_spending_tenants ?? []).length === 0 ? (
            <div style={{ color: "var(--text-muted)" }}>No spend spikes in window.</div>
          ) : (
            (data?.top_spending_tenants ?? []).slice(0, 5).map((t) => (
              <div key={t.tenant_id} style={{ display: "flex", justifyContent: "space-between", gap: 6, padding: "2px 0" }}>
                <button
                  type="button"
                  className="btn"
                  style={{ padding: "1px 5px", fontSize: 11 }}
                  onClick={() => onInspectTenant?.(t.tenant_id)}
                >
                  {t.tenant_id}
                </button>
                <span className="mono">{formatUsdCompact(t.value)}</span>
              </div>
            ))
          )}
        </div>
        <div style={{ border: "1px solid var(--border-hairline)", borderRadius: 8, padding: 10 }}>
          <div style={{ fontWeight: 600, marginBottom: 6, color: "var(--text-secondary)" }}>
            Top Erroring Tenants
          </div>
          {(data?.top_erroring_tenants ?? []).length === 0 ? (
            <div style={{ color: "var(--text-muted)" }}>Zero erroring tenants.</div>
          ) : (
            (data?.top_erroring_tenants ?? []).slice(0, 5).map((t) => (
              <div key={t.tenant_id} style={{ display: "flex", justifyContent: "space-between", gap: 6, padding: "2px 0" }}>
                <span className="mono">{t.tenant_id}</span>
                <span className="mono">{t.value}</span>
              </div>
            ))
          )}
        </div>
        <div style={{ border: "1px solid var(--border-hairline)", borderRadius: 8, padding: 10 }}>
          <div style={{ fontWeight: 600, marginBottom: 6, color: "var(--text-secondary)" }}>
            Top Rate-Limited Tenants
          </div>
          {(data?.top_rate_limited_tenants ?? []).length === 0 ? (
            <div style={{ color: "var(--text-muted)" }}>Zero 429 events.</div>
          ) : (
            (data?.top_rate_limited_tenants ?? []).slice(0, 5).map((t) => (
              <div key={t.tenant_id} style={{ display: "flex", justifyContent: "space-between", gap: 6, padding: "2px 0" }}>
                <span className="mono">{t.tenant_id}</span>
                <span className="mono">{t.value}</span>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  );
};
