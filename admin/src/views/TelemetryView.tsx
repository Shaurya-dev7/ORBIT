import React, { useCallback, useEffect, useState } from "react";
import { AlertTriangle, RefreshCw, ShieldBan, Zap } from "lucide-react";
import { AdminApiClient } from "../lib/api";
import { parseStrictNumber } from "../lib/format";
import type {
  AdminErrorDetailResponse,
  AdminErrorsListResponse,
  AdminRateLimitEventsResponse,
  ErrorGroupDto,
  RateLimitEventDto,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";
import { PaginationBar } from "../components/PaginationBar";

interface Props {
  api: AdminApiClient;
  onConfirm: (action: PendingConfirmAction) => void;
  onInspectTenant: (tenantId: string) => void;
  breakGlassReadonly: boolean;
}

const PAGE_SIZE = 25;

export const TelemetryView: React.FC<Props> = ({
  api,
  onConfirm,
  onInspectTenant,
  breakGlassReadonly,
}) => {
  const [subTab, setSubTab] = useState<"errors" | "rate_limits">("errors");
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);

  // Error Explorer state
  const [errors, setErrors] = useState<ErrorGroupDto[]>([]);
  const [errorsTotal, setErrorsTotal] = useState(0);
  const [errorsHasMore, setErrorsHasMore] = useState(false);
  const [errOffset, setErrOffset] = useState(0);
  const [errStatus, setErrStatus] = useState("");
  const [errSource, setErrSource] = useState("");
  const [errTenant, setErrTenant] = useState("");
  const [errSearch, setErrSearch] = useState("");
  const [selectedDetail, setSelectedDetail] = useState<AdminErrorDetailResponse | null>(null);
  const [detailNotes, setDetailNotes] = useState("");

  // Rate-limit Radar state
  const [rlEvents, setRlEvents] = useState<RateLimitEventDto[]>([]);
  const [rlTotal, setRlTotal] = useState(0);
  const [rlHasMore, setRlHasMore] = useState(false);
  const [rlOffset, setRlOffset] = useState(0);
  const [rlKind, setRlKind] = useState("");
  const [rlTenant, setRlTenant] = useState("");
  const [rlIp, setRlIp] = useState("");

  // Quick surge boost modal state
  const [boostTenant, setBoostTenant] = useState<string | null>(null);
  const [boostRpm, setBoostRpm] = useState("600");
  const [boostBurst, setBoostBurst] = useState("120");
  const [boostTtl, setBoostTtl] = useState("24");

  const loadErrors = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const qs = new URLSearchParams({
        limit: String(PAGE_SIZE),
        offset: String(errOffset),
      });
      if (errStatus) qs.set("status", errStatus);
      if (errSource) qs.set("source", errSource);
      if (errTenant.trim()) qs.set("tenant_id", errTenant.trim());
      if (errSearch.trim()) qs.set("search", errSearch.trim());
      const res = await api.get<AdminErrorsListResponse>(`/api/admin/errors?${qs}`);
      setErrors(res.groups ?? []);
      setErrorsTotal(res.total ?? 0);
      setErrorsHasMore(Boolean(res.has_more));
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load errors");
    } finally {
      setLoading(false);
    }
  }, [api, errOffset, errStatus, errSource, errTenant, errSearch]);

  const loadRateLimits = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const qs = new URLSearchParams({
        limit: String(PAGE_SIZE),
        offset: String(rlOffset),
      });
      if (rlKind) qs.set("limit_kind", rlKind);
      if (rlTenant.trim()) qs.set("tenant_id", rlTenant.trim());
      if (rlIp.trim()) qs.set("client_ip", rlIp.trim());
      const res = await api.get<AdminRateLimitEventsResponse>(
        `/api/admin/rate-limits/events?${qs}`,
      );
      setRlEvents(res.events ?? []);
      setRlTotal(res.total ?? 0);
      setRlHasMore(Boolean(res.has_more));
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load rate-limit events");
    } finally {
      setLoading(false);
    }
  }, [api, rlOffset, rlKind, rlTenant, rlIp]);

  useEffect(() => {
    if (subTab === "errors") void loadErrors();
    else void loadRateLimits();
  }, [subTab, loadErrors, loadRateLimits]);

  const openErrorDetail = async (fp: string) => {
    setErr(null);
    try {
      const d = await api.get<AdminErrorDetailResponse>(
        `/api/admin/errors/${encodeURIComponent(fp)}`,
      );
      setSelectedDetail(d);
      setDetailNotes(d.group.admin_notes ?? "");
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load error samples");
    }
  };

  const updateErrorStatus = (fp: string, status: string) => {
    onConfirm({
      title: `Mark error as ${status}`,
      description: `Transition fingerprint ${fp.slice(0, 12)}… to "${status}".`,
      submitLabel: `Set ${status}`,
      onConfirm: async (reason) => {
        await api.patch(
          `/api/admin/errors/${encodeURIComponent(fp)}`,
          { status, admin_notes: detailNotes.trim() || undefined },
          reason,
        );
        setToast(`Updated error ${fp.slice(0, 12)}… → ${status}`);
        await loadErrors();
        await openErrorDetail(fp);
      },
    });
  };

  const resetBucket = (tenantId?: string | null, clientIp?: string | null) => {
    onConfirm({
      title: "Reset Rate-Limit Bucket Now",
      description: `Clear active rate-limit token buckets for ${tenantId ? `tenant ${tenantId}` : ""}${clientIp ? ` IP ${clientIp}` : "all tenants"}.`,
      submitLabel: "Reset Bucket",
      onConfirm: async (reason) => {
        await api.post(
          "/api/admin/rate-limits/reset",
          {
            tenant_id: tenantId || undefined,
            client_ip: clientIp || undefined,
          },
          reason,
        );
        setToast("Rate-limit bucket reset successfully.");
        await loadRateLimits();
      },
    });
  };

  const quickIpRule = (ip: string, action: "block" | "allow") => {
    onConfirm({
      title: `${action === "block" ? "Block" : "Allow"} IP ${ip}`,
      description: `Apply a 24-hour ${action} rule for ${ip}.`,
      submitLabel: action === "block" ? "Block IP" : "Allow IP",
      danger: action === "block",
      onConfirm: async (reason) => {
        await api.post(
          "/api/admin/ip-rules",
          { ip_or_cidr: ip, action, ttl_minutes: 1440 },
          reason,
        );
        setToast(`Added ${action} rule for ${ip}`);
      },
    });
  };

  const submitBoost = () => {
    if (!boostTenant) return;
    const rpm = parseStrictNumber(boostRpm, { min: 1, max: 100000, integer: true, label: "RPM limit" });
    if (!rpm.ok) return setErr(rpm.error);
    const burst = parseStrictNumber(boostBurst, { min: 1, max: 100000, integer: true, label: "Burst limit" });
    if (!burst.ok) return setErr(burst.error);
    const ttl = parseStrictNumber(boostTtl, { min: 1, max: 720, integer: true, label: "TTL hours" });
    if (!ttl.ok) return setErr(ttl.error);
    const tid = boostTenant;
    const expires = new Date(Date.now() + ttl.value * 3600 * 1000).toISOString();
    onConfirm({
      title: `Apply Surge Boost to ${tid}`,
      description: `Override RPM=${rpm.value}, Burst=${burst.value} until ${expires}.`,
      submitLabel: "Apply Boost",
      onConfirm: async (reason) => {
        await api.put(
          `/api/admin/tenants/${encodeURIComponent(tid)}/rate-limit-override`,
          {
            rpm_limit: rpm.value,
            burst_limit: burst.value,
            bypass_rate_limit: false,
            expires_at: expires,
          },
          reason,
        );
        setToast(`Applied surge boost for ${tid}`);
        setBoostTenant(null);
      },
    });
  };

  return (
    <div style={{ display: "grid", gap: 16 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10 }}>
        <div>
          <h1 style={{ margin: 0, fontSize: 19, fontWeight: 700 }}>Errors & Rate Limits</h1>
          <div style={{ fontSize: 12, color: "var(--text-muted)", marginTop: 2 }}>
            Fingerprinted crash groups, redacted stack samples, live 429 radar, instant bucket resets & surge boosts.
          </div>
        </div>
        <div style={{ display: "flex", gap: 8 }}>
          <button
            type="button"
            className={`btn ${subTab === "errors" ? "btn-primary" : ""}`}
            onClick={() => setSubTab("errors")}
          >
            <AlertTriangle size={14} /> Error Explorer ({errorsTotal})
          </button>
          <button
            type="button"
            className={`btn ${subTab === "rate_limits" ? "btn-primary" : ""}`}
            onClick={() => setSubTab("rate_limits")}
          >
            <Zap size={14} /> Rate-Limit Radar ({rlTotal})
          </button>
          <button
            type="button"
            className="btn"
            disabled={loading}
            onClick={() => (subTab === "errors" ? void loadErrors() : void loadRateLimits())}
          >
            <RefreshCw size={14} /> Refresh
          </button>
        </div>
      </div>

      {err ? <div className="banner banner-error">{err}</div> : null}
      {toast ? <div className="banner banner-ok">{toast}</div> : null}

      {subTab === "errors" ? (
        <div className="card" style={{ padding: 14, display: "grid", gap: 12 }}>
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
            <select
              className="input"
              style={{ width: 150 }}
              value={errStatus}
              onChange={(e) => {
                setErrOffset(0);
                setErrStatus(e.target.value);
              }}
            >
              <option value="">All Statuses</option>
              <option value="open">Open</option>
              <option value="regression">Regression</option>
              <option value="acknowledged">Acknowledged</option>
              <option value="resolved">Resolved</option>
              <option value="ignored">Ignored</option>
            </select>
            <select
              className="input"
              style={{ width: 140 }}
              value={errSource}
              onChange={(e) => {
                setErrOffset(0);
                setErrSource(e.target.value);
              }}
            >
              <option value="">All Sources</option>
              <option value="api">API</option>
              <option value="cloud_ui">Cloud UI</option>
              <option value="admin_ui">Admin UI</option>
              <option value="worker">Worker</option>
            </select>
            <input
              className="input"
              style={{ width: 160 }}
              placeholder="Filter tenant_id…"
              value={errTenant}
              onChange={(e) => {
                setErrOffset(0);
                setErrTenant(e.target.value);
              }}
            />
            <input
              className="input"
              style={{ flex: 1, minWidth: 160 }}
              placeholder="Search title or error code…"
              value={errSearch}
              onChange={(e) => {
                setErrOffset(0);
                setErrSearch(e.target.value);
              }}
            />
          </div>

          <div className="table-wrap">
            <table className="table">
              <thead>
                <tr>
                  <th>Status</th>
                  <th>Source</th>
                  <th>Code / Route</th>
                  <th>Title</th>
                  <th style={{ textAlign: "right" }}>Hits</th>
                  <th>Last Seen</th>
                </tr>
              </thead>
              <tbody>
                {errors.length === 0 ? (
                  <tr>
                    <td colSpan={6} style={{ color: "var(--text-muted)", textAlign: "center", padding: 20 }}>
                      No error groups match the current filter.
                    </td>
                  </tr>
                ) : (
                  errors.map((g) => (
                    <tr
                      key={g.fingerprint}
                      style={{ cursor: "pointer" }}
                      onClick={() => void openErrorDetail(g.fingerprint)}
                    >
                      <td>
                        <span
                          className={`badge ${
                            g.status === "regression"
                              ? "badge-danger"
                              : g.status === "resolved"
                                ? "badge-ok"
                                : "badge-warn"
                          }`}
                        >
                          {g.status}
                        </span>
                      </td>
                      <td className="mono">{g.source}</td>
                      <td className="mono" style={{ maxWidth: 220, overflowWrap: "anywhere" }}>
                        {g.error_code} {g.route ? `· ${g.route}` : ""}
                      </td>
                      <td style={{ maxWidth: 280, overflowWrap: "anywhere" }}>{g.title}</td>
                      <td className="mono" style={{ textAlign: "right" }}>{g.occurrence_count}</td>
                      <td className="mono" style={{ fontSize: 11 }}>{g.last_seen_at.slice(0, 19).replace("T", " ")}</td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
          <PaginationBar
            offset={errOffset}
            limit={PAGE_SIZE}
            count={errors.length}
            total={errorsTotal}
            hasMore={errorsHasMore}
            loading={loading}
            onChangeOffset={setErrOffset}
          />
        </div>
      ) : (
        <div className="card" style={{ padding: 14, display: "grid", gap: 12 }}>
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
            <select
              className="input"
              style={{ width: 170 }}
              value={rlKind}
              onChange={(e) => {
                setRlOffset(0);
                setRlKind(e.target.value);
              }}
            >
              <option value="">All Limit Kinds</option>
              <option value="http_rpm">HTTP RPM</option>
              <option value="auth_fail">Auth Fail</option>
              <option value="spend_cap">Spend Cap</option>
            </select>
            <input
              className="input"
              style={{ width: 160 }}
              placeholder="Filter tenant_id…"
              value={rlTenant}
              onChange={(e) => {
                setRlOffset(0);
                setRlTenant(e.target.value);
              }}
            />
            <input
              className="input"
              style={{ width: 150 }}
              placeholder="Filter client_ip…"
              value={rlIp}
              onChange={(e) => {
                setRlOffset(0);
                setRlIp(e.target.value);
              }}
            />
            <button
              type="button"
              className="btn"
              disabled={breakGlassReadonly}
              onClick={() => resetBucket(rlTenant.trim() || null, rlIp.trim() || null)}
            >
              Reset Matching Buckets
            </button>
          </div>
          <div className="table-wrap">
            <table className="table">
              <thead>
                <tr>
                  <th>Kind</th>
                  <th>Tenant</th>
                  <th>IP</th>
                  <th>Route</th>
                  <th>Status</th>
                  <th>Actions</th>
                </tr>
              </thead>
              <tbody>
                {rlEvents.length === 0 ? (
                  <tr>
                    <td colSpan={6} style={{ color: "var(--text-muted)", textAlign: "center", padding: 20 }}>
                      No rate-limit events recorded.
                    </td>
                  </tr>
                ) : (
                  rlEvents.map((ev) => (
                    <tr key={ev.event_id}>
                      <td><span className="badge badge-warn">{ev.limit_kind}</span></td>
                      <td className="mono">
                        {ev.tenant_id ? (
                          <button
                            type="button"
                            className="btn"
                            style={{ padding: "2px 6px", fontSize: 11 }}
                            onClick={() => onInspectTenant(ev.tenant_id!)}
                          >
                            {ev.tenant_id}
                          </button>
                        ) : "—"}
                      </td>
                      <td className="mono">{ev.client_ip ?? "—"}</td>
                      <td className="mono" style={{ fontSize: 11 }}>{ev.route ?? "—"}</td>
                      <td className="mono">{ev.http_status}</td>
                      <td>
                        <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
                          <button
                            type="button"
                            className="btn"
                            style={{ padding: "3px 7px", fontSize: 11 }}
                            disabled={breakGlassReadonly}
                            onClick={() => resetBucket(ev.tenant_id, ev.client_ip)}
                          >
                            Reset
                          </button>
                          {ev.tenant_id ? (
                            <button
                              type="button"
                              className="btn"
                              style={{ padding: "3px 7px", fontSize: 11 }}
                              disabled={breakGlassReadonly}
                              onClick={() => setBoostTenant(ev.tenant_id!)}
                            >
                              Boost
                            </button>
                          ) : null}
                          {ev.client_ip ? (
                            <button
                              type="button"
                              className="btn btn-danger"
                              style={{ padding: "3px 7px", fontSize: 11 }}
                              disabled={breakGlassReadonly}
                              onClick={() => quickIpRule(ev.client_ip!, "block")}
                            >
                              <ShieldBan size={11} /> Block IP
                            </button>
                          ) : null}
                        </div>
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
          <PaginationBar
            offset={rlOffset}
            limit={PAGE_SIZE}
            count={rlEvents.length}
            total={rlTotal}
            hasMore={rlHasMore}
            loading={loading}
            onChangeOffset={setRlOffset}
          />
        </div>
      )}

      {selectedDetail ? (
        <div className="drawer-backdrop" onClick={() => setSelectedDetail(null)}>
          <div className="drawer-panel" onClick={(e) => e.stopPropagation()}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 8 }}>
              <div style={{ minWidth: 0 }}>
                <div style={{ fontSize: 15, fontWeight: 700, overflowWrap: "anywhere" }}>
                  {selectedDetail.group.title}
                </div>
                <div className="mono" style={{ fontSize: 11, color: "var(--text-muted)", wordBreak: "break-all" }}>
                  {selectedDetail.group.fingerprint}
                </div>
              </div>
              <button type="button" className="btn" onClick={() => setSelectedDetail(null)}>Close</button>
            </div>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap", marginTop: 12 }}>
              {["open", "acknowledged", "resolved", "ignored"].map((s) => (
                <button
                  key={s}
                  type="button"
                  className={`btn ${selectedDetail.group.status === s ? "btn-primary" : ""}`}
                  disabled={breakGlassReadonly}
                  onClick={() => updateErrorStatus(selectedDetail.group.fingerprint, s)}
                >
                  {s}
                </button>
              ))}
            </div>
            <label style={{ display: "grid", gap: 4, marginTop: 12, fontSize: 12 }}>
              <span style={{ color: "var(--text-muted)" }}>Admin Notes</span>
              <textarea
                className="input"
                rows={3}
                value={detailNotes}
                onChange={(e) => setDetailNotes(e.target.value)}
              />
            </label>
            <div style={{ marginTop: 14, display: "grid", gap: 10 }}>
              <div style={{ fontSize: 12, fontWeight: 600 }}>
                Redacted Samples ({selectedDetail.samples.length})
              </div>
              {selectedDetail.samples.map((smp) => (
                <div key={smp.sample_id} className="card" style={{ padding: 10, fontSize: 11 }}>
                  <div className="mono" style={{ color: "var(--text-muted)" }}>
                    {smp.occurred_at} · tenant={smp.tenant_id ?? "—"} · req={smp.request_id ?? "—"}
                  </div>
                  <div style={{ marginTop: 4, overflowWrap: "anywhere" }}>{smp.message}</div>
                  {smp.redacted_stack ? (
                    <pre className="mono" style={{ marginTop: 6, whiteSpace: "pre-wrap", wordBreak: "break-word", fontSize: 10, color: "var(--text-muted)" }}>
                      {smp.redacted_stack}
                    </pre>
                  ) : null}
                </div>
              ))}
            </div>
          </div>
        </div>
      ) : null}

      {boostTenant ? (
        <div className="drawer-backdrop" onClick={() => setBoostTenant(null)}>
          <div className="card" style={{ width: "100%", maxWidth: 420, padding: 18, margin: "10vh auto" }} onClick={(e) => e.stopPropagation()}>
            <h3 style={{ margin: "0 0 10px 0", fontSize: 15 }}>Temporary Surge Boost — {boostTenant}</h3>
            <div style={{ display: "grid", gap: 10 }}>
              <label style={{ display: "grid", gap: 4, fontSize: 12 }}>
                <span>RPM Limit</span>
                <input className="input mono" value={boostRpm} onChange={(e) => setBoostRpm(e.target.value)} />
              </label>
              <label style={{ display: "grid", gap: 4, fontSize: 12 }}>
                <span>Burst Limit</span>
                <input className="input mono" value={boostBurst} onChange={(e) => setBoostBurst(e.target.value)} />
              </label>
              <label style={{ display: "grid", gap: 4, fontSize: 12 }}>
                <span>Duration (hours)</span>
                <input className="input mono" value={boostTtl} onChange={(e) => setBoostTtl(e.target.value)} />
              </label>
              <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
                <button type="button" className="btn" onClick={() => setBoostTenant(null)}>Cancel</button>
                <button type="button" className="btn btn-primary" disabled={breakGlassReadonly} onClick={submitBoost}>
                  Apply Surge Boost
                </button>
              </div>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
};
