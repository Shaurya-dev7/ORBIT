import React, { useEffect, useState } from "react";
import { Command, ShieldCheck } from "lucide-react";
import type { ViewId } from "../lib/types";

interface Props {
  open: boolean;
  onClose: () => void;
  onNavigate: (view: ViewId) => void;
  onVerifyAudit: () => void;
  onLookupTenant: (tenantId: string) => void;
}

const COMMANDS: Array<{ id: string; label: string; hint: string; view?: ViewId }> = [
  { id: "v-overview", label: "Overview & Vitals", hint: "KPIs, kill switches, VPS vitals, signer keys", view: "overview" },
  { id: "v-tenants", label: "Tenants & Break-Glass", hint: "Provision pilots, quotas, credits, member drawer", view: "tenants" },
  { id: "v-members", label: "Members & Users", hint: "Cross-tenant team directory, roles, pending invites", view: "members" },
  { id: "v-website", label: "Website & Growth", hint: "Signup gate, banner, maintenance, remote redeploy", view: "website" },
  { id: "v-fleet", label: "Fleet & Providers", hint: "Swarm radar, worker cards, 24-provider circuits", view: "fleet" },
  { id: "v-billing", label: "Treasury & Replay", hint: "FX rate, GST invoices, webhook delivery replay", view: "billing" },
  { id: "v-enterprise", label: "Enterprise & Licenses", hint: "VPC leads, license registry, offline orbit-keygen", view: "enterprise" },
  { id: "v-security", label: "Security & Audit", hint: "Threat shield feed, SHA-256 hash-chained log", view: "security" },
];

export const CommandPalette: React.FC<Props> = ({
  open,
  onClose,
  onNavigate,
  onVerifyAudit,
  onLookupTenant,
}) => {
  const [query, setQuery] = useState("");

  useEffect(() => {
    if (open) setQuery("");
  }, [open]);

  if (!open) return null;

  const q = query.trim().toLowerCase();
  const filtered = COMMANDS.filter(
    (c) =>
      !q ||
      c.label.toLowerCase().includes(q) ||
      c.hint.toLowerCase().includes(q),
  );

  return (
    <div
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 70,
        background: "rgba(5, 7, 11, 0.72)",
        backdropFilter: "blur(6px)",
        display: "grid",
        placeItems: "start center",
        paddingTop: "12vh",
      }}
      onClick={onClose}
    >
      <div
        className="card"
        style={{ width: "100%", maxWidth: 540, padding: 14 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ display: "flex", alignItems: "center", gap: 8, marginBottom: 10 }}>
          <Command size={15} color="var(--accent)" />
          <input
            className="input"
            placeholder="Jump to any of 8 tabs, type tenant ID (e.g. u_...), or verify audit chain..."
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            autoFocus
          />
        </div>
        <div style={{ display: "grid", gap: 4 }}>
          {filtered.map((c) => (
            <button
              key={c.id}
              type="button"
              className="btn"
              style={{ justifyContent: "space-between", width: "100%" }}
              onClick={() => {
                if (c.view) onNavigate(c.view);
                onClose();
              }}
            >
              <span>{c.label}</span>
              <span style={{ fontSize: 11, color: "var(--text-muted)" }}>{c.hint}</span>
            </button>
          ))}
          <button
            type="button"
            className="btn"
            style={{ justifyContent: "space-between", width: "100%" }}
            onClick={() => {
              onVerifyAudit();
              onClose();
            }}
          >
            <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
              <ShieldCheck size={14} color="var(--up)" /> Verify SHA-256 Audit Chain
            </span>
            <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
              GET /v1/admin/audit-log/verify
            </span>
          </button>
          {query.trim().length >= 2 ? (
            <button
              type="button"
              className="btn btn-primary"
              style={{ justifyContent: "space-between", width: "100%" }}
              onClick={() => {
                onLookupTenant(query.trim());
                onClose();
              }}
            >
              <span>Inspect Tenant “{query.trim()}”</span>
              <span style={{ fontSize: 11 }}>Open in Tenants</span>
            </button>
          ) : null}
        </div>
      </div>
    </div>
  );
};
