import React, { useCallback, useEffect, useState } from "react";
import {
  Activity,
  ChevronDown,
  ChevronUp,
  Cpu,
  HardDrive,
  KeyRound,
  RefreshCw,
  ShieldAlert,
} from "lucide-react";
import {
  AdminApiClient,
  formatBytes,
  formatUptime,
  formatUsdCompact,
} from "../lib/api";
import { AnomalyRadarPanel } from "../components/AnomalyRadarPanel";
import type {
  AdminOverviewResponse,
  AdminSystemVitalsResponse,
  PlatformKillSwitchesDto,
  ReceiptKeyringResponse,
  SigningKeyRecordDto,
  ViewId,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";

interface Props {
  api: AdminApiClient;
  breakGlassActive?: boolean;
  onConfirm: (action: PendingConfirmAction) => void;
  onKillSwitchesChanged: (ks: PlatformKillSwitchesDto) => void;
  onVitalsLoaded?: (vitals: AdminSystemVitalsResponse) => void;
  onNavigate?: (view: ViewId, opts?: { fleetStatus?: string }) => void;
}

export const OverviewView: React.FC<Props> = ({
  api,
  breakGlassActive = false,
  onConfirm,
  onKillSwitchesChanged,
  onVitalsLoaded,
  onNavigate,
}) => {
  const [overview, setOverview] = useState<AdminOverviewResponse | null>(null);
  const [vitals, setVitals] = useState<AdminSystemVitalsResponse | null>(null);
  const [ks, setKs] = useState<PlatformKillSwitchesDto | null>(null);
  const [signerExpanded, setSignerExpanded] = useState(false);
  const [signerKeys, setSignerKeys] = useState<SigningKeyRecordDto[]>([]);
  const [signerKeysLoading, setSignerKeysLoading] = useState(false);
  const [signerKeysError, setSignerKeysError] = useState<string | null>(null);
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
      onVitalsLoaded?.(vt);
      setKs(switches);
      onKillSwitchesChanged(switches);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load overview");
    } finally {
      setLoading(false);
    }
  }, [api, onKillSwitchesChanged, onVitalsLoaded]);

  const loadSignerKeys = useCallback(async () => {
    setSignerKeysLoading(true);
    setSignerKeysError(null);
    try {
      const res = await api.get<ReceiptKeyringResponse>("/api/admin/signer/keys");
      setSignerKeys(res.keys ?? []);
    } catch (e) {
      setSignerKeys([]);
      setSignerKeysError(
        e instanceof Error ? e.message : "Unable to fetch receipt signer keys",
      );
    } finally {
      setSignerKeysLoading(false);
    }
  }, [api]);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    if (signerExpanded && vitals?.signer_status && vitals.signer_status !== "unconfigured") {
      void loadSignerKeys();
    }
  }, [signerExpanded, vitals?.signer_status, loadSignerKeys]);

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

  const handleRotateSignerKey = () => {
    onConfirm({
      title: "Rotate Receipt Signer Key (Ed25519)",
      description:
        "Generates a new active signing key inside the isolated orbit-signer boundary. Existing keys remain verifiable in the keyring until revoked.",
      danger: false,
      confirmPhrase: "ROTATE",
      submitLabel: "Rotate Signing Key",
      onConfirm: async (reason) => {
        await api.post("/api/admin/signer/keys/rotate", {}, reason);
        await Promise.all([load(), loadSignerKeys()]);
      },
    });
  };

  const handleRevokeSignerKey = (kid: string) => {
    onConfirm({
      title: `Revoke Signing Key ${kid}`,
      description:
        "Marks this receipt signing key as revoked. Receipts signed after revocation fail strict verification.",
      danger: true,
      confirmPhrase: kid,
      submitLabel: "Revoke Key",
      onConfirm: async (reason) => {
        await api.post(
          `/api/admin/signer/keys/${encodeURIComponent(kid)}/revoke`,
          { reason },
          reason,
        );
        await Promise.all([load(), loadSignerKeys()]);
      },
    });
  };

  const watchdogBadge =
    vitals?.oracle_watchdog_status === "healthy"
      ? "badge-ok"
      : vitals?.oracle_watchdog_status === "at_risk_idle"
        ? "badge-warn"
        : "badge-danger";

  const signerAttached =
    Boolean(vitals?.signer_status) && vitals?.signer_status !== "unconfigured";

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
        <button
          type="button"
          className="card card-kpi"
          onClick={() => onNavigate?.("tenants")}
        >
          <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Tenants</div>
          <div className="mono" style={{ fontSize: 22, fontWeight: 600, marginTop: 4 }}>
            {overview?.total_tenants ?? 0}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 4 }}>
            {overview?.active_tenants ?? 0} active · {overview?.suspended_tenants ?? 0} suspended
          </div>
        </button>

        <button
          type="button"
          className="card card-kpi"
          onClick={() => onNavigate?.("fleet")}
        >
          <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Tasks</div>
          <div className="mono" style={{ fontSize: 22, fontWeight: 600, marginTop: 4 }}>
            {overview?.active_tasks ?? 0}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 4 }}>
            {overview?.paused_tasks ?? 0} paused · {overview?.failed_tasks ?? 0} failed
          </div>
        </button>

        <button
          type="button"
          className="card card-kpi"
          onClick={() => onNavigate?.("billing")}
        >
          <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Prepaid Credit Float</div>
          <div className="mono" style={{ fontSize: 22, fontWeight: 600, marginTop: 4 }}>
            {formatUsdCompact(overview?.total_credit_float_nano_usd)}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 4 }}>
            +{formatUsdCompact(overview?.total_lifetime_credited_nano_usd)} / -
            {formatUsdCompact(overview?.total_lifetime_debited_nano_usd)}
          </div>
        </button>

        <button
          type="button"
          className="card card-kpi"
          onClick={() => onNavigate?.("tenants")}
        >
          <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Credentials &amp; Vault</div>
          <div className="mono" style={{ fontSize: 22, fontWeight: 600, marginTop: 4 }}>
            {overview?.total_active_api_keys ?? 0}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 4 }}>
            active API keys · {overview?.total_byok_keys ?? 0} BYOK keys
          </div>
        </button>
      </div>

      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(320px, 1fr))", gap: 14 }}>
        <div className="card" style={{ display: "grid", gap: 12 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <ShieldAlert size={16} color="var(--down)" />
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
              borderRadius: 10,
              border: "1px solid var(--border-hairline)",
              background: "var(--fill)",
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
              disabled={!ks || breakGlassActive}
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
              borderRadius: 10,
              border: "1px solid var(--border-hairline)",
              background: "var(--fill)",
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
              disabled={!ks || breakGlassActive}
            >
              {ks?.sandbox_execution_disabled ? "Re-enable" : "Kill Sandboxes"}
            </button>
          </div>
        </div>

        <div className="card" style={{ display: "grid", gap: 10 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <Cpu size={16} color="var(--accent)" />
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
              <button
                type="button"
                className="btn"
                style={{ padding: "3px 9px", fontSize: 11 }}
                aria-expanded={signerExpanded}
                onClick={() => setSignerExpanded((v) => !v)}
              >
                <KeyRound size={12} />
                Receipt Signer Keys (orbit-signer)
                {signerExpanded ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
              </button>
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

            {signerExpanded ? (
              <div
                style={{
                  padding: 10,
                  borderRadius: 10,
                  background: "var(--fill)",
                  border: "1px solid var(--border-hairline)",
                  display: "grid",
                  gap: 8,
                }}
              >
                {!signerAttached ? (
                  <div style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                    orbit-signer is not attached to this orbitd instance (503 SIGNER_UNCONFIGURED).
                    Attach an isolated signer socket to manage Ed25519 receipt keys.
                  </div>
                ) : (
                  <>
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                      <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                        Keyring ({signerKeys.length} keys)
                      </span>
                      <div style={{ display: "flex", gap: 6 }}>
                        <button
                          type="button"
                          className="btn"
                          style={{ padding: "3px 8px", fontSize: 11 }}
                          disabled={signerKeysLoading}
                          onClick={() => void loadSignerKeys()}
                        >
                          <RefreshCw size={11} />
                        </button>
                        <button
                          type="button"
                          className="btn btn-primary"
                          style={{ padding: "3px 9px", fontSize: 11 }}
                          disabled={breakGlassActive}
                          onClick={handleRotateSignerKey}
                        >
                          Rotate Key
                        </button>
                      </div>
                    </div>
                    {signerKeysError ? (
                      <div className="badge badge-danger">{signerKeysError}</div>
                    ) : null}
                    {signerKeys.map((k) => (
                      <div
                        key={k.kid}
                        style={{
                          display: "flex",
                          justifyContent: "space-between",
                          alignItems: "center",
                          gap: 8,
                          fontSize: 11.5,
                          padding: "5px 0",
                          borderTop: "1px solid var(--border-hairline)",
                        }}
                      >
                        <div>
                          <span className="mono">{k.kid}</span>{" "}
                          <span className={`badge ${k.status === "active" ? "badge-ok" : "badge-danger"}`}>
                            {k.status}
                          </span>{" "}
                          <span className="mono" style={{ fontSize: 10, color: "var(--text-muted)" }}>
                            {k.signer_trust_tier}
                          </span>
                        </div>
                        {k.status !== "revoked" && !breakGlassActive ? (
                          <button
                            type="button"
                            className="btn btn-danger"
                            style={{ padding: "3px 8px", fontSize: 11 }}
                            onClick={() => handleRevokeSignerKey(k.kid)}
                          >
                            Revoke
                          </button>
                        ) : null}
                      </div>
                    ))}
                  </>
                )}
              </div>
            ) : null}

            <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
              <button
                type="button"
                className={`badge mono ${
                  (vitals?.quarantined_tasks_count ?? 0) > 0 ? "badge-danger" : ""
                }`}
                style={{ cursor: "pointer" }}
                onClick={() => onNavigate?.("fleet", { fleetStatus: "quarantined" })}
              >
                quarantined tasks: {vitals ? vitals.quarantined_tasks_count ?? 0 : "—"}
              </button>
              <button
                type="button"
                className={`badge mono ${
                  (vitals?.conflicted_tasks_count ?? 0) > 0 ? "badge-warn" : ""
                }`}
                style={{ cursor: "pointer" }}
                onClick={() => onNavigate?.("fleet", { fleetStatus: "conflicted" })}
              >
                conflicted tasks: {vitals ? vitals.conflicted_tasks_count ?? 0 : "—"}
              </button>
              <button
                type="button"
                className="badge mono"
                style={{ cursor: "pointer" }}
                onClick={() => onNavigate?.("fleet")}
              >
                scheduled cards: {vitals ? vitals.scheduled_worker_cards_count ?? 0 : "—"}
              </button>
            </div>
          </div>
        </div>
      </div>

      <AnomalyRadarPanel api={api} />
    </div>
  );
};
