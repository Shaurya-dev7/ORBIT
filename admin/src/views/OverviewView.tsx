import React, { useCallback, useEffect, useState } from "react";
import { Activity, Cpu, HardDrive, RefreshCw, ShieldAlert } from "lucide-react";
import {
  AdminApiClient,
  formatBytes,
  formatUptime,
  formatUsdCompact,
} from "../lib/api";
import type {
  AdminOverviewResponse,
  AdminSystemVitalsResponse,
  PlatformKillSwitchesDto,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";

interface Props {
  api: AdminApiClient;
  onConfirm: (action: PendingConfirmAction) => void;
  onKillSwitchesChanged: (ks: PlatformKillSwitchesDto) => void;
}

export const OverviewView: React.FC<Props> = ({
  api,
  onConfirm,
  onKillSwitchesChanged,
}) => {
  const [overview, setOverview] = useState<AdminOverviewResponse | null>(null);
  const [vitals, setVitals] = useState<AdminSystemVitalsResponse | null>(null);
  const [ks, setKs] = useState<PlatformKillSwitchesDto | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const [ov, vt, switches] = await Promise.all([
        api.get<AdminOverviewResponse>("/api/admin/overview"),
        api.get<AdminSystemVitalsResponse>("/api/admin/system/vitals"),
        api.get<PlatformKillSwitchesDto>("/api/admin/kill-switches"),
      ]);
      setOverview(ov);
      setVitals(vt);
      setKs(switches);
      onKillSwitchesChanged(switches);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load overview");
    } finally {
      setLoading(false);
    }
  }, [api, onKillSwitchesChanged]);

  useEffect(() => {
    void load();
  }, [load]);

  const toggleDrain = () => {
    if (!ks) return;
    const enable = !ks.global_drain_mode;
    onConfirm({
      title: enable ? "Enable Global Drain Mode" : "Disable Global Drain Mode",
      description: enable
        ? "Immediately returns 503 PLATFORM_DRAIN_MODE on all new task, DAG, and plan submissions across every tenant."
        : "Resumes normal task, DAG, and plan admissions across the platform.",
      danger: enable,
      confirmPhrase: enable ? "DRAIN" : undefined,
      submitLabel: enable ? "Activate Drain Mode" : "Restore Admissions",
      onConfirm: async (reason) => {
        const updated = await api.put<PlatformKillSwitchesDto>(
          "/api/admin/kill-switches",
          enable
            ? { global_drain_mode: true, drain_reason: reason }
            : { global_drain_mode: false, clear_drain_reason: true },
          reason,
        );
        setKs(updated);
        onKillSwitchesChanged(updated);
      },
    });
  };

  const toggleSandbox = () => {
    if (!ks) return;
    const disable = !ks.sandbox_execution_disabled;
    onConfirm({
      title: disable
        ? "Activate Global Sandbox Kill Switch"
        : "Re-enable Wasm/OCI Sandbox Execution",
      description: disable
        ? "Blocks all Wasm/OCI tool executions with 503 SANDBOX_KILL_SWITCH_ACTIVE."
        : "Restores sandboxed tool execution.",
      danger: disable,
      confirmPhrase: disable ? "KILL-SANDBOX" : undefined,
      submitLabel: disable ? "Disable Sandboxes" : "Enable Sandboxes",
      onConfirm: async (reason) => {
        const updated = await api.put<PlatformKillSwitchesDto>(
          "/api/admin/kill-switches",
          disable
            ? { sandbox_execution_disabled: true, sandbox_disable_reason: reason }
            : { sandbox_execution_disabled: false, clear_sandbox_disable_reason: true },
          reason,
        );
        setKs(updated);
        onKillSwitchesChanged(updated);
      },
    });
  };

  const watchdogBadge =
    vitals?.oracle_watchdog_status === "healthy"
      ? "badge-ok"
      : vitals?.oracle_watchdog_status === "at_risk_idle"
        ? "badge-warn"
        : "badge-danger";

  return (
    <div style={{ display: "grid", gap: 16 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18, fontWeight: 600 }}>
            Overview &amp; Oracle VPS Vitals
          </h2>
          <p style={{ margin: "2px 0 0", fontSize: 12, color: "var(--text-secondary)" }}>
            Real-time platform metrics, emergency circuit breakers, and host watchdog status.
          </p>
        </div>
        <button className="btn" onClick={() => void load()} disabled={loading}>
          <RefreshCw size={13} /> Refresh
        </button>
      </div>

      {err ? <div className="badge badge-danger">{err}</div> : null}

      <div
        style={{
          display: "grid",
          gridTemplateColumns: "repeat(auto-fit, minmax(190px, 1fr))",
          gap: 12,
        }}
      >
        <div className="card">
          <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Tenants</div>
          <div className="mono" style={{ fontSize: 22, fontWeight: 600, marginTop: 4 }}>
            {overview?.total_tenants ?? 0}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 4 }}>
            {overview?.active_tenants ?? 0} active · {overview?.suspended_tenants ?? 0} suspended
          </div>
        </div>

        <div className="card">
          <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Tasks</div>
          <div className="mono" style={{ fontSize: 22, fontWeight: 600, marginTop: 4 }}>
            {overview?.active_tasks ?? 0}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 4 }}>
            {overview?.paused_tasks ?? 0} paused · {overview?.failed_tasks ?? 0} failed
          </div>
        </div>

        <div className="card">
          <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Prepaid Credit Float</div>
          <div className="mono" style={{ fontSize: 22, fontWeight: 600, marginTop: 4 }}>
            {formatUsdCompact(overview?.total_credit_float_nano_usd)}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 4 }}>
            +{formatUsdCompact(overview?.total_lifetime_credited_nano_usd)} / -
            {formatUsdCompact(overview?.total_lifetime_debited_nano_usd)}
          </div>
        </div>

        <div className="card">
          <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Credentials &amp; Vault</div>
          <div className="mono" style={{ fontSize: 22, fontWeight: 600, marginTop: 4 }}>
            {overview?.total_active_api_keys ?? 0}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 4 }}>
            active API keys · {overview?.total_byok_keys ?? 0} BYOK keys
          </div>
        </div>
      </div>

      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(320px, 1fr))", gap: 14 }}>
        <div className="card" style={{ display: "grid", gap: 12 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <ShieldAlert size={16} color="#f43f5e" />
            <h3 style={{ margin: 0, fontSize: 14, fontWeight: 600 }}>
              Emergency Platform Kill Switches
            </h3>
          </div>

          <div
            style={{
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              padding: "10px 12px",
              borderRadius: 8,
              border: "1px solid var(--border-hairline)",
              background: "#0d1018",
            }}
          >
            <div>
              <div style={{ fontSize: 13, fontWeight: 500 }}>Global Drain Mode</div>
              <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                {ks?.global_drain_mode
                  ? `Active: ${ks.drain_reason ?? "Draining"}`
                  : "Normal admissions (503 disabled)"}
              </div>
            </div>
            <button
              className={`btn ${ks?.global_drain_mode ? "btn-primary" : "btn-danger"}`}
              onClick={toggleDrain}
              disabled={!ks}
            >
              {ks?.global_drain_mode ? "Disable Drain" : "Enable Drain"}
            </button>
          </div>

          <div
            style={{
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              padding: "10px 12px",
              borderRadius: 8,
              border: "1px solid var(--border-hairline)",
              background: "#0d1018",
            }}
          >
            <div>
              <div style={{ fontSize: 13, fontWeight: 500 }}>Global Sandbox Kill Switch</div>
              <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                {ks?.sandbox_execution_disabled
                  ? `Disabled: ${ks.sandbox_disable_reason ?? "Blocked"}`
                  : "Wasm/OCI sandboxes operational"}
              </div>
            </div>
            <button
              className={`btn ${ks?.sandbox_execution_disabled ? "btn-primary" : "btn-danger"}`}
              onClick={toggleSandbox}
              disabled={!ks}
            >
              {ks?.sandbox_execution_disabled ? "Re-enable" : "Kill Sandboxes"}
            </button>
          </div>
        </div>

        <div className="card" style={{ display: "grid", gap: 10 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <Cpu size={16} color="#6366f1" />
              <h3 style={{ margin: 0, fontSize: 14, fontWeight: 600 }}>
                Oracle Always Free VPS Vitals
              </h3>
            </div>
            <span className={`badge ${watchdogBadge}`}>
              <Activity size={11} />
              {vitals?.oracle_watchdog_status ?? "loading"}
            </span>
          </div>

          {vitals?.oracle_watchdog_status === "at_risk_idle" ? (
            <div className="badge badge-warn" style={{ borderRadius: 6, padding: "6px 10px" }}>
              Oracle 7-day idle reclaim warning: CPU &amp; RAM both below 20%.
            </div>
          ) : null}

          <div
            style={{
              display: "grid",
              gridTemplateColumns: "1fr 1fr",
              gap: 10,
              fontSize: 12,
            }}
          >
            <div>
              <div style={{ color: "var(--text-secondary)", fontSize: 11 }}>CPU Usage</div>
              <div className="mono" style={{ fontSize: 15, fontWeight: 600 }}>
                {vitals ? `${vitals.cpu_usage_pct.toFixed(1)}%` : "-"} ({vitals?.cpu_cores ?? 0} cores)
              </div>
            </div>
            <div>
              <div style={{ color: "var(--text-secondary)", fontSize: 11 }}>Memory</div>
              <div className="mono" style={{ fontSize: 15, fontWeight: 600 }}>
                {vitals ? `${vitals.memory_usage_pct.toFixed(1)}%` : "-"}
              </div>
              <div className="mono" style={{ fontSize: 11, color: "var(--text-muted)" }}>
                {vitals ? `${formatBytes(vitals.memory_used_bytes)} / ${formatBytes(vitals.memory_total_bytes)}` : "-"}
              </div>
            </div>
            <div>
              <div style={{ color: "var(--text-secondary)", fontSize: 11 }}>
                <HardDrive size={11} style={{ verticalAlign: "middle", marginRight: 4 }} />
                Disk
              </div>
              <div className="mono" style={{ fontSize: 15, fontWeight: 600 }}>
                {vitals ? `${vitals.disk_usage_pct.toFixed(1)}%` : "-"}
              </div>
              <div className="mono" style={{ fontSize: 11, color: "var(--text-muted)" }}>
                {vitals ? `${formatBytes(vitals.disk_used_bytes)} / ${formatBytes(vitals.disk_total_bytes)}` : "-"}
              </div>
            </div>
            <div>
              <div style={{ color: "var(--text-secondary)", fontSize: 11 }}>Runtime</div>
              <div className="mono" style={{ fontSize: 12 }}>
                {vitals ? `${vitals.os_name}/${vitals.arch}` : "-"}
              </div>
              <div className="mono" style={{ fontSize: 11, color: "var(--text-muted)" }}>
                up {vitals ? formatUptime(vitals.process_uptime_secs) : "-"} · {vitals?.storage_backend ?? "-"} · {vitals?.active_workers ?? 0} workers · v{vitals?.orbitd_version ?? "-"}
              </div>
            </div>
          </div>

          <div
            style={{
              borderTop: "1px solid var(--border-hairline)",
              paddingTop: 10,
              display: "grid",
              gap: 8,
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 6 }}>
              <span style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                Receipt Signer (orbit-signer)
              </span>
              <span
                className={`badge mono ${
                  vitals?.signer_status === "healthy"
                    ? "badge-ok"
                    : vitals?.signer_status === "local_dev" ||
                        vitals?.signer_status === "unconfigured"
                      ? "badge-warn"
                      : vitals?.signer_status
                        ? "badge-danger"
                        : ""
                }`}
              >
                {vitals?.signer_status ?? "loading"}
                {vitals?.signer_trust_tier ? ` · ${vitals.signer_trust_tier}` : ""}
                {vitals?.signer_active_kid ? ` · ${vitals.signer_active_kid}` : ""}
              </span>
            </div>
            <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
              <span
                className={`badge mono ${
                  (vitals?.quarantined_tasks_count ?? 0) > 0 ? "badge-danger" : ""
                }`}
              >
                quarantined tasks: {vitals ? vitals.quarantined_tasks_count ?? 0 : "—"}
              </span>
              <span
                className={`badge mono ${
                  (vitals?.conflicted_tasks_count ?? 0) > 0 ? "badge-warn" : ""
                }`}
              >
                conflicted tasks: {vitals ? vitals.conflicted_tasks_count ?? 0 : "—"}
              </span>
              <span className="badge mono">
                scheduled cards: {vitals ? vitals.scheduled_worker_cards_count ?? 0 : "—"}
              </span>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
};
