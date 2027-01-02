import React, { useCallback, useEffect, useState } from "react";
import { RefreshCw, Send, ShieldOff, XOctagon } from "lucide-react";
import { AdminApiClient } from "../lib/api";
import { isCardFullyQuarantined, parseStrictNumber } from "../lib/format";
import type {
  AdminLiveTaskDto,
  AdminPricingResponse,
  AdminProviderStatusDto,
  AdminWorkerCardSummaryDto,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";
import { PaginationBar } from "../components/PaginationBar";

const TASK_PAGE_SIZE = 25;

interface Props {
  api: AdminApiClient;
  initialStatusFilter?: string;
  onConfirm: (action: PendingConfirmAction) => void;
}

export const FleetProvidersView: React.FC<Props> = ({
  api,
  initialStatusFilter = "",
  onConfirm,
}) => {
  const [tasks, setTasks] = useState<AdminLiveTaskDto[]>([]);
  const [tasksOffset, setTasksOffset] = useState(0);
  const [tasksTotal, setTasksTotal] = useState(0);
  const [tasksHasMore, setTasksHasMore] = useState(false);
  const [workerCards, setWorkerCards] = useState<AdminWorkerCardSummaryDto[]>([]);
  const [providers, setProviders] = useState<AdminProviderStatusDto[]>([]);
  const [pricing, setPricing] = useState<AdminPricingResponse | null>(null);
  const [tenantFilter, setTenantFilter] = useState("");
  const [statusFilter, setStatusFilter] = useState(initialStatusFilter);
  const [cardTierFilter, setCardTierFilter] = useState("");
  const [steerMsg, setSteerMsg] = useState("Prioritize concise verified output.");
  const [gatewayCallNano, setGatewayCallNano] = useState("");
  const [durableStepNano, setDurableStepNano] = useState("");
  const [securityCheckNano, setSecurityCheckNano] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  useEffect(() => {
    if (initialStatusFilter !== undefined) {
      setStatusFilter(initialStatusFilter);
      setTasksOffset(0);
    }
  }, [initialStatusFilter]);

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const qs = new URLSearchParams({
        limit: String(TASK_PAGE_SIZE),
        offset: String(tasksOffset),
      });
      if (tenantFilter.trim()) qs.set("tenant_id", tenantFilter.trim());
      if (statusFilter) qs.set("status", statusFilter);
      const cardQs = new URLSearchParams({ limit: "60" });
      if (tenantFilter.trim()) cardQs.set("tenant_id", tenantFilter.trim());
      if (cardTierFilter) cardQs.set("trust_tier", cardTierFilter);

      const [tRes, wcRes, pRes, prRes] = await Promise.allSettled([
        api.get<{ tasks: AdminLiveTaskDto[]; total?: number; has_more?: boolean }>(
          `/api/admin/fleet/tasks?${qs.toString()}`,
        ),
        api.get<{ worker_cards: AdminWorkerCardSummaryDto[] }>(`/api/admin/worker-cards?${cardQs.toString()}`),
        api.get<{ providers: AdminProviderStatusDto[] }>("/api/admin/providers"),
        api.get<AdminPricingResponse>("/api/admin/pricing"),
      ]);

      const errors: string[] = [];
      if (tRes.status === "fulfilled") {
        setTasks(tRes.value.tasks);
        setTasksTotal(tRes.value.total ?? tRes.value.tasks.length);
        setTasksHasMore(Boolean(tRes.value.has_more));
      } else {
        errors.push(`tasks: ${tRes.reason instanceof Error ? tRes.reason.message : "failed"}`);
      }
      if (wcRes.status === "fulfilled") {
        setWorkerCards(wcRes.value.worker_cards ?? []);
      } else {
        errors.push(`worker-cards: ${wcRes.reason instanceof Error ? wcRes.reason.message : "failed"}`);
      }
      if (pRes.status === "fulfilled") {
        setProviders(pRes.value.providers);
      } else {
        errors.push(`providers: ${pRes.reason instanceof Error ? pRes.reason.message : "failed"}`);
      }
      if (prRes.status === "fulfilled") {
        setPricing(prRes.value);
        setGatewayCallNano(String(prRes.value.credit_schedule.gateway_call_nano_usd));
        setDurableStepNano(String(prRes.value.credit_schedule.durable_step_nano_usd));
        setSecurityCheckNano(String(prRes.value.credit_schedule.security_check_nano_usd));
      } else {
        errors.push(`pricing: ${prRes.reason instanceof Error ? prRes.reason.message : "failed"}`);
      }
      if (errors.length > 0) {
        setErr(errors.join(" | "));
      }
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load fleet/providers");
    } finally {
      setLoading(false);
    }
  }, [api, tenantFilter, statusFilter, cardTierFilter, tasksOffset]);

  useEffect(() => {
    void load();
  }, [load]);

  return (
    <div style={{ display: "grid", gap: 16, minWidth: 0 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10 }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18, fontWeight: 600 }}>
            Live Fleet Radar &amp; AI Gateway Ops
          </h2>
          <p style={{ margin: "2px 0 0", fontSize: 12, color: "var(--text-secondary)" }}>
            Cross-tenant task steering/cancellation, 24-provider circuit overrides, and live credit pricing.
          </p>
        </div>
        <button className="btn" onClick={() => void load()} disabled={loading}>
          <RefreshCw size={13} /> Refresh
        </button>
      </div>

      {err ? <div className="badge badge-danger">{err}</div> : null}

      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
          <strong style={{ fontSize: 14 }}>Cross-Tenant Live Swarm Radar</strong>
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap", minWidth: 0 }}>
            <input
              className="input"
              style={{ width: 160 }}
              placeholder="Filter tenant_id..."
              value={tenantFilter}
              onChange={(e) => {
                setTenantFilter(e.target.value);
                setTasksOffset(0);
              }}
            />
            <select
              className="select"
              style={{ width: 140 }}
              value={statusFilter}
              onChange={(e) => {
                setStatusFilter(e.target.value);
                setTasksOffset(0);
              }}
            >
              <option value="">All States</option>
              <option value="queued">queued</option>
              <option value="running">running</option>
              <option value="paused">paused</option>
              <option value="conflicted">conflicted</option>
              <option value="quarantined">quarantined</option>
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
          <PaginationBar
            offset={tasksOffset}
            limit={TASK_PAGE_SIZE}
            count={tasks.length}
            total={tasksTotal}
            hasMore={tasksHasMore}
            loading={loading}
            onChangeOffset={setTasksOffset}
          />
        </div>
      </div>

      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
          <strong style={{ fontSize: 14 }}>
            Scheduled &amp; Active Worker Cards — Cross-Tenant ({workerCards.length})
          </strong>
          <select
            className="select"
            aria-label="Filter worker cards by trust tier"
            style={{ width: 160 }}
            value={cardTierFilter}
            onChange={(e) => setCardTierFilter(e.target.value)}
          >
            <option value="">All Trust Tiers</option>
            <option value="scheduled">scheduled</option>
            <option value="assisted">assisted</option>
            <option value="manual">manual</option>
            <option value="quarantined">quarantined</option>
          </select>
        </div>
        <div style={{ overflowX: "auto" }}>
          <table className="table">
            <thead>
              <tr>
                <th>Tenant</th>
                <th>Card</th>
                <th>Digest</th>
                <th>Model Pin</th>
                <th>Status</th>
                <th>Highest Tier</th>
                <th>Control</th>
              </tr>
            </thead>
            <tbody>
              {workerCards.map((c) => (
                <tr key={c.card_id}>
                  <td className="mono">{c.tenant_id}</td>
                  <td>
                    <span style={{ fontWeight: 500 }}>{c.slug}</span>{" "}
                    <span className="mono" style={{ fontSize: 11, color: "var(--text-muted)" }}>
                      v{c.version_seq}
                    </span>
                  </td>
                  <td className="mono">{c.card_digest.slice(0, 12)}…</td>
                  <td className="mono" style={{ fontSize: 11 }}>{c.model_pin}</td>
                  <td>
                    <span className={`badge ${c.status === "active" ? "badge-ok" : "badge-danger"}`}>
                      {c.status}
                    </span>
                  </td>
                  <td>
                    <span
                      className={`badge mono ${
                        c.highest_trust_tier === "quarantined"
                          ? "badge-danger"
                          : c.highest_trust_tier === "scheduled"
                            ? "badge-warn"
                            : ""
                      }`}
                    >
                      {c.highest_trust_tier}
                    </span>
                  </td>
                  <td>
                    <button
                      className="btn btn-danger"
                      disabled={isCardFullyQuarantined(c.trust_tiers)}
                      onClick={() =>
                        onConfirm({
                          title: `Force-Quarantine Worker Card ${c.slug}`,
                          description: `Quarantines ALL trust tiers for tenant ${c.tenant_id} (${c.card_digest.slice(0, 16)}…) and resets its evidence window.`,
                          danger: true,
                          confirmPhrase: c.slug,
                          submitLabel: "Force-Quarantine",
                          onConfirm: async (reason) => {
                            await api.post(
                              `/api/admin/worker-cards/${encodeURIComponent(c.card_id)}/quarantine`,
                              {},
                              reason,
                            );
                            await load();
                          },
                        })
                      }
                    >
                      <ShieldOff size={12} /> Force-Quarantine
                    </button>
                  </td>
                </tr>
              ))}
              {workerCards.length === 0 ? (
                <tr>
                  <td colSpan={7} style={{ color: "var(--text-muted)", fontSize: 12 }}>
                    No worker cards match the current filter.
                  </td>
                </tr>
              ) : null}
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
              onClick={() => {
                const gRes = parseStrictNumber(gatewayCallNano, { min: 0, integer: true, label: "gateway_call_nano_usd" });
                if (!gRes.ok) { setErr(gRes.error); return; }
                const dRes = parseStrictNumber(durableStepNano, { min: 0, integer: true, label: "durable_step_nano_usd" });
                if (!dRes.ok) { setErr(dRes.error); return; }
                const sRes = parseStrictNumber(securityCheckNano, { min: 0, integer: true, label: "security_check_nano_usd" });
                if (!sRes.ok) { setErr(sRes.error); return; }
                setErr(null);
                onConfirm({
                  title: "Update Live Credit Pricing Schedule",
                  description: "Updates metered NanoUsd pricing immediately across orbitd.",
                  onConfirm: async (reason) => {
                    await api.put(
                      "/api/admin/pricing",
                      {
                        credit_schedule: {
                          gateway_call_nano_usd: gRes.value,
                          durable_step_nano_usd: dRes.value,
                          security_check_nano_usd: sRes.value,
                        },
                      },
                      reason,
                    );
                    await load();
                  },
                });
              }}
            >
              Save Live Pricing
            </button>
          </div>
        </div>
      ) : null}
    </div>
  );
};
