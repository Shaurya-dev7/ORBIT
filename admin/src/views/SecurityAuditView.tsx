import React, { useCallback, useEffect, useState } from "react";
import { Megaphone, RefreshCw, Shield, ShieldCheck } from "lucide-react";
import { AdminApiClient } from "../lib/api";
import type {
  AdminAuditEntryDto,
  AdminAuditVerifyResponse,
  AdminSecurityShieldResponse,
  PlatformSettingsDto,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";

interface Props {
  api: AdminApiClient;
  onConfirm: (action: PendingConfirmAction) => void;
  onAuditVerified: (v: AdminAuditVerifyResponse) => void;
}

export const SecurityAuditView: React.FC<Props> = ({
  api,
  onConfirm,
  onAuditVerified,
}) => {
  const [settings, setSettings] = useState<PlatformSettingsDto | null>(null);
  const [shield, setShield] = useState<AdminSecurityShieldResponse | null>(null);
  const [auditEntries, setAuditEntries] = useState<AdminAuditEntryDto[]>([]);
  const [verify, setVerify] = useState<AdminAuditVerifyResponse | null>(null);
  const [expandedAudit, setExpandedAudit] = useState<string | null>(null);

  const [signupMode, setSignupMode] = useState("open");
  const [bannerEnabled, setBannerEnabled] = useState(false);
  const [bannerLevel, setBannerLevel] = useState("info");
  const [bannerMessage, setBannerMessage] = useState("");
  const [bannerCtaLabel, setBannerCtaLabel] = useState("");
  const [bannerCtaUrl, setBannerCtaUrl] = useState("");
  const [actionFilter, setActionFilter] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const audQs = new URLSearchParams({ limit: "60" });
      if (actionFilter.trim()) audQs.set("action", actionFilter.trim());

      const [s, sh, aud, ver] = await Promise.all([
        api.get<PlatformSettingsDto>("/api/admin/platform-settings"),
        api.get<AdminSecurityShieldResponse>("/api/admin/security/shield?limit=40"),
        api.get<{ entries: AdminAuditEntryDto[] }>(`/api/admin/audit-log?${audQs.toString()}`),
        api.get<AdminAuditVerifyResponse>("/api/admin/audit-log/verify"),
      ]);
      setSettings(s);
      setShield(sh);
      setAuditEntries(aud.entries);
      setVerify(ver);
      onAuditVerified(ver);

      setSignupMode(s.signup_mode);
      setBannerEnabled(Boolean(s.announcement_banner?.enabled));
      setBannerLevel(s.announcement_banner?.level ?? "info");
      setBannerMessage(s.announcement_banner?.message ?? "");
      setBannerCtaLabel(s.announcement_banner?.cta_label ?? "");
      setBannerCtaUrl(s.announcement_banner?.cta_url ?? "");
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load security & audit");
    } finally {
      setLoading(false);
    }
  }, [api, actionFilter, onAuditVerified]);

  useEffect(() => {
    void load();
  }, [load]);

  const runChainVerify = async () => {
    try {
      const v = await api.get<AdminAuditVerifyResponse>("/api/admin/audit-log/verify");
      setVerify(v);
      onAuditVerified(v);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Audit chain verification failed");
    }
  };

  return (
    <div style={{ display: "grid", gap: 16 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18, fontWeight: 600 }}>
            Security Shield, Website Controls &amp; Audit Log
          </h2>
          <p style={{ margin: "2px 0 0", fontSize: 12, color: "var(--text-secondary)" }}>
            Public signup gate, announcement banner, cross-tenant threat feed, and SHA-256 audit verification.
          </p>
        </div>
        <button className="btn" onClick={() => void load()} disabled={loading}>
          <RefreshCw size={13} /> Refresh
        </button>
      </div>

      {err ? <div className="badge badge-danger">{err}</div> : null}

      {settings ? (
        <div className="card" style={{ display: "grid", gap: 10 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Megaphone size={15} color="#f59e0b" />
            <strong style={{ fontSize: 14 }}>Public Website Controls (`site/` &amp; `cloud/`)</strong>
          </div>

          <div style={{ display: "grid", gridTemplateColumns: "180px 140px 1fr", gap: 8 }}>
            <select className="select" value={signupMode} onChange={(e) => setSignupMode(e.target.value)}>
              <option value="open">signup: open</option>
              <option value="waitlist">signup: waitlist</option>
              <option value="invite_only">signup: invite_only</option>
            </select>
            <select className="select" value={bannerLevel} onChange={(e) => setBannerLevel(e.target.value)}>
              <option value="info">banner: info</option>
              <option value="warning">banner: warning</option>
              <option value="promo">banner: promo</option>
            </select>
            <input
              className="input"
              value={bannerMessage}
              onChange={(e) => setBannerMessage(e.target.value)}
              placeholder="Announcement banner message (<= 240 chars)"
            />
          </div>

          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr auto", gap: 8, alignItems: "center" }}>
            <input className="input" value={bannerCtaLabel} onChange={(e) => setBannerCtaLabel(e.target.value)} placeholder="Optional CTA label" />
            <input className="input" value={bannerCtaUrl} onChange={(e) => setBannerCtaUrl(e.target.value)} placeholder="Optional CTA URL" />
            <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 6 }}>
              <input type="checkbox" checked={bannerEnabled} onChange={(e) => setBannerEnabled(e.target.checked)} />
              Banner Live
            </label>
          </div>

          {bannerEnabled && bannerMessage.trim() ? (
            <div className={`badge ${bannerLevel === "warning" ? "badge-warn" : "badge-ok"}`} style={{ borderRadius: 6, padding: "7px 10px" }}>
              Preview: {bannerMessage} {bannerCtaLabel ? `[${bannerCtaLabel}]` : ""}
            </div>
          ) : null}

          <div>
            <button
              className="btn btn-primary"
              onClick={() =>
                onConfirm({
                  title: "Update Public Website Controls",
                  description: `Sets signup_mode=${signupMode} and banner=${bannerEnabled ? "enabled" : "disabled"}.`,
                  onConfirm: async (reason) => {
                    await api.put(
                      "/api/admin/platform-settings",
                      {
                        signup_mode: signupMode,
                        announcement_banner: bannerMessage.trim()
                          ? {
                              enabled: bannerEnabled,
                              level: bannerLevel,
                              message: bannerMessage.trim(),
                              cta_label: bannerCtaLabel.trim() || undefined,
                              cta_url: bannerCtaUrl.trim() || undefined,
                            }
                          : undefined,
                        clear_announcement_banner: !bannerMessage.trim(),
                      },
                      reason,
                    );
                    await load();
                  },
                })
              }
            >
              Publish Website Controls
            </button>
          </div>
        </div>
      ) : null}

      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Shield size={15} color="#10b981" />
          <strong style={{ fontSize: 14 }}>Cross-Tenant Security Shield Feed</strong>
        </div>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          {(shield?.totals_by_kind ?? []).map((k) => (
            <span key={k.event_kind} className="badge">
              {k.event_kind}: <span className="mono">{k.count}</span>
            </span>
          ))}
        </div>
        <div style={{ overflowX: "auto" }}>
          <table className="table">
            <thead>
              <tr>
                <th>Seq</th>
                <th>Tenant</th>
                <th>Kind</th>
                <th>Task</th>
                <th>Timestamp</th>
              </tr>
            </thead>
            <tbody>
              {(shield?.events ?? []).slice(0, 20).map((ev) => (
                <tr key={ev.seq_id}>
                  <td className="mono">{ev.seq_id}</td>
                  <td className="mono">{ev.tenant_id}</td>
                  <td><span className="badge badge-warn">{ev.event_kind}</span></td>
                  <td className="mono">{ev.task_id ?? "-"}</td>
                  <td className="mono">{ev.ts}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>

      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <ShieldCheck size={15} color="#10b981" />
            <strong style={{ fontSize: 14 }}>Immutable Hash-Chained Admin Audit Log</strong>
            {verify ? (
              <span className={`badge ${verify.verified ? "badge-ok" : "badge-danger"}`}>
                {verify.verified ? `Chain Verified (${verify.total_entries})` : `BROKEN at seq ${verify.first_broken_seq_id}`}
              </span>
            ) : null}
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <input
              className="input"
              style={{ width: 170 }}
              placeholder="Filter action..."
              value={actionFilter}
              onChange={(e) => setActionFilter(e.target.value)}
            />
            <button className="btn" onClick={() => void runChainVerify()}>
              Verify SHA-256 Chain
            </button>
          </div>
        </div>

        <div style={{ overflowX: "auto" }}>
          <table className="table">
            <thead>
              <tr>
                <th>Seq</th>
                <th>Actor</th>
                <th>Action</th>
                <th>Tenant</th>
                <th>Reason</th>
                <th>Diff</th>
              </tr>
            </thead>
            <tbody>
              {auditEntries.map((a) => (
                <React.Fragment key={a.entry_id}>
                  <tr>
                    <td className="mono">{a.seq_id}</td>
                    <td className="mono">{a.actor}</td>
                    <td className="mono">{a.action}</td>
                    <td className="mono">{a.target_tenant_id ?? "-"}</td>
                    <td>{a.reason}</td>
                    <td>
                      <button
                        className="btn"
                        style={{ padding: "3px 8px", fontSize: 11 }}
                        onClick={() =>
                          setExpandedAudit(expandedAudit === a.entry_id ? null : a.entry_id)
                        }
                      >
                        JSON
                      </button>
                    </td>
                  </tr>
                  {expandedAudit === a.entry_id ? (
                    <tr>
                      <td colSpan={6}>
                        <pre className="mono" style={{ margin: 0, fontSize: 11, color: "var(--text-secondary)", overflowX: "auto" }}>
                          {JSON.stringify(
                            {
                              entry_hash: a.entry_hash,
                              prev_hash: a.prev_hash,
                              before: a.before_json,
                              after: a.after_json,
                            },
                            null,
                            2,
                          )}
                        </pre>
                      </td>
                    </tr>
                  ) : null}
                </React.Fragment>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
};
