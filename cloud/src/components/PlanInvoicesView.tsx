import React from "react";
import { Receipt } from "lucide-react";
import { formatPlainUsd } from "./UsageCreditsView";

export interface PlanInvoiceRow {
  invoice_id: string;
  invoice_number: string;
  document_kind: string;
  total_minor_units: number;
  currency: string;
  credited_nano_usd: number;
  issued_at: string;
}

export interface PlanInvoicesViewProps {
  balanceNanoUsd: number;
  countryCode: string;
  stateCode: string;
  gstin: string;
  billingEmail: string;
  invoices: PlanInvoiceRow[];
  formatMinorUnits: (minor: number, currency: string) => string;
  onAddCredits: () => void;
  onEditTaxDetails: () => void;
  onPreviewSample: () => void;
  onSelectInvoice: (inv: PlanInvoiceRow) => void;
}

const RATE_CARD = [
  {
    capability: "Gateway call",
    covers: "Zero-trust proxy routing, BYOK decryption, failover & context handoffs",
    rate: "$0.50",
    unit: "/ 1,000 calls",
  },
  {
    capability: "Durable step",
    covers: "Checkpointed FSM transitions, fencing epochs & $0 crash replay",
    rate: "$1.50",
    unit: "/ 1,000 steps",
  },
  {
    capability: "Security / PII check",
    covers: "DPDP, GDPR & HIPAA tokenization, blocking & secret redaction",
    rate: "$2.50",
    unit: "/ 1,000 checks",
  },
  {
    capability: "Sandbox execution",
    covers: "Isolated Wasmtime / hardened OCI container execution",
    rate: "$0.001 + $0.00005",
    unit: "/ vCPU-s",
  },
  {
    capability: "Artifact / DB storage",
    covers: "Durable checkpoints, event journal & object artifacts",
    rate: "$0.15",
    unit: "/ GB-mo",
  },
];

export const PlanInvoicesView: React.FC<PlanInvoicesViewProps> = ({
  balanceNanoUsd,
  countryCode,
  stateCode,
  gstin,
  billingEmail,
  invoices,
  formatMinorUnits,
  onAddCredits,
  onEditTaxDetails,
  onPreviewSample,
  onSelectInvoice,
}) => {
  return (
    <div style={{ display: "grid", gap: 20 }}>
      <div>
        <h1 style={{ margin: 0, fontSize: "1.55rem", fontWeight: 650, letterSpacing: "-0.02em", color: "var(--ink-primary)" }}>
          Plan &amp; invoices
        </h1>
        <p style={{ margin: "6px 0 0", fontSize: 13.5, color: "var(--ink-secondary)" }}>
          Pay-as-you-go billing, tax receipts, and transparent metered rate card.
        </p>
      </div>

      {/* 2 Balanced Top Cards */}
      <div className="cmd-two-col">
        <section className="acct-card" style={{ padding: "20px 22px", display: "flex", flexDirection: "column", justifyContent: "space-between", gap: 14 }}>
          <div>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
              <span style={{ fontSize: 12.5, fontWeight: 500, color: "var(--ink-secondary)" }}>Current plan</span>
              <span
                style={{
                  fontSize: 11,
                  fontWeight: 500,
                  padding: "2px 8px",
                  borderRadius: 999,
                  color: "var(--status-ok)",
                  background: "rgba(16, 185, 129, 0.12)",
                  border: "1px solid rgba(16, 185, 129, 0.28)",
                }}
              >
                Active
              </span>
            </div>
            <div style={{ fontSize: "1.25rem", fontWeight: 650, color: "var(--ink-primary)", marginTop: 6 }}>
              Pay-As-You-Go
            </div>
            <div className="mono" style={{ fontSize: "1.05rem", color: "var(--accent-brand)", marginTop: 4, fontVariantNumeric: "tabular-nums" }}>
              {formatPlainUsd(balanceNanoUsd)} available
            </div>
            <p style={{ margin: "6px 0 0", fontSize: 12.5, color: "var(--ink-muted)" }}>
              $0.00 hard stop · Zero monthly seat fees
            </p>
          </div>

          <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
            <button type="button" className="btn btn-primary" style={{ minHeight: 34, fontSize: 12.5 }} onClick={onAddCredits}>
              Add credits
            </button>
            <button type="button" className="btn" style={{ minHeight: 34, fontSize: 12.5 }} onClick={onAddCredits}>
              View usage ledger
            </button>
          </div>
        </section>

        <section className="acct-card" style={{ padding: "20px 22px", display: "flex", flexDirection: "column", justifyContent: "space-between", gap: 14 }}>
          <div style={{ display: "grid", gap: 10 }}>
            <div style={{ fontSize: 12.5, fontWeight: 500, color: "var(--ink-secondary)" }}>
              Tax &amp; invoice profile
            </div>
            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: "10px 16px", fontSize: 13 }}>
              <div>
                <div style={{ fontSize: 11.5, color: "var(--ink-muted)" }}>Country</div>
                <div style={{ color: "var(--ink-primary)", marginTop: 2 }}>{countryCode || "Not set"}</div>
              </div>
              <div>
                <div style={{ fontSize: 11.5, color: "var(--ink-muted)" }}>State</div>
                <div style={{ color: stateCode ? "var(--ink-primary)" : "var(--ink-muted)", marginTop: 2 }}>
                  {stateCode || "Not set"}
                </div>
              </div>
              <div>
                <div style={{ fontSize: 11.5, color: "var(--ink-muted)" }}>GSTIN</div>
                <div className="mono" style={{ color: gstin ? "var(--ink-primary)" : "var(--ink-muted)", marginTop: 2, fontSize: 12 }}>
                  {gstin || "Not set"}
                </div>
              </div>
              <div>
                <div style={{ fontSize: 11.5, color: "var(--ink-muted)" }}>Billing email</div>
                <div style={{ color: billingEmail ? "var(--ink-primary)" : "var(--ink-muted)", marginTop: 2, wordBreak: "break-all" }}>
                  {billingEmail || "Not set"}
                </div>
              </div>
            </div>
          </div>

          <button type="button" className="proj-inline-link" style={{ color: "var(--accent-brand)" }} onClick={onEditTaxDetails}>
            Edit tax details
          </button>
        </section>
      </div>

      {/* Structured 5-Row Metered Rate Card */}
      <section className="acct-card" style={{ display: "grid" }}>
        <div style={{ padding: "14px 18px", borderBottom: "1px solid var(--border-hairline)" }}>
          <h2 style={{ margin: 0, fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
            Metered rate card
          </h2>
        </div>
        <div style={{ overflowX: "auto" }}>
          <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 13, fontVariantNumeric: "tabular-nums" }}>
            <thead>
              <tr style={{ textAlign: "left", color: "var(--ink-muted)", borderBottom: "1px solid var(--border-hairline)" }}>
                <th style={{ padding: "10px 18px", fontWeight: 500, fontSize: 12 }}>Capability</th>
                <th style={{ padding: "10px 18px", fontWeight: 500, fontSize: 12 }}>What it covers</th>
                <th style={{ padding: "10px 18px", fontWeight: 500, fontSize: 12, textAlign: "right", whiteSpace: "nowrap" }}>Rate</th>
                <th style={{ padding: "10px 18px", fontWeight: 500, fontSize: 12, whiteSpace: "nowrap" }}>Unit</th>
              </tr>
            </thead>
            <tbody>
              {RATE_CARD.map((r) => (
                <tr key={r.capability} style={{ borderBottom: "1px solid rgba(244, 234, 213, 0.05)" }}>
                  <td style={{ padding: "11px 18px", color: "var(--ink-primary)", fontWeight: 500, whiteSpace: "nowrap" }}>
                    {r.capability}
                  </td>
                  <td style={{ padding: "11px 18px", color: "var(--ink-secondary)" }}>
                    {r.covers}
                  </td>
                  <td className="mono" style={{ padding: "11px 18px", textAlign: "right", color: "var(--ink-primary)", fontWeight: 600, whiteSpace: "nowrap" }}>
                    {r.rate}
                  </td>
                  <td className="mono" style={{ padding: "11px 18px", color: "var(--ink-muted)", whiteSpace: "nowrap" }}>
                    {r.unit}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>

      {/* Invoices & Tax Receipts */}
      <section className="acct-card" style={{ display: "grid" }}>
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            flexWrap: "wrap",
            gap: 10,
            padding: "14px 18px",
            borderBottom: "1px solid var(--border-hairline)",
          }}
        >
          <h2 style={{ margin: 0, fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
            Invoices &amp; tax receipts ({invoices.length})
          </h2>
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
            <button type="button" className="btn" style={{ minHeight: 32, fontSize: 12.5 }} onClick={onAddCredits}>
              Add credits
            </button>
            <button type="button" className="btn" style={{ minHeight: 32, fontSize: 12.5 }} onClick={onPreviewSample}>
              Preview sample invoice
            </button>
          </div>
        </div>

        {invoices.length === 0 ? (
          <div style={{ padding: "28px 20px", display: "grid", gap: 8, justifyItems: "center", textAlign: "center" }}>
            <Receipt size={20} color="var(--ink-muted)" aria-hidden="true" />
            <div style={{ fontSize: 14, fontWeight: 500, color: "var(--ink-primary)" }}>
              No finalized invoices yet
            </div>
            <p style={{ margin: 0, fontSize: 12.5, color: "var(--ink-muted)", maxWidth: "46ch" }}>
              Sequential CGST Rule 46 invoices appear here immediately after credit top-up settlement.
            </p>
          </div>
        ) : (
          <div style={{ overflowX: "auto" }}>
            <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 13, fontVariantNumeric: "tabular-nums" }}>
              <thead>
                <tr style={{ textAlign: "left", color: "var(--ink-muted)", borderBottom: "1px solid var(--border-hairline)" }}>
                  <th style={{ padding: "10px 18px", fontWeight: 500, fontSize: 12 }}>Invoice #</th>
                  <th style={{ padding: "10px 18px", fontWeight: 500, fontSize: 12 }}>Kind</th>
                  <th style={{ padding: "10px 18px", fontWeight: 500, fontSize: 12, textAlign: "right" }}>Total</th>
                  <th style={{ padding: "10px 18px", fontWeight: 500, fontSize: 12, textAlign: "right" }}>Credits</th>
                  <th style={{ padding: "10px 18px", fontWeight: 500, fontSize: 12 }}>Issued</th>
                  <th style={{ padding: "10px 18px" }} />
                </tr>
              </thead>
              <tbody>
                {invoices.map((inv) => (
                  <tr key={inv.invoice_id} style={{ borderBottom: "1px solid rgba(244, 234, 213, 0.05)" }}>
                    <td className="mono" style={{ padding: "10px 18px", color: "var(--ink-primary)" }}>{inv.invoice_number}</td>
                    <td className="mono" style={{ padding: "10px 18px", color: "var(--ink-secondary)" }}>{inv.document_kind}</td>
                    <td className="mono" style={{ padding: "10px 18px", textAlign: "right", color: "var(--ink-primary)" }}>
                      {formatMinorUnits(inv.total_minor_units, inv.currency)}
                    </td>
                    <td className="mono" style={{ padding: "10px 18px", textAlign: "right", color: "var(--status-ok)" }}>
                      {formatPlainUsd(inv.credited_nano_usd)}
                    </td>
                    <td className="mono" style={{ padding: "10px 18px", color: "var(--ink-muted)" }}>
                      {inv.issued_at.slice(0, 10)}
                    </td>
                    <td style={{ padding: "10px 18px", textAlign: "right" }}>
                      <button type="button" className="btn" style={{ minHeight: 28, fontSize: 12, padding: "0 10px" }} onClick={() => onSelectInvoice(inv)}>
                        View / print
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
    </div>
  );
};
