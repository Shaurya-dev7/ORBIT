import React, { useCallback, useEffect, useState } from "react";
import { Download, RefreshCw, Shield, ShieldCheck } from "lucide-react";
import { AdminApiClient } from "../lib/api";
import { buildAdminExportPath } from "../lib/format";
import { IpRulesPanel } from "../components/IpRulesPanel";
import type {
  AdminAuditEntryDto,
  AdminAuditVerifyResponse,
  AdminSecurityShieldResponse,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";
import { PaginationBar } from "../components/PaginationBar";

const AUDIT_PAGE_SIZE = 25;

interface Props {
  api: AdminApiClient;
  onConfirm?: (action: PendingConfirmAction) => void;
  onAuditVerified: (v: AdminAuditVerifyResponse) => void;
}

export const SecurityAuditView: React.FC<Props> = ({
  api,
  onConfirm,
  onAuditVerified,
}) => {
  const [shield, setShield] = useState<AdminSecurityShieldResponse | null>(null);
  const [auditEntries, setAuditEntries] = useState<AdminAuditEntryDto[]>([]);
  const [auditOffset, setAuditOffset] = useState(0);
  const [auditTotal, setAuditTotal] = useState(0);
  const [auditHasMore, setAuditHasMore] = useState(false);
  const [verify, setVerify] = useState<AdminAuditVerifyResponse | null>(null);
  const [expandedAudit, setExpandedAudit] = useState<string | null>(null);
  const [actionFilter, setActionFilter] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const audQs = new URLSearchParams({
        limit: String(AUDIT_PAGE_SIZE),
        offset: String(auditOffset),
      });
      if (actionFilter.trim()) audQs.set("action", actionFilter.trim());

      const [sh, aud, ver] = await Promise.all([
        api.get<AdminSecurityShieldResponse>("/api/admin/security/shield?limit=40"),
        api.get<{
          entries: AdminAuditEntryDto[];
          total?: number;
          has_more?: boolean;
        }>(`/api/admin/audit-log?${audQs.toString()}`),
        api.get<AdminAuditVerifyResponse>("/api/admin/audit-log/verify"),
      ]);
      setShield(sh);
      setAuditEntries(aud.entries);
      setAuditTotal(aud.total ?? aud.entries.length);
      setAuditHasMore(Boolean(aud.has_more));
      setVerify(ver);
      onAuditVerified(ver);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load security & audit");
    } finally {
      setLoading(false);
    }
  }, [api, actionFilter, auditOffset, onAuditVerified]);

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
            Security Shield &amp; Immutable Audit Log
          </h2>
          <p style={{ margin: "2px 0 0", fontSize: 12, color: "var(--text-secondary)" }}>
            Cross-tenant threat shield telemetry and SHA-256 hash-chained operator audit log.
            (Public site controls moved to Website &amp; Growth.)
          </p>
        </div>
        <button className="btn" onClick={() => void load()} disabled={loading}>
          <RefreshCw size={13} /> Refresh
        </button>
      </div>

      {err ? <div className="badge badge-danger">{err}</div> : null}

      <IpRulesPanel api={api} onConfirm={onConfirm} />

      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Shield size={15} color="var(--up)" />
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
            <ShieldCheck size={15} color="var(--up)" />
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
              onChange={(e) => {
                setActionFilter(e.target.value);
                setAuditOffset(0);
              }}
            />
            <button className="btn" onClick={() => void runChainVerify()}>
              Verify SHA-256 Chain
            </button>
            <button
              className="btn"
              onClick={() =>
                void api.downloadText(
                  buildAdminExportPath("audit_log", { limit: 1000 }),
                  "orbit-audit-log.csv",
                )
              }
            >
              <Download size={12} /> CSV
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
          <PaginationBar
            offset={auditOffset}
            limit={AUDIT_PAGE_SIZE}
            count={auditEntries.length}
            total={auditTotal}
            hasMore={auditHasMore}
            loading={loading}
            onChangeOffset={setAuditOffset}
          />
        </div>
      </div>
    </div>
  );
};
