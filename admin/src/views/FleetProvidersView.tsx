import React, { useCallback, useEffect, useState } from "react";
import { RefreshCw, Send, XOctagon } from "lucide-react";
import { AdminApiClient } from "../lib/api";
import type {
  AdminLiveTaskDto,
  AdminPricingResponse,
  AdminProviderStatusDto,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";

interface Props {
  api: AdminApiClient;
  onConfirm: (action: PendingConfirmAction) => void;
}

export const FleetProvidersView: React.FC<Props> = ({ api, onConfirm }) => {
  const [tasks, setTasks] = useState<AdminLiveTaskDto[]>([]);
  const [providers, setProviders] = useState<AdminProviderStatusDto[]>([]);
  const [pricing, setPricing] = useState<AdminPricingResponse | null>(null);
  const [tenantFilter, setTenantFilter] = useState("");
  const [statusFilter, setStatusFilter] = useState("");
  const [steerMsg, setSteerMsg] = useState("Prioritize concise verified output.");
  const [gatewayCallNano, setGatewayCallNano] = useState("");
  const [durableStepNano, setDurableStepNano] = useState("");
  const [securityCheckNano, setSecurityCheckNano] = useState("");
  const [err, setErr] = useState<string | null>(null);

  const load = useCallback(async () => {
    setErr(null);
    try {
      const qs = new URLSearchParams({ limit: "60" });
      if (tenantFilter.trim()) qs.set("tenant_id", tenantFilter.trim());
      if (statusFilter) qs.set("status", statusFilter);

      const [tResp, pResp, prResp] = await Promise.all([
        api.get<{ tasks: AdminLiveTaskDto[] }>(`/api/admin/fleet/tasks?${qs.toString()}`),
        api.get<{ providers: AdminProviderStatusDto[] }>("/api/admin/providers"),
        api.get<AdminPricingResponse>("/api/admin/pricing"),
      ]);
      setTasks(tResp.tasks);
      setProviders(pResp.providers);
      setPricing(prResp);
      setGatewayCallNano(String(prResp.credit_schedule.gateway_call_nano_usd));
      setDurableStepNano(String(prResp.credit_schedule.durable_step_nano_usd));
      setSecurityCheckNano(String(prResp.credit_schedule.security_check_nano_usd));
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load fleet/providers");
    }
  }, [api, tenantFilter, statusFilter]);

  useEffect(() => {
    void load();
  }, [load]);

  return (
    <div style={{ display: "grid", gap: 16 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18, fontWeight: 600 }}>
            Live Fleet Radar &amp; AI Gateway Ops
          </h2>
          <p style={{ margin: "2px 0 0", fontSize: 12, color: "var(--text-secondary)" }}>
            Cross-tenant task steering/cancellation, 24-provider circuit overrides, and live credit pricing.
          </p>
        </div>
        <button className="btn" onClick={() => void load()}>
          <RefreshCw size={13} /> Refresh
        </button>
      </div>

      {err ? <div className="badge badge-danger">{err}</div> : null}

      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
          <strong style={{ fontSize: 14 }}>Cross-Tenant Live Swarm Radar</strong>
          <div style={{ display: "flex", gap: 8 }}>
            <input
              className="input"
              style={{ width: 160 }}
              placeholder="Filter tenant_id..."
              value={tenantFilter}
              onChange={(e) => setTenantFilter(e.target.value)}
            />
            <select
              className="select"
              style={{ width: 140 }}
              value={statusFilter}
              onChange={(e) => setStatusFilter(e.target.value)}
            >
              <option value="">All States</option>
              <option value="queued">queued</option>
              <option value="running">running</option>
              <option value="paused">paused</option>
              <option value="failed">failed</option>
              <option value="completed">completed</option>
            </select>
            <input
              className="input"
              style={{ width: 240 }}
              value={steerMsg}
              onChange={(e) => setSteerMsg(e.target.value)}
              placeholder="Steer <system-reminder> message"
            />
          </div>
        </div>

        <div style={{ overflowX: "auto" }}>
          <table className="table">
            <thead>
              <tr>
                <th>Task ID</th>
                <th>Tenant</th>
                <th>Status</th>
                <th>Epoch</th>
                <th>Error</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {tasks.map((t) => (
                <tr key={t.task_id}>
                  <td className="mono">{t.task_id.slice(0, 14)}…</td>
                  <td className="mono">{t.tenant_id}</td>
                  <td>
                    <span className="badge">{t.status}</span>
                  </td>
                  <td className="mono">{t.attempt_epoch}</td>
                  <td className="mono">{t.error_code ?? "-"}</td>
                  <td style={{ display: "flex", gap: 6 }}>
                    <button
                      className="btn"
                      onClick={() =>
                        onConfirm({
                          title: `Steer Task ${t.task_id.slice(0, 12)}…`,
                          description: `Injects steering directive into ${t.tenant_id}'s task: "${steerMsg}"`,
                          onConfirm: async (reason) => {
                            await api.post(
                              `/api/admin/tasks/${encodeURIComponent(t.task_id)}/steer`,
                              { message: steerMsg, persistent: false },
                              reason,
                            );
                            await load();
                          },
                        })
                      }
                    >
                      <Send size={12} /> Steer
                    </button>
                    <button
                      className="btn btn-danger"
                      onClick={() =>
                        onConfirm({
                          title: `Force-Cancel Task ${t.task_id.slice(0, 12)}…`,
                          description: `Cancels task ${t.task_id} for tenant ${t.tenant_id}.`,
                          danger: true,
                          onConfirm: async (reason) => {
                            await api.post(
                              `/api/admin/tasks/${encodeURIComponent(t.task_id)}/cancel`,
                              {},
                              reason,
                            );
                            await load();
                          },
                        })
                      }
                    >
                      <XOctagon size={12} /> Cancel
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      <div className="card" style={{ display: "grid", gap: 10 }}>
        <strong style={{ fontSize: 14 }}>24-Provider Circuit Board ({providers.length})</strong>
        <div style={{ overflowX: "auto" }}>
          <table className="table">
            <thead>
              <tr>
                <th>Provider</th>
                <th>Protocol</th>
                <th>Circuit</th>
                <th>Manual Override</th>
                <th>EWMA</th>
                <th>Errors</th>
                <th>Control</th>
              </tr>
            </thead>
            <tbody>
              {providers.map((p) => (
                <tr key={p.provider_id}>
                  <td>
                    <div style={{ fontWeight: 500 }}>{p.display_name}</div>
                    <div className="mono" style={{ fontSize: 11, color: "var(--text-muted)" }}>
                      {p.provider_id}
                    </div>
                  </td>
                  <td className="mono">{p.protocol}</td>
                  <td>
                    <span
                      className={`badge ${
                        p.circuit_state === "closed"
                          ? "badge-ok"
                          : p.circuit_state === "half_open"
                            ? "badge-warn"
                            : "badge-danger"
                      }`}
                    >
                      {p.circuit_state}
                    </span>
                  </td>
                  <td className="mono">{p.manual_override_mode}</td>
                  <td className="mono">{p.ewma_latency_ms.toFixed(0)}ms</td>
                  <td className="mono">{(p.error_rate * 100).toFixed(1)}%</td>
                  <td style={{ display: "flex", gap: 6 }}>
                    {(["auto", "force_open", "force_closed"] as const).map((mode) => (
                      <button
                        key={mode}
                        className={`btn ${p.manual_override_mode === mode ? "btn-primary" : ""}`}
                        style={{ padding: "4px 8px", fontSize: 11 }}
                        onClick={() =>
                          onConfirm({
                            title: `Set ${p.provider_id} circuit → ${mode}`,
                            description: `Applies manual circuit override (${mode}) for ${p.display_name}.`,
                            danger: mode === "force_open",
                            onConfirm: async (reason) => {
                              await api.put(
                                `/api/admin/providers/${encodeURIComponent(p.provider_id)}/circuit`,
                                { mode, reason },
                                reason,
                              );
                              await load();
                            },
                          })
                        }
                      >
                        {mode}
                      </button>
                    ))}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      {pricing ? (
        <div className="card" style={{ display: "grid", gap: 10 }}>
          <strong style={{ fontSize: 14 }}>Live Credit Metering Schedule (NanoUsd)</strong>
          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(200px, 1fr))", gap: 10 }}>
            <div>
              <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                gateway_call_nano_usd
              </label>
              <input
                className="input mono"
                value={gatewayCallNano}
                onChange={(e) => setGatewayCallNano(e.target.value)}
              />
            </div>
            <div>
              <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                durable_step_nano_usd
              </label>
              <input
                className="input mono"
                value={durableStepNano}
                onChange={(e) => setDurableStepNano(e.target.value)}
              />
            </div>
            <div>
              <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                security_check_nano_usd
              </label>
              <input
                className="input mono"
                value={securityCheckNano}
                onChange={(e) => setSecurityCheckNano(e.target.value)}
              />
            </div>
          </div>
          <div>
            <button
              className="btn btn-primary"
              onClick={() =>
                onConfirm({
                  title: "Update Live Credit Pricing Schedule",
                  description: "Updates metered NanoUsd pricing immediately across orbitd.",
                  onConfirm: async (reason) => {
                    const gNano = Number(gatewayCallNano);
                    const dNano = Number(durableStepNano);
                    const sNano = Number(securityCheckNano);
                    if (
                      !Number.isFinite(gNano) || gNano < 0 ||
                      !Number.isFinite(dNano) || dNano < 0 ||
                      !Number.isFinite(sNano) || sNano < 0
                    ) {
                      throw new Error("Pricing values must be valid non-negative integers.");
                    }
                    await api.put(
                      "/api/admin/pricing",
                      {
                        credit_schedule: {
                          gateway_call_nano_usd: Math.round(gNano),
                          durable_step_nano_usd: Math.round(dNano),
                          security_check_nano_usd: Math.round(sNano),
                        },
                      },
                      reason,
                    );
                    await load();
                  },
                })
              }
            >
              Save Live Pricing
            </button>
          </div>
        </div>
      ) : null}
    </div>
  );
};
