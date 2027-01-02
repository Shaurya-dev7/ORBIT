import React, { useCallback, useEffect, useRef, useState } from "react";
import { Eye, KeyRound, Lock, RefreshCw, Search, ShieldOff } from "lucide-react";
import { AdminApiClient, formatUsd } from "../lib/api";
import { parseStrictNumber } from "../lib/format";
import type {
  AdminLiveTaskDto,
  AdminTenantDetailResponse,
  AdminTenantSummaryDto,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";

interface Props {
  api: AdminApiClient;
  initialTenantId?: string | null;
  onConfirm: (action: PendingConfirmAction) => void;
  onEnterBreakGlass: (tenantId: string) => void;
  breakGlassTenantId: string | null;
  breakGlassSecondsLeft: number;
  onExitBreakGlass: () => void;
}

export const TenantsView: React.FC<Props> = ({
  api,
  initialTenantId,
  onConfirm,
  onEnterBreakGlass,
  breakGlassTenantId,
  breakGlassSecondsLeft,
  onExitBreakGlass,
}) => {
  const [tenants, setTenants] = useState<AdminTenantSummaryDto[]>([]);
  const [search, setSearch] = useState("");
  const [statusFilter, setStatusFilter] = useState("");
  const [selectedId, setSelectedId] = useState<string | null>(initialTenantId ?? null);
  const [detail, setDetail] = useState<AdminTenantDetailResponse | null>(null);
  const [tenantTasks, setTenantTasks] = useState<AdminLiveTaskDto[]>([]);
  const [err, setErr] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const detailSeqRef = useRef(0);

  // Editors
  const [maxTasks, setMaxTasks] = useState("");
  const [maxAgents, setMaxAgents] = useState("");
  const [maxKeys, setMaxKeys] = useState("");
  const [piiMode, setPiiMode] = useState("redact");
  const [piiPreset, setPiiPreset] = useState("global_standard");
  const [dailyCapUsd, setDailyCapUsd] = useState("25");
  const [loopHealing, setLoopHealing] = useState(true);
  const [creditOp, setCreditOp] = useState<"add" | "deduct">("add");
  const [creditKind, setCreditKind] = useState("adjustment");
  const [creditUsd, setCreditUsd] = useState("10");
  const [creditRef, setCreditRef] = useState("");
  const [creditDesc, setCreditDesc] = useState("Admin adjustment");
  const [suspendOnKill, setSuspendOnKill] = useState(false);

  const loadList = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const qs = new URLSearchParams({ limit: "100" });
      if (statusFilter) qs.set("status", statusFilter);
      if (search.trim()) qs.set("search", search.trim());
      const res = await api.get<{ tenants: AdminTenantSummaryDto[] }>(
        `/api/admin/tenants?${qs.toString()}`,
      );
      setTenants(res.tenants);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load tenants");
    } finally {
      setLoading(false);
    }
  }, [api, search, statusFilter]);

  const loadDetail = useCallback(
    async (tid: string) => {
      const seq = ++detailSeqRef.current;
      setErr(null);
      try {
        const [d, fleet] = await Promise.all([
          api.get<AdminTenantDetailResponse>(
            `/api/admin/tenants/${encodeURIComponent(tid)}`,
          ),
          api.get<{ tasks: AdminLiveTaskDto[] }>(
            `/api/admin/fleet/tasks?tenant_id=${encodeURIComponent(tid)}&limit=25`,
          ),
        ]);
        if (detailSeqRef.current !== seq) return;
        setDetail(d);
        setTenantTasks(fleet.tasks);
        setMaxTasks(String(d.tenant.tenant.quota.max_concurrent_tasks));
        setMaxAgents(String(d.tenant.tenant.quota.max_agents));
        setMaxKeys(String(d.tenant.tenant.quota.max_api_keys));
        setPiiMode(d.guardrails.pii_mode ?? "off");
        setPiiPreset(d.guardrails.pii_preset ?? "default");
        setDailyCapUsd(String((d.guardrails.daily_spend_cap_nano_usd ?? 0) / 1_000_000_000));
        setLoopHealing(d.guardrails.enforce_loop_healing);
      } catch (e) {
        if (detailSeqRef.current !== seq) return;
        setErr(e instanceof Error ? e.message : "Failed to load tenant detail");
      }
    },
    [api],
  );

  useEffect(() => {
    void loadList();
  }, [loadList]);

  useEffect(() => {
    if (initialTenantId) setSelectedId(initialTenantId);
  }, [initialTenantId]);

  useEffect(() => {
    if (selectedId) {
      setDetail(null);
      setTenantTasks([]);
      void loadDetail(selectedId);
    }
  }, [selectedId, loadDetail]);

  const isBreakGlassActive =
    breakGlassTenantId !== null && breakGlassTenantId === selectedId;

  const formatCountdown = (s: number) => {
    const m = Math.floor(s / 60);
    const rem = s % 60;
    return `${String(m).padStart(2, "0")}:${String(rem).padStart(2, "0")}`;
  };

  return (
    <div style={{ display: "grid", gap: 16 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10 }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18, fontWeight: 600 }}>
            Tenants &amp; Break-Glass Inspector
          </h2>
          <p style={{ margin: "2px 0 0", fontSize: 12, color: "var(--text-secondary)" }}>
            Zero-Knowledge tenant governance, quotas, credits, and 15-minute read-only impersonation.
          </p>
        </div>
        <div style={{ display: "flex", gap: 8 }}>
          <div style={{ position: "relative", width: 220 }}>
            <Search
              size={13}
              style={{ position: "absolute", left: 9, top: 9, color: "var(--text-muted)" }}
            />
            <input
              className="input"
              style={{ paddingLeft: 28 }}
              placeholder="Search tenant ID or name..."
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
          </div>
          <select
            className="select"
            style={{ width: 130 }}
            value={statusFilter}
            onChange={(e) => setStatusFilter(e.target.value)}
          >
            <option value="">All Statuses</option>
            <option value="active">Active</option>
            <option value="suspended">Suspended</option>
          </select>
          <button className="btn" onClick={() => void loadList()} disabled={loading}>
            <RefreshCw size={13} />
          </button>
        </div>
      </div>

      {err ? <div className="badge badge-danger">{err}</div> : null}

      <div className="card" style={{ padding: 0, overflowX: "auto" }}>
        <table className="table">
          <thead>
            <tr>
              <th>Tenant ID</th>
              <th>Account / Workspace</th>
              <th>Status</th>
              <th>Balance</th>
              <th>Active Tasks</th>
              <th>API Keys</th>
              <th>BYOK</th>
              <th>Action</th>
            </tr>
          </thead>
          <tbody>
            {tenants.map((t) => (
              <tr key={t.tenant_id}>
                <td className="mono">{t.tenant_id}</td>
                <td>
                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                    <span className={`badge ${t.account_type === "organization" ? "badge-ok" : ""}`}>
                      {t.account_type ?? "legacy"}
                    </span>
                    <span>{t.organization_name || t.workspace_name || t.display_name}</span>
                    {t.consent_withdrawn ? (
                      <span className="badge badge-warn">Consent Withdrawn</span>
                    ) : null}
                    {t.deletion_requested_at ? (
                      <span className="badge badge-danger">Deletion Scheduled</span>
                    ) : null}
                  </div>
                </td>
                <td>
                  <span
                    className={`badge ${t.status === "active" ? "badge-ok" : "badge-danger"}`}
                  >
                    {t.status}
                  </span>
                </td>
                <td className="mono">{formatUsd(t.balance_nano_usd)}</td>
                <td className="mono">{t.active_tasks}</td>
                <td className="mono">{t.active_api_keys}</td>
                <td className="mono">{t.byok_provider_count}</td>
                <td>
                  <button
                    className="btn"
                    onClick={() => setSelectedId(t.tenant_id)}
                  >
                    Inspect
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>

      {detail ? (
        <div className="card" style={{ display: "grid", gap: 16 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
            <div>
              <h3 style={{ margin: 0, fontSize: 15, fontWeight: 600 }}>
                Tenant Detail:{" "}
                <span className="mono">{detail.tenant.tenant.tenant_id}</span>
              </h3>
              <span style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                {detail.tenant.tenant.display_name} · Balance{" "}
                <span className="mono">{formatUsd(detail.credits.balance_nano_usd)}</span>
              </span>
            </div>

            <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
              {isBreakGlassActive ? (
                <button className="btn btn-primary" onClick={onExitBreakGlass}>
                  Exit Read-Only ({formatCountdown(breakGlassSecondsLeft)})
                </button>
              ) : (
                <button
                  className="btn"
                  onClick={() => onEnterBreakGlass(detail.tenant.tenant.tenant_id)}
                >
                  <Eye size={13} /> View As Tenant (Read-Only, 15m)
                </button>
              )}

              {!isBreakGlassActive ? (
                <button
                  className={`btn ${
                    detail.tenant.tenant.status === "active" ? "btn-danger" : "btn-primary"
                  }`}
                  onClick={() => {
                    const tid = detail.tenant.tenant.tenant_id;
                    const suspend = detail.tenant.tenant.status === "active";
                    onConfirm({
                      title: suspend ? `Suspend Tenant ${tid}` : `Restore Tenant ${tid}`,
                      description: suspend
                        ? "Blocks all API and task execution for this tenant."
                        : "Restores active status for this tenant.",
                      danger: suspend,
                      confirmPhrase: suspend ? tid : undefined,
                      onConfirm: async (reason) => {
                        await api.post(
                          `/api/admin/tenants/${encodeURIComponent(tid)}/status`,
                          { status: suspend ? "suspended" : "active" },
                          reason,
                        );
                        await Promise.all([loadList(), loadDetail(tid)]);
                      },
                    });
                  }}
                >
                  {detail.tenant.tenant.status === "active" ? "Suspend Tenant" : "Restore Tenant"}
                </button>
              ) : null}
            </div>
          </div>

          {isBreakGlassActive ? (
            <div className="badge badge-warn" style={{ borderRadius: 8, padding: "8px 12px" }}>
              IMPERSONATING (READ-ONLY): {detail.tenant.tenant.tenant_id} —{" "}
              {formatCountdown(breakGlassSecondsLeft)} remaining. All write controls are hidden.
            </div>
          ) : null}

          <div className="card" style={{ background: "#0d1018" }}>
            <strong style={{ fontSize: 12 }}>Account, DPDP Consent &amp; Billing Profile</strong>
            {detail.profile ? (
              <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(180px, 1fr))", gap: 10, marginTop: 8, fontSize: 12 }}>
                <div>
                  <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Account Type</div>
                  <div className="mono">{detail.profile.account_type}</div>
                </div>
                <div>
                  <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Workspace / Org</div>
                  <div>{detail.profile.organization_name || detail.profile.workspace_name}</div>
                </div>
                <div>
                  <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Compliance Preset</div>
                  <div className="mono">{detail.profile.compliance_preset ?? "standard"}</div>
                </div>
                <div>
                  <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>DPDP Consent</div>
                  <div className="mono">
                    {detail.profile.consent
                      ? `${detail.profile.consent.consent_version} · ${detail.profile.consent.consented_at.slice(0, 10)}`
                      : "Not recorded"}
                  </div>
                  {detail.profile.consent?.notice_purposes?.length ? (
                    <div className="mono" style={{ fontSize: 10, color: "var(--text-muted)", marginTop: 2 }}>
                      {detail.profile.consent.notice_purposes.join(", ")}
                    </div>
                  ) : null}
                  {detail.profile.consent?.withdrawn_at ? (
                    <div className="mono" style={{ fontSize: 10, color: "#f59e0b", marginTop: 2 }}>
                      withdrawn_at: {detail.profile.consent.withdrawn_at}
                    </div>
                  ) : null}
                  {detail.profile.scheduled_purge_at ? (
                    <div className="mono" style={{ fontSize: 10, color: "#ef4444", marginTop: 2 }}>
                      scheduled_purge_at: {detail.profile.scheduled_purge_at}
                    </div>
                  ) : null}
                </div>
                <div>
                  <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Country / State</div>
                  <div className="mono">
                    {detail.profile.billing.country_code ?? "-"} / {detail.profile.billing.state_code ?? "-"}
                  </div>
                </div>
                <div>
                  <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Legal Entity</div>
                  <div>{detail.profile.billing.legal_entity_name ?? "-"}</div>
                </div>
                <div>
                  <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>Billing Email</div>
                  <div className="mono">{detail.profile.billing.billing_email ?? "-"}</div>
                </div>
                <div>
                  <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>GSTIN</div>
                  <div className="mono">{detail.profile.billing.gstin ?? "Unregistered / None"}</div>
                </div>
              </div>
            ) : (
              <div style={{ fontSize: 12, color: "var(--text-muted)", marginTop: 6 }}>
                Legacy tenant (onboarding not yet completed).
              </div>
            )}
          </div>

          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(260px, 1fr))", gap: 12 }}>
            <div className="card" style={{ background: "#0d1018" }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6, marginBottom: 8 }}>
                <Lock size={13} color="#10b981" />
                <strong style={{ fontSize: 12 }}>Zero-Knowledge BYOK Hints</strong>
              </div>
              {detail.byok_keys.length === 0 ? (
                <div style={{ fontSize: 12, color: "var(--text-muted)" }}>No BYOK keys configured</div>
              ) : (
                detail.byok_keys.map((k) => (
                  <div
                    key={k.provider}
                    style={{ display: "flex", justifyContent: "space-between", fontSize: 12, padding: "4px 0" }}
                  >
                    <span>{k.provider}</span>
                    <span className="mono">{k.key_hint}</span>
                  </div>
                ))
              )}
            </div>

            <div className="card" style={{ background: "#0d1018" }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6, marginBottom: 8 }}>
                <KeyRound size={13} color="#6366f1" />
                <strong style={{ fontSize: 12 }}>API Keys ({detail.api_keys.length})</strong>
              </div>
              {detail.api_keys.map((k) => (
                <div
                  key={k.key_id}
                  style={{
                    display: "flex",
                    justifyContent: "space-between",
                    alignItems: "center",
                    fontSize: 12,
                    padding: "4px 0",
                    gap: 8,
                  }}
                >
                  <div>
                    <span className="mono">{k.key_prefix}…</span>{" "}
                    <span style={{ color: "var(--text-secondary)" }}>({k.name})</span>
                  </div>
                  {k.revoked_at ? (
                    <span className="badge badge-danger">revoked</span>
                  ) : !isBreakGlassActive ? (
                    <button
                      className="btn btn-danger"
                      style={{ padding: "3px 8px", fontSize: 11 }}
                      onClick={() => {
                        const tid = detail.tenant.tenant.tenant_id;
                        onConfirm({
                          title: `Force-Revoke Key ${k.key_prefix}…`,
                          description: `Immediately revokes API key ${k.name} for ${tid}.`,
                          danger: true,
                          confirmPhrase: tid,
                          onConfirm: async (reason) => {
                            await api.post(
                              `/api/admin/tenants/${encodeURIComponent(tid)}/api-keys/${encodeURIComponent(k.key_id)}/revoke`,
                              {},
                              reason,
                            );
                            await loadDetail(tid);
                          },
                        });
                      }}
                    >
                      Revoke
                    </button>
                  ) : null}
                </div>
              ))}
            </div>
          </div>

          {!isBreakGlassActive ? (
            <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(260px, 1fr))", gap: 12 }}>
              <div className="card" style={{ background: "#0d1018", display: "grid", gap: 8 }}>
                <strong style={{ fontSize: 12 }}>Quotas</strong>
                <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 1fr", gap: 6 }}>
                  <input className="input mono" value={maxTasks} onChange={(e) => setMaxTasks(e.target.value)} placeholder="Tasks" />
                  <input className="input mono" value={maxAgents} onChange={(e) => setMaxAgents(e.target.value)} placeholder="Agents" />
                  <input className="input mono" value={maxKeys} onChange={(e) => setMaxKeys(e.target.value)} placeholder="Keys" />
                </div>
                <button
                  className="btn btn-primary"
                  onClick={() => {
                    const tid = detail.tenant.tenant.tenant_id;
                    const tRes = parseStrictNumber(maxTasks, { min: 1, integer: true, label: "Max concurrent tasks" });
                    if (!tRes.ok) { setErr(tRes.error); return; }
                    const aRes = parseStrictNumber(maxAgents, { min: 1, integer: true, label: "Max agents" });
                    if (!aRes.ok) { setErr(aRes.error); return; }
                    const kRes = parseStrictNumber(maxKeys, { min: 1, integer: true, label: "Max API keys" });
                    if (!kRes.ok) { setErr(kRes.error); return; }
                    setErr(null);
                    onConfirm({
                      title: `Update Quotas for ${tid}`,
                      description: "Applies new concurrency, agent, and API key limits.",
                      onConfirm: async (reason) => {
                        await api.put(
                          `/api/admin/tenants/${encodeURIComponent(tid)}/quotas`,
                          {
                            max_concurrent_tasks: tRes.value,
                            max_agents: aRes.value,
                            max_api_keys: kRes.value,
                          },
                          reason,
                        );
                        await loadDetail(tid);
                      },
                    });
                  }}
                >
                  Save Quotas
                </button>
              </div>

              <div className="card" style={{ background: "#0d1018", display: "grid", gap: 8 }}>
                <strong style={{ fontSize: 12 }}>Guardrails</strong>
                <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
                  <select className="select" value={piiMode} onChange={(e) => setPiiMode(e.target.value)}>
                    <option value="off">off</option>
                    <option value="audit">audit</option>
                    <option value="redact">redact</option>
                    <option value="block">block</option>
                  </select>
                  <select className="select" value={piiPreset} onChange={(e) => setPiiPreset(e.target.value)}>
                    <option value="global_standard">global_standard</option>
                    <option value="india_dpdp">india_dpdp</option>
                    <option value="us_hipaa">us_hipaa</option>
                    <option value="eu_gdpr">eu_gdpr</option>
                  </select>
                </div>
                <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
                  <input className="input mono" value={dailyCapUsd} onChange={(e) => setDailyCapUsd(e.target.value)} placeholder="Daily USD cap" />
                  <label style={{ fontSize: 11, display: "flex", alignItems: "center", gap: 4, whiteSpace: "nowrap" }}>
                    <input type="checkbox" checked={loopHealing} onChange={(e) => setLoopHealing(e.target.checked)} />
                    Loop Heal
                  </label>
                </div>
                <button
                  className="btn btn-primary"
                  onClick={() => {
                    const tid = detail.tenant.tenant.tenant_id;
                    const capRes = parseStrictNumber(dailyCapUsd, { min: 0, label: "Daily USD cap" });
                    if (!capRes.ok) { setErr(capRes.error); return; }
                    setErr(null);
                    onConfirm({
                      title: `Update Guardrails for ${tid}`,
                      description: "Updates PII mode, preset, daily spend cap, and loop healing.",
                      onConfirm: async (reason) => {
                        await api.put(
                          `/api/admin/tenants/${encodeURIComponent(tid)}/guardrails`,
                          {
                            pii_mode: piiMode,
                            pii_preset: piiPreset,
                            daily_spend_cap_nano_usd: Math.round(capRes.value * 1_000_000_000),
                            enforce_loop_healing: loopHealing,
                          },
                          reason,
                        );
                        await loadDetail(tid);
                      },
                    });
                  }}
                >
                  Save Guardrails
                </button>
              </div>

              <div
                className="card"
                style={{
                  background: creditOp === "deduct" ? "rgba(239, 68, 68, 0.06)" : "#0d1018",
                  borderColor: creditOp === "deduct" ? "rgba(239, 68, 68, 0.45)" : undefined,
                  display: "grid",
                  gap: 8,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <strong style={{ fontSize: 12 }}>Manual Credit Adjust / Grant</strong>
                  {creditOp === "deduct" ? (
                    <button
                      type="button"
                      className="btn"
                      style={{ fontSize: 11, padding: "2px 8px", borderColor: "rgba(239, 68, 68, 0.5)", color: "#fca5a5" }}
                      onClick={() => {
                        const balUsd = Math.max(0, detail.credits.balance_nano_usd) / 1_000_000_000;
                        setCreditUsd(balUsd === 0 ? "0" : balUsd.toFixed(6).replace(/\.?0+$/, ""));
                        setCreditDesc("Zero out balance");
                      }}
                    >
                      Zero Out Balance
                    </button>
                  ) : null}
                </div>
                <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
                  <button
                    type="button"
                    className={`btn ${creditOp === "add" ? "btn-primary" : ""}`}
                    style={{ fontSize: 12 }}
                    onClick={() => setCreditOp("add")}
                  >
                    + Add Credits
                  </button>
                  <button
                    type="button"
                    className="btn"
                    style={{
                      fontSize: 12,
                      background: creditOp === "deduct" ? "#b91c1c" : undefined,
                      borderColor: creditOp === "deduct" ? "#ef4444" : undefined,
                      color: creditOp === "deduct" ? "#ffffff" : "#fca5a5",
                    }}
                    onClick={() => {
                      setCreditOp("deduct");
                      setCreditKind("adjustment");
                    }}
                  >
                    - Deduct / Remove Credits
                  </button>
                </div>
                <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
                  <select
                    className="select"
                    value={creditOp === "deduct" ? "adjustment" : creditKind}
                    disabled={creditOp === "deduct"}
                    onChange={(e) => setCreditKind(e.target.value)}
                  >
                    <option value="starter_grant">starter_grant</option>
                    <option value="top_up">top_up</option>
                    <option value="refund">refund</option>
                    <option value="adjustment">adjustment</option>
                  </select>
                  <input
                    className="input mono"
                    value={creditUsd}
                    onChange={(e) => setCreditUsd(e.target.value)}
                    placeholder={creditOp === "deduct" ? "Deduct USD (e.g. 6)" : "Add USD (e.g. 10)"}
                  />
                </div>
                <input
                  className="input mono"
                  value={creditRef}
                  onChange={(e) => setCreditRef(e.target.value)}
                  placeholder="external_ref (e.g. grant_ticket_42)"
                />
                <input
                  className="input"
                  value={creditDesc}
                  onChange={(e) => setCreditDesc(e.target.value)}
                  placeholder="Description"
                />
                <button
                  className="btn btn-primary"
                  style={
                    creditOp === "deduct"
                      ? { background: "#dc2626", borderColor: "#ef4444", color: "#ffffff" }
                      : undefined
                  }
                  disabled={!parseStrictNumber(creditUsd, { min: 0.000001 }).ok}
                  onClick={() => {
                    const tid = detail.tenant.tenant.tenant_id;
                    const amtRes = parseStrictNumber(creditUsd, { min: 0.000001, label: "Credit amount (USD)" });
                    if (!amtRes.ok) { setErr(amtRes.error); return; }
                    setErr(null);
                    const absNano = Math.round(Math.abs(amtRes.value) * 1_000_000_000);
                    const signedNano = creditOp === "deduct" ? -absNano : absNano;
                    const effectiveKind = creditOp === "deduct" ? "adjustment" : creditKind;
                    const verb = creditOp === "deduct" ? "Deduct" : "Credit";
                    onConfirm({
                      title: `${verb} Credits for ${tid}`,
                      description: `${verb} ${amtRes.value} USD (${signedNano} NanoUsd) as ${effectiveKind}.`,
                      onConfirm: async (reason) => {
                        await api.post(
                          `/api/admin/tenants/${encodeURIComponent(tid)}/credits/adjust`,
                          {
                            amount_nano_usd: signedNano,
                            kind: effectiveKind,
                            external_ref: creditRef.trim() || `admin_${Date.now()}`,
                            description: creditDesc,
                            enforce_credits: true,
                          },
                          reason,
                        );
                        await Promise.all([loadList(), loadDetail(tid)]);
                      },
                    });
                  }}
                >
                  {creditOp === "deduct" ? "Deduct Credits" : "Apply Credit Adjustment"}
                </button>
              </div>
            </div>
          ) : null}

          {!isBreakGlassActive ? (
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", paddingTop: 4 }}>
              <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 6 }}>
                <input
                  type="checkbox"
                  checked={suspendOnKill}
                  onChange={(e) => setSuspendOnKill(e.target.checked)}
                />
                Also suspend tenant after Kill-All
              </label>
              <button
                className="btn btn-danger"
                onClick={() => {
                  const tid = detail.tenant.tenant.tenant_id;
                  onConfirm({
                    title: `Kill All Active Tasks for ${tid}`,
                    description: "Cancels all active tasks and releases held leases for this tenant.",
                    danger: true,
                    confirmPhrase: tid,
                    submitLabel: "Execute Kill-All",
                    onConfirm: async (reason) => {
                      await api.post(
                        `/api/admin/tenants/${encodeURIComponent(tid)}/kill-all`,
                        { suspend_tenant: suspendOnKill },
                        reason,
                      );
                      await Promise.all([loadList(), loadDetail(tid)]);
                    },
                  });
                }}
              >
                <ShieldOff size={13} /> Tenant Kill-All
              </button>
            </div>
          ) : null}

          <div>
            <strong style={{ fontSize: 12 }}>Recent Ledger &amp; Live Tasks</strong>
            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 12, marginTop: 8 }}>
              <div style={{ fontSize: 12 }}>
                {detail.credits.ledger.slice(0, 6).map((l) => (
                  <div key={l.entry_id} style={{ display: "flex", justifyContent: "space-between", padding: "3px 0" }}>
                    <span>{l.kind} · {l.description}</span>
                    <span className="mono">{formatUsd(l.amount_nano_usd)}</span>
                  </div>
                ))}
              </div>
              <div style={{ fontSize: 12 }}>
                {tenantTasks.slice(0, 6).map((t) => (
                  <div key={t.task_id} style={{ display: "flex", justifyContent: "space-between", padding: "3px 0" }}>
                    <span className="mono">{t.task_id.slice(0, 12)}…</span>
                    <span className="badge">{t.status}</span>
                  </div>
                ))}
              </div>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
};
