import React, { useMemo, useState } from "react";
import { ChevronLeft, ChevronRight, CreditCard, Download } from "lucide-react";

export interface CreditLedgerRow {
  entry_id: string;
  kind: string;
  amount_nano_usd: number;
  balance_after_nano_usd: number;
  description: string;
  created_at: string;
}

export interface UsageCreditsViewProps {
  balanceNanoUsd: number;
  ledger: CreditLedgerRow[];
  checkoutTab: "inr" | "usd";
  onCheckoutTabChange: (tab: "inr" | "usd") => void;
  checkoutMsg: string | null;
  busy: boolean;
  onStartRazorpay: (packId: "starter_2k" | "growth_8k" | "scale_40k") => void;
  onStartDodo: (packId: "starter_25" | "growth_100" | "scale_500") => void;
  onOpenBilling: () => void;
}

const PAGE_SIZE = 15;

export function formatSignedUsd(nanoUsd: number): string {
  const abs = Math.abs(nanoUsd) / 1_000_000_000;
  const formatted = abs >= 1 ? abs.toFixed(2) : abs.toFixed(4);
  if (nanoUsd < 0) return `-$${formatted}`;
  if (nanoUsd > 0) return `+$${formatted}`;
  return `$${formatted}`;
}

export function formatPlainUsd(nanoUsd: number): string {
  const val = Math.max(0, nanoUsd) / 1_000_000_000;
  return val >= 1 && Math.abs(val * 100 - Math.round(val * 100)) < 0.001
    ? `$${val.toFixed(2)}`
    : `$${val.toFixed(4)}`;
}

export function formatCoinsExact(nanoUsd: number): string {
  const coins = nanoUsd / 1_000_000;
  return `${coins.toLocaleString("en-US", { maximumFractionDigits: 1 })} Coins`;
}

export function formatLedgerTime(iso: string): string {
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return iso;
  try {
    const d = new Date(ms);
    const datePart = d.toLocaleDateString("en-US", {
      month: "short",
      day: "numeric",
      year: "numeric",
    });
    const timePart = d.toLocaleTimeString("en-US", {
      hour: "numeric",
      minute: "2-digit",
    });
    return `${datePart} · ${timePart}`;
  } catch {
    return iso;
  }
}

type LedgerFilter = "all" | "debit" | "refund" | "topup";

function classifyKind(kind: string, amountNano: number): {
  filter: Exclude<LedgerFilter, "all">;
  label: string;
  color: string;
  bg: string;
  border: string;
} {
  const k = kind.toLowerCase();
  if (k.includes("refund")) {
    return {
      filter: "refund",
      label: "Refund",
      color: "var(--status-ok)",
      bg: "rgba(16, 185, 129, 0.12)",
      border: "rgba(16, 185, 129, 0.28)",
    };
  }
  if (k.includes("topup") || k.includes("credit") || k.includes("grant") || (amountNano > 0 && !k.includes("refund"))) {
    return {
      filter: "topup",
      label: "Top-up",
      color: "#7dd3fc",
      bg: "rgba(56, 189, 248, 0.12)",
      border: "rgba(56, 189, 248, 0.28)",
    };
  }
  return {
    filter: "debit",
    label: "Usage",
    color: "var(--status-warn)",
    bg: "rgba(245, 158, 11, 0.12)",
    border: "rgba(245, 158, 11, 0.28)",
  };
}

function renderDescription(desc: string): React.ReactNode {
  const match = desc.match(/((?:GET|POST|PUT|PATCH|DELETE)\s+\/[^\s]+)/);
  if (!match) return desc;
  const idx = match.index ?? 0;
  const before = desc.slice(0, idx);
  const path = match[1];
  const after = desc.slice(idx + path.length);
  return (
    <>
      {before}
      <code
        className="mono"
        style={{
          fontSize: "11.5px",
          padding: "1px 6px",
          borderRadius: 4,
          background: "var(--bg-elevated)",
          border: "1px solid rgba(244, 234, 213, 0.1)",
          color: "var(--ink-primary)",
        }}
      >
        {path}
      </code>
      {after}
    </>
  );
}

export const UsageCreditsView: React.FC<UsageCreditsViewProps> = ({
  balanceNanoUsd,
  ledger,
  checkoutTab,
  onCheckoutTabChange,
  checkoutMsg,
  busy,
  onStartRazorpay,
  onStartDodo,
  onOpenBilling,
}) => {
  const [filter, setFilter] = useState<LedgerFilter>("all");
  const [search, setSearch] = useState("");
  const [page, setPage] = useState(1);

  const counts = useMemo(() => {
    const c = { all: ledger.length, debit: 0, refund: 0, topup: 0 };
    for (const row of ledger) {
      c[classifyKind(row.kind, row.amount_nano_usd).filter] += 1;
    }
    return c;
  }, [ledger]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return ledger.filter((row) => {
      const meta = classifyKind(row.kind, row.amount_nano_usd);
      if (filter !== "all" && meta.filter !== filter) return false;
      if (q && !`${row.description} ${row.kind}`.toLowerCase().includes(q)) return false;
      return true;
    });
  }, [filter, ledger, search]);

  const totalPages = Math.max(1, Math.ceil(filtered.length / PAGE_SIZE));
  const safePage = Math.min(page, totalPages);
  const startIdx = (safePage - 1) * PAGE_SIZE;
  const pageRows = filtered.slice(startIdx, startIdx + PAGE_SIZE);

  const exportCsv = () => {
    const header = "entry_id,type,amount_usd,balance_after_usd,description,created_at\n";
    const lines = filtered.map((r) =>
      [
        r.entry_id,
        classifyKind(r.kind, r.amount_nano_usd).label,
        (r.amount_nano_usd / 1_000_000_000).toFixed(6),
        (r.balance_after_nano_usd / 1_000_000_000).toFixed(6),
        `"${String(r.description).replace(/"/g, '""')}"`,
        r.created_at,
      ].join(","),
    );
    const blob = new Blob([header + lines.join("\n")], { type: "text/csv;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "orbit-credit-ledger.csv";
    a.click();
    URL.revokeObjectURL(url);
  };

  const inrPacks = [
    { id: "starter_2k" as const, name: "Starter", price: "₹2,000", coins: "≈ 21,540 Coins", desc: "UPI, cards & netbanking for prototypes." },
    { id: "growth_8k" as const, name: "Growth", price: "₹8,000", coins: "≈ 86,180 Coins", desc: "Production agent workloads & failover.", popular: true },
    { id: "scale_40k" as const, name: "Scale", price: "₹40,000", coins: "≈ 430,900 Coins", desc: "High-volume fleets & multi-project teams." },
  ];

  const usdPacks = [
    { id: "starter_25" as const, name: "Starter", price: "$25", coins: "25,000 Coins", desc: "Global card / MoR VAT included." },
    { id: "growth_100" as const, name: "Growth", price: "$100", coins: "100,000 Coins", desc: "Production workloads & failover.", popular: true },
    { id: "scale_500" as const, name: "Scale", price: "$500", coins: "500,000 Coins", desc: "High-volume fleets & teams." },
  ];

  return (
    <div style={{ display: "grid", gap: 20 }}>
      {/* Clean Header */}
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-end", gap: 12, flexWrap: "wrap" }}>
        <div>
          <h1 style={{ margin: 0, fontSize: "1.55rem", fontWeight: 650, letterSpacing: "-0.02em", color: "var(--ink-primary)" }}>
            Usage credits
          </h1>
          <p style={{ margin: "6px 0 0", fontSize: 13.5, color: "var(--ink-secondary)" }}>
            Prepaid balance, instant top-ups, and real-time credit ledger.
          </p>
        </div>
        <button
          type="button"
          className="btn"
          style={{ minHeight: 34, fontSize: 12.5, padding: "0 12px" }}
          onClick={onOpenBilling}
        >
          View invoices &amp; plan
        </button>
      </div>

      {/* Balance & Top-Up Studio */}
      <section
        className="acct-card"
        style={{ padding: "22px 24px", display: "grid", gap: 20, background: "var(--bg-surface)" }}
      >
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", flexWrap: "wrap", gap: 14 }}>
          <div>
            <div style={{ fontSize: 12.5, fontWeight: 500, color: "var(--ink-secondary)" }}>
              Prepaid balance
            </div>
            <div style={{ display: "flex", alignItems: "baseline", gap: 10, flexWrap: "wrap", marginTop: 4 }}>
              <span className="mono" style={{ fontSize: "2.1rem", fontWeight: 650, color: "var(--ink-primary)", fontVariantNumeric: "tabular-nums" }}>
                {formatPlainUsd(balanceNanoUsd)}
              </span>
              <span
                className="mono"
                style={{
                  fontSize: 12,
                  color: "var(--accent-brand)",
                  background: "rgba(229, 169, 92, 0.12)",
                  border: "1px solid rgba(229, 169, 92, 0.28)",
                  padding: "2px 8px",
                  borderRadius: 999,
                  fontVariantNumeric: "tabular-nums",
                }}
              >
                {formatCoinsExact(balanceNanoUsd)}
              </span>
            </div>
            <div style={{ fontSize: 12.5, color: "var(--ink-muted)", marginTop: 6 }}>
              Hard stop at $0.00 · Zero hidden markup
            </div>
          </div>

          <div className="dash-seg-group" role="tablist" aria-label="Payment rail">
            <button
              type="button"
              role="tab"
              aria-selected={checkoutTab === "inr"}
              className={`dash-seg-btn ${checkoutTab === "inr" ? "is-active" : ""}`}
              onClick={() => onCheckoutTabChange("inr")}
            >
              India · INR / UPI
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={checkoutTab === "usd"}
              className={`dash-seg-btn ${checkoutTab === "usd" ? "is-active" : ""}`}
              onClick={() => onCheckoutTabChange("usd")}
            >
              Global · USD / Card
            </button>
          </div>
        </div>

        {checkoutMsg && (
          <div className="console-banner-ok" role="status">
            {checkoutMsg}
          </div>
        )}

        <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))", gap: 12 }}>
          {(checkoutTab === "inr" ? inrPacks : usdPacks).map((pack) => (
            <div
              key={pack.id}
              style={{
                display: "flex",
                flexDirection: "column",
                justifyContent: "space-between",
                gap: 14,
                padding: "16px 18px",
                borderRadius: 10,
                background: "var(--bg-inset)",
                border: pack.popular
                  ? "1px solid rgba(229, 169, 92, 0.42)"
                  : "1px solid rgba(244, 234, 213, 0.1)",
              }}
            >
              <div>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                  <span style={{ fontSize: 13.5, fontWeight: 600, color: "var(--ink-primary)" }}>{pack.name}</span>
                  {pack.popular && (
                    <span
                      style={{
                        fontSize: 10.5,
                        fontWeight: 600,
                        color: "var(--accent-brand)",
                        background: "rgba(229, 169, 92, 0.14)",
                        border: "1px solid rgba(229, 169, 92, 0.3)",
                        padding: "1px 7px",
                        borderRadius: 999,
                      }}
                    >
                      Popular
                    </span>
                  )}
                </div>
                <div className="mono" style={{ fontSize: "1.55rem", fontWeight: 650, color: "var(--ink-primary)", marginTop: 6, fontVariantNumeric: "tabular-nums" }}>
                  {pack.price}
                </div>
                <div className="mono" style={{ fontSize: 11.5, color: "var(--accent-brand)", marginTop: 2 }}>
                  {pack.coins}
                </div>
                <p style={{ margin: "6px 0 0", fontSize: 12.5, color: "var(--ink-muted)", lineHeight: 1.45 }}>
                  {pack.desc}
                </p>
              </div>
              <button
                type="button"
                className={pack.popular ? "btn btn-primary" : "btn"}
                style={{ width: "100%", minHeight: 36, fontSize: 12.5, justifyContent: "center" }}
                disabled={busy}
                onClick={() =>
                  checkoutTab === "inr"
                    ? onStartRazorpay(pack.id as "starter_2k" | "growth_8k" | "scale_40k")
                    : onStartDodo(pack.id as "starter_25" | "growth_100" | "scale_500")
                }
              >
                <CreditCard size={13} aria-hidden="true" />
                <span>Add credits</span>
              </button>
            </div>
          ))}
        </div>
      </section>

      {/* Pro-Grade Credit Ledger */}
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
          <div style={{ display: "flex", alignItems: "center", gap: 12, flexWrap: "wrap" }}>
            <h2 style={{ margin: 0, fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
              Credit ledger
            </h2>
            <div className="dash-seg-group" role="tablist" aria-label="Filter credit ledger">
              {(
                [
                  ["all", "All"],
                  ["debit", "Debits"],
                  ["refund", "Refunds"],
                  ["topup", "Top-ups"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  role="tab"
                  aria-selected={filter === id}
                  className={`dash-seg-btn ${filter === id ? "is-active" : ""}`}
                  onClick={() => {
                    setFilter(id);
                    setPage(1);
                  }}
                >
                  {label}{" "}
                  <span className="mono" style={{ opacity: 0.72, fontSize: 11 }}>
                    {counts[id]}
                  </span>
                </button>
              ))}
            </div>
          </div>

          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <input
              type="search"
              className="input"
              aria-label="Filter by endpoint or description"
              placeholder="Filter by endpoint or description…"
              value={search}
              onChange={(e) => {
                setSearch(e.target.value);
                setPage(1);
              }}
              style={{ minHeight: 32, width: 220, fontSize: 12.5, padding: "0 10px" }}
            />
            <button
              type="button"
              className="btn"
              style={{ minHeight: 32, fontSize: 12, padding: "0 10px" }}
              disabled={filtered.length === 0}
              onClick={exportCsv}
            >
              <Download size={12} aria-hidden="true" /> Export CSV
            </button>
          </div>
        </div>

        {filtered.length === 0 ? (
          <div style={{ padding: "28px 20px", textAlign: "center", fontSize: 13, color: "var(--ink-muted)" }}>
            {ledger.length === 0 ? "No ledger entries recorded yet." : "No ledger entries match this filter."}
          </div>
        ) : (
          <>
            <div style={{ overflowX: "auto" }}>
              <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 13, fontVariantNumeric: "tabular-nums" }}>
                <thead>
                  <tr style={{ textAlign: "left", color: "var(--ink-muted)", borderBottom: "1px solid var(--border-hairline)" }}>
                    <th style={{ padding: "10px 16px", fontWeight: 500, fontSize: 12 }}>Type</th>
                    <th style={{ padding: "10px 16px", fontWeight: 500, fontSize: 12, textAlign: "right" }}>Amount</th>
                    <th style={{ padding: "10px 16px", fontWeight: 500, fontSize: 12, textAlign: "right" }}>Balance after</th>
                    <th style={{ padding: "10px 16px", fontWeight: 500, fontSize: 12 }}>Description</th>
                    <th style={{ padding: "10px 16px", fontWeight: 500, fontSize: 12, textAlign: "right" }}>Time</th>
                  </tr>
                </thead>
                <tbody>
                  {pageRows.map((row) => {
                    const meta = classifyKind(row.kind, row.amount_nano_usd);
                    return (
                      <tr key={row.entry_id} style={{ borderBottom: "1px solid rgba(244, 234, 213, 0.05)" }}>
                        <td style={{ padding: "10px 16px", whiteSpace: "nowrap" }}>
                          <span
                            style={{
                              display: "inline-flex",
                              alignItems: "center",
                              gap: 6,
                              padding: "2px 8px",
                              borderRadius: 999,
                              fontSize: 11.5,
                              fontWeight: 500,
                              color: meta.color,
                              background: meta.bg,
                              border: `1px solid ${meta.border}`,
                            }}
                          >
                            <span style={{ width: 6, height: 6, borderRadius: "50%", background: meta.color }} aria-hidden="true" />
                            {meta.label}
                          </span>
                        </td>
                        <td
                          className="mono"
                          style={{
                            padding: "10px 16px",
                            textAlign: "right",
                            fontWeight: 600,
                            whiteSpace: "nowrap",
                            color: row.amount_nano_usd >= 0 ? "var(--status-ok)" : "var(--status-warn)",
                          }}
                        >
                          {formatSignedUsd(row.amount_nano_usd)}
                        </td>
                        <td className="mono" style={{ padding: "10px 16px", textAlign: "right", color: "#c9d0dc", whiteSpace: "nowrap" }}>
                          {formatPlainUsd(row.balance_after_nano_usd)}
                        </td>
                        <td style={{ padding: "10px 16px", color: "var(--ink-secondary)", minWidth: 220 }}>
                          {renderDescription(row.description)}
                        </td>
                        <td
                          title={row.created_at}
                          style={{ padding: "10px 16px", textAlign: "right", color: "var(--ink-muted)", whiteSpace: "nowrap", fontSize: 12 }}
                        >
                          {formatLedgerTime(row.created_at)}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>

            <div
              style={{
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
                gap: 12,
                padding: "10px 16px",
                fontSize: 12,
                color: "var(--ink-muted)",
              }}
            >
              <span className="mono">
                Showing {startIdx + 1}–{Math.min(startIdx + PAGE_SIZE, filtered.length)} of {filtered.length} entries
              </span>
              <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                <button
                  type="button"
                  className="btn"
                  style={{ minHeight: 28, padding: "0 8px", fontSize: 12 }}
                  disabled={safePage <= 1}
                  onClick={() => setPage((p) => Math.max(1, p - 1))}
                >
                  <ChevronLeft size={13} /> Previous
                </button>
                <span className="mono" style={{ padding: "0 6px" }}>
                  {safePage} / {totalPages}
                </span>
                <button
                  type="button"
                  className="btn"
                  style={{ minHeight: 28, padding: "0 8px", fontSize: 12 }}
                  disabled={safePage >= totalPages}
                  onClick={() => setPage((p) => Math.min(totalPages, p + 1))}
                >
                  Next <ChevronRight size={13} />
                </button>
              </div>
            </div>
          </>
        )}
      </section>
    </div>
  );
};
