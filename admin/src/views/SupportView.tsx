import React, { useCallback, useEffect, useState } from "react";
import { Download, RefreshCw } from "lucide-react";
import { AdminApiClient } from "../lib/api";
import { buildAdminExportPath, parseStrictNumber } from "../lib/format";
import type { SupportTicketDto, SupportTicketsListResponse } from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";
import { PaginationBar } from "../components/PaginationBar";

interface Props {
  api: AdminApiClient;
  onConfirm: (action: PendingConfirmAction) => void;
  onInspectTenant: (tenantId: string) => void;
  breakGlassReadonly: boolean;
}

const PAGE_SIZE = 25;

export const SupportView: React.FC<Props> = ({
  api,
  onConfirm,
  onInspectTenant,
  breakGlassReadonly,
}) => {
  const [tickets, setTickets] = useState<SupportTicketDto[]>([]);
  const [total, setTotal] = useState(0);
  const [hasMore, setHasMore] = useState(false);
  const [offset, setOffset] = useState(0);
  const [statusFilter, setStatusFilter] = useState("");
  const [categoryFilter, setCategoryFilter] = useState("");
  const [severityFilter, setSeverityFilter] = useState("");
  const [tenantFilter, setTenantFilter] = useState("");
  const [search, setSearch] = useState("");
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);

  const [active, setActive] = useState<SupportTicketDto | null>(null);
  const [nextStatus, setNextStatus] = useState("open");
  const [nextSeverity, setNextSeverity] = useState("normal");
  const [adminNotes, setAdminNotes] = useState("");
  const [resolutionNote, setResolutionNote] = useState("");
  const [goodwillUsd, setGoodwillUsd] = useState("");

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const qs = new URLSearchParams({ limit: String(PAGE_SIZE), offset: String(offset) });
      if (statusFilter) qs.set("status", statusFilter);
      if (categoryFilter) qs.set("category", categoryFilter);
      if (severityFilter) qs.set("severity", severityFilter);
      if (tenantFilter.trim()) qs.set("tenant_id", tenantFilter.trim());
      if (search.trim()) qs.set("search", search.trim());
      const res = await api.get<SupportTicketsListResponse>(`/api/admin/support-tickets?${qs}`);
      setTickets(res.tickets ?? []);
      setTotal(res.total ?? 0);
      setHasMore(Boolean(res.has_more));
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load support tickets");
    } finally {
      setLoading(false);
    }
  }, [api, offset, statusFilter, categoryFilter, severityFilter, tenantFilter, search]);

  useEffect(() => {
    void load();
  }, [load]);

  const openTicket = (t: SupportTicketDto) => {
    setActive(t);
    setNextStatus(t.status);
    setNextSeverity(t.severity);
    setAdminNotes(t.admin_notes ?? "");
    setResolutionNote(t.resolution_note ?? "");
    setGoodwillUsd("");
  };

  const saveTicket = () => {
    if (!active) return;
    let goodwillNano: number | undefined;
    if (goodwillUsd.trim()) {
      const parsed = parseStrictNumber(goodwillUsd, {
        min: 0.01,
        max: 500,
        label: "Goodwill credit (USD)",
      });
      if (!parsed.ok) return setErr(parsed.error);
      goodwillNano = Math.round(parsed.value * 1_000_000_000);
    }
    const tid = active.ticket_id;
    onConfirm({
      title: `Update ticket ${tid}`,
      description: `Set status="${nextStatus}", severity="${nextSeverity}"${goodwillNano ? ` and issue $${goodwillUsd} goodwill credit` : ""}.`,
      submitLabel: "Save Update",
      onConfirm: async (reason) => {
        await api.patch(
          `/api/admin/support-tickets/${encodeURIComponent(tid)}`,
          {
            status: nextStatus,
            severity: nextSeverity,
            admin_notes: adminNotes.trim() || undefined,
            resolution_note: resolutionNote.trim() || undefined,
            goodwill_credit_nano_usd: goodwillNano,
          },
          reason,
        );
        setToast(`Updated ticket ${tid}${goodwillNano ? " + issued goodwill credit" : ""}.`);
        setActive(null);
        await load();
      },
    });
  };

  const exportCsv = async () => {
    try {
      await api.downloadText(
        buildAdminExportPath("support_tickets", { limit: 1000 }),
        "orbit-support-tickets.csv",
      );
      setToast("Downloaded orbit-support-tickets.csv");
    } catch (e) {
      setErr(e instanceof Error ? e.message : "CSV export failed");
    }
  };

  return (
    <div style={{ display: "grid", gap: 16 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10 }}>
        <div>
          <h1 style={{ margin: 0, fontSize: 19, fontWeight: 700 }}>Support & Feedback Inbox</h1>
          <div style={{ fontSize: 12, color: "var(--text-muted)", marginTop: 2 }}>
            Customer complaints, bugs, suggestions, billing disputes, resolution notes & goodwill rescue credits.
          </div>
        </div>
        <div style={{ display: "flex", gap: 8 }}>
          <button type="button" className="btn" onClick={() => void exportCsv()}>
            <Download size={14} /> Export CSV
          </button>
          <button type="button" className="btn" disabled={loading} onClick={() => void load()}>
            <RefreshCw size={14} /> Refresh
          </button>
        </div>
      </div>

      {err ? <div className="banner banner-error">{err}</div> : null}
      {toast ? <div className="banner banner-ok">{toast}</div> : null}

      <div className="card" style={{ padding: 14, display: "grid", gap: 12 }}>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          <select className="input" style={{ width: 140 }} value={statusFilter} onChange={(e) => { setOffset(0); setStatusFilter(e.target.value); }}>
            <option value="">All Statuses</option>
            <option value="open">Open</option>
            <option value="investigating">Investigating</option>
            <option value="waiting_on_user">Waiting on User</option>
            <option value="resolved">Resolved</option>
            <option value="wont_fix">Won&apos;t Fix</option>
          </select>
          <select className="input" style={{ width: 150 }} value={categoryFilter} onChange={(e) => { setOffset(0); setCategoryFilter(e.target.value); }}>
            <option value="">All Categories</option>
            <option value="complaint">Complaint</option>
            <option value="bug">Bug</option>
            <option value="suggestion">Suggestion</option>
            <option value="billing">Billing</option>
            <option value="abuse_report">Abuse Report</option>
          </select>
          <select className="input" style={{ width: 130 }} value={severityFilter} onChange={(e) => { setOffset(0); setSeverityFilter(e.target.value); }}>
            <option value="">All Severity</option>
            <option value="low">Low</option>
            <option value="normal">Normal</option>
            <option value="high">High</option>
            <option value="urgent">Urgent</option>
          </select>
          <input className="input" style={{ width: 150 }} placeholder="tenant_id…" value={tenantFilter} onChange={(e) => { setOffset(0); setTenantFilter(e.target.value); }} />
          <input className="input" style={{ flex: 1, minWidth: 160 }} placeholder="Search subject or email…" value={search} onChange={(e) => { setOffset(0); setSearch(e.target.value); }} />
        </div>

        <div className="table-wrap">
          <table className="table">
            <thead>
              <tr>
                <th>Status</th>
                <th>Category</th>
                <th>Severity</th>
                <th>Subject</th>
                <th>Email / Tenant</th>
                <th>Created</th>
              </tr>
            </thead>
            <tbody>
              {tickets.length === 0 ? (
                <tr>
                  <td colSpan={6} style={{ color: "var(--text-muted)", textAlign: "center", padding: 20 }}>
                    No support tickets found.
                  </td>
                </tr>
              ) : (
                tickets.map((t) => (
                  <tr key={t.ticket_id} style={{ cursor: "pointer" }} onClick={() => openTicket(t)}>
                    <td><span className={`badge ${t.status === "resolved" ? "badge-ok" : "badge-warn"}`}>{t.status}</span></td>
                    <td className="mono">{t.category}</td>
                    <td><span className={`badge ${t.severity === "urgent" || t.severity === "high" ? "badge-danger" : ""}`}>{t.severity}</span></td>
                    <td style={{ maxWidth: 260, overflowWrap: "anywhere" }}>{t.subject}</td>
                    <td className="mono" style={{ fontSize: 11 }}>{t.user_email}{t.tenant_id ? ` · ${t.tenant_id}` : ""}</td>
                    <td className="mono" style={{ fontSize: 11 }}>{t.created_at.slice(0, 19).replace("T", " ")}</td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
        <PaginationBar
          offset={offset}
          limit={PAGE_SIZE}
          count={tickets.length}
          total={total}
          hasMore={hasMore}
          loading={loading}
          onChangeOffset={setOffset}
        />
      </div>

      {active ? (
        <div className="drawer-backdrop" onClick={() => setActive(null)}>
          <div className="drawer-panel" onClick={(e) => e.stopPropagation()}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 8 }}>
              <div style={{ minWidth: 0 }}>
                <div style={{ fontSize: 15, fontWeight: 700, overflowWrap: "anywhere" }}>{active.subject}</div>
                <div className="mono" style={{ fontSize: 11, color: "var(--text-muted)" }}>
                  {active.ticket_id} · {active.user_email}
                </div>
              </div>
              <button type="button" className="btn" onClick={() => setActive(null)}>Close</button>
            </div>
            <div className="card" style={{ padding: 10, marginTop: 12, fontSize: 12, whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
              {active.description}
            </div>
            <div style={{ marginTop: 8, fontSize: 11, color: "var(--text-muted)", display: "flex", gap: 10, flexWrap: "wrap" }}>
              <span>page: {active.page_url ?? "—"}</span>
              <span>req: {active.request_id ?? "—"}</span>
              <span>task: {active.task_id ?? "—"}</span>
              {active.tenant_id ? (
                <button type="button" className="btn" style={{ padding: "2px 6px", fontSize: 11 }} onClick={() => onInspectTenant(active.tenant_id!)}>
                  Inspect Tenant
                </button>
              ) : null}
            </div>
            <div style={{ display: "grid", gap: 10, marginTop: 14 }}>
              <div style={{ display: "flex", gap: 8 }}>
                <select className="input" value={nextStatus} onChange={(e) => setNextStatus(e.target.value)}>
                  <option value="open">open</option>
                  <option value="investigating">investigating</option>
                  <option value="waiting_on_user">waiting_on_user</option>
                  <option value="resolved">resolved</option>
                  <option value="wont_fix">wont_fix</option>
                </select>
                <select className="input" value={nextSeverity} onChange={(e) => setNextSeverity(e.target.value)}>
                  <option value="low">low</option>
                  <option value="normal">normal</option>
                  <option value="high">high</option>
                  <option value="urgent">urgent</option>
                </select>
              </div>
              <label style={{ display: "grid", gap: 4, fontSize: 12 }}>
                <span style={{ color: "var(--text-muted)" }}>Internal Admin Notes (private)</span>
                <textarea className="input" rows={2} value={adminNotes} onChange={(e) => setAdminNotes(e.target.value)} />
              </label>
              <label style={{ display: "grid", gap: 4, fontSize: 12 }}>
                <span style={{ color: "var(--text-muted)" }}>Public Resolution Note (visible to customer in Cloud)</span>
                <textarea className="input" rows={3} value={resolutionNote} onChange={(e) => setResolutionNote(e.target.value)} />
              </label>
              {active.tenant_id ? (
                <label style={{ display: "grid", gap: 4, fontSize: 12 }}>
                  <span style={{ color: "var(--text-muted)" }}>Optional 1-Click Goodwill Rescue Credit (USD)</span>
                  <input className="input mono" placeholder="e.g. 1.00" value={goodwillUsd} onChange={(e) => setGoodwillUsd(e.target.value)} />
                </label>
              ) : null}
              <button type="button" className="btn btn-primary" disabled={breakGlassReadonly} onClick={saveTicket}>
                Save Ticket Update
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
};
