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
  { id: "v-overview", label: "Overview & VPS Vitals", hint: "KPIs, kill switches, Oracle vitals", view: "overview" },
  { id: "v-tenants", label: "Tenants & Break-Glass", hint: "Quotas, credits, BYOK hints, read-only view", view: "tenants" },
  { id: "v-fleet", label: "Live Fleet & Providers", hint: "Cross-tenant tasks, 24-provider circuits, pricing", view: "fleet" },
  { id: "v-billing", label: "Treasury & Webhook Replay", hint: "FX rate, Razorpay/Dodo toggles, delivery replay", view: "billing" },
  { id: "v-enterprise", label: "Enterprise CRM & Licenses", hint: "VPC leads, license registry, offline orbit-keygen", view: "enterprise" },
  { id: "v-security", label: "Security Shield & Audit Log", hint: "Website controls, threat feed, SHA-256 chain", view: "security" },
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
        display: "grid",
        placeItems: "start center",
        paddingTop: "12vh",
      }}
      onClick={onClose}
    >
      <div
        className="card"
        style={{ width: "100%", maxWidth: 520, padding: 12 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ display: "flex", alignItems: "center", gap: 8, marginBottom: 10 }}>
          <Command size={15} color="#6366f1" />
          <input
            className="input"
            placeholder="Jump to view, type tenant ID (e.g. u_...), or verify audit chain..."
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            autoFocus
          />
        </div>
        <div style={{ display: "grid", gap: 4 }}>
          {filtered.map((c) => (
            <button
              key={c.id}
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
            className="btn"
            style={{ justifyContent: "space-between", width: "100%" }}
            onClick={() => {
              onVerifyAudit();
              onClose();
            }}
          >
            <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
              <ShieldCheck size={14} color="#10b981" /> Verify SHA-256 Audit Chain
            </span>
            <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
              GET /v1/admin/audit-log/verify
            </span>
          </button>
          {query.trim().length >= 2 ? (
            <button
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
