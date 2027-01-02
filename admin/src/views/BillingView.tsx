import React, { useCallback, useEffect, useState } from "react";
import { Download, RefreshCw, RotateCcw } from "lucide-react";
import { AdminApiClient, formatUsd } from "../lib/api";
import { buildInvoicesCsv, parseStrictNumber } from "../lib/format";
import type {
  BillingInvoiceDto,
  PaymentWebhookDeliveryDto,
  PlatformSettingsDto,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";
import { PaginationBar } from "../components/PaginationBar";

const WEBHOOK_PAGE_SIZE = 25;

interface Props {
  api: AdminApiClient;
  onConfirm: (action: PendingConfirmAction) => void;
}

export const BillingView: React.FC<Props> = ({ api, onConfirm }) => {
  const [settings, setSettings] = useState<PlatformSettingsDto | null>(null);
  const [deliveries, setDeliveries] = useState<PaymentWebhookDeliveryDto[]>([]);
  const [deliveriesOffset, setDeliveriesOffset] = useState(0);
  const [deliveriesTotal, setDeliveriesTotal] = useState(0);
  const [deliveriesHasMore, setDeliveriesHasMore] = useState(false);
  const [providerFilter, setProviderFilter] = useState("");
  const [statusFilter, setStatusFilter] = useState("");
  const [expandedId, setExpandedId] = useState<string | null>(null);

  const [inrRate, setInrRate] = useState("92.83");
  const [minInrRupees, setMinInrRupees] = useState("2000");
  const [minUsdDollars, setMinUsdDollars] = useState("25");
  const [starterGrantUsd, setStarterGrantUsd] = useState("0");
  const [razorpayOn, setRazorpayOn] = useState(true);
  const [dodoOn, setDodoOn] = useState(true);
  const [supLegalName, setSupLegalName] = useState("ORBIT Systems");
  const [supAddress, setSupAddress] = useState("Bhubaneswar, Odisha 751001, India");
  const [supStateCode, setSupStateCode] = useState("21");
  const [supSac, setSupSac] = useState("998315");
  const [supPrefix, setSupPrefix] = useState("ORB");
  const [supGstReg, setSupGstReg] = useState(false);
  const [supGstin, setSupGstin] = useState("");
  const [supInclusive, setSupInclusive] = useState(true);
  const [invoices, setInvoices] = useState<BillingInvoiceDto[]>([]);
  const [fyFilter, setFyFilter] = useState("");
  const [loadedFyFilter, setLoadedFyFilter] = useState("");
  const [err, setErr] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    const requestedFy = fyFilter.trim();
    try {
      const qs = new URLSearchParams({
        limit: String(WEBHOOK_PAGE_SIZE),
        offset: String(deliveriesOffset),
      });
      if (providerFilter) qs.set("provider", providerFilter);
      if (statusFilter) qs.set("status", statusFilter);
      const invQs = new URLSearchParams({ limit: "60" });
      if (requestedFy) invQs.set("fy_code", requestedFy);

      const [s, w, invResp] = await Promise.all([
        api.get<PlatformSettingsDto>("/api/admin/platform-settings"),
        api.get<{
          deliveries: PaymentWebhookDeliveryDto[];
          total?: number;
          has_more?: boolean;
        }>(`/api/admin/webhooks/deliveries?${qs.toString()}`),
        api.get<{ invoices: BillingInvoiceDto[] }>(
          `/api/admin/billing/invoices?${invQs.toString()}`,
        ),
      ]);
      setSettings(s);
      setDeliveries(w.deliveries);
      setDeliveriesTotal(w.total ?? w.deliveries.length);
      setDeliveriesHasMore(Boolean(w.has_more));
      setInvoices(invResp.invoices ?? []);
      setLoadedFyFilter(requestedFy);
      setInrRate((s.inr_per_usd_rate_millis / 1000).toFixed(2));
      setMinInrRupees(String(Math.floor(s.min_topup_inr_paise / 100)));
      setMinUsdDollars(String(Math.floor(s.min_topup_usd_cents / 100)));
      setStarterGrantUsd(String(s.starter_grant_nano_usd / 1_000_000_000));
      setRazorpayOn(s.razorpay_enabled);
      setDodoOn(s.dodo_enabled);
      if (s.supplier_tax) {
        setSupLegalName(s.supplier_tax.legal_name);
        setSupAddress(s.supplier_tax.address);
        setSupStateCode(s.supplier_tax.state_code);
        setSupSac(s.supplier_tax.sac_code);
        setSupPrefix(s.supplier_tax.invoice_prefix);
        setSupGstReg(s.supplier_tax.gst_registered);
        setSupGstin(s.supplier_tax.supplier_gstin ?? "");
        setSupInclusive(s.supplier_tax.prices_gst_inclusive);
      }
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load billing desk");
    } finally {
      setLoading(false);
    }
  }, [api, providerFilter, statusFilter, fyFilter, deliveriesOffset]);

  useEffect(() => {
    void load();
  }, [load]);

  return (
    <div style={{ display: "grid", gap: 16 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18, fontWeight: 600 }}>
            Treasury &amp; Webhook Replay Desk
          </h2>
          <p style={{ margin: "2px 0 0", fontSize: 12, color: "var(--text-secondary)" }}>
            Live INR/USD FX rate, Razorpay &amp; Dodo toggles, minimum floors, and idempotent delivery replay.
          </p>
        </div>
        <button className="btn" onClick={() => void load()} disabled={loading}>
          <RefreshCw size={13} /> Refresh
        </button>
      </div>

      {err ? <div className="badge badge-danger">{err}</div> : null}

      {settings ? (
        <div className="card" style={{ display: "grid", gap: 12 }}>
          <strong style={{ fontSize: 14 }}>FX Rate &amp; Payment Gateway Controls</strong>
          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(180px, 1fr))", gap: 10 }}>
            <div>
              <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                {(() => {
                  const parsed = parseStrictNumber(inrRate, { min: 0.01 });
                  return parsed.ok
                    ? `INR / USD Rate (₹${parsed.value.toFixed(2)} = ${Math.round(parsed.value * 1000)} millis)`
                    : "INR / USD Rate (invalid)";
                })()}
              </label>
              <input className="input mono" value={inrRate} onChange={(e) => setInrRate(e.target.value)} />
            </div>
            <div>
              <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                Min Razorpay Top-up (₹)
              </label>
              <input className="input mono" value={minInrRupees} onChange={(e) => setMinInrRupees(e.target.value)} />
            </div>
            <div>
              <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                Min Dodo Top-up ($)
              </label>
              <input className="input mono" value={minUsdDollars} onChange={(e) => setMinUsdDollars(e.target.value)} />
            </div>
            <div>
              <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                New Tenant Starter Grant ($)
              </label>
              <input className="input mono" value={starterGrantUsd} onChange={(e) => setStarterGrantUsd(e.target.value)} />
            </div>
          </div>

          <div style={{ display: "flex", gap: 16, alignItems: "center", flexWrap: "wrap" }}>
            <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 6 }}>
              <input type="checkbox" checked={razorpayOn} onChange={(e) => setRazorpayOn(e.target.checked)} />
              Razorpay Enabled
            </label>
            <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 6 }}>
              <input type="checkbox" checked={dodoOn} onChange={(e) => setDodoOn(e.target.checked)} />
              Dodo Payments Enabled
            </label>
            <button
              className="btn btn-primary"
              onClick={() => {
                const fxRes = parseStrictNumber(inrRate, { min: 0.01, label: "INR / USD rate" });
                if (!fxRes.ok) { setErr(fxRes.error); return; }
                const minInrRes = parseStrictNumber(minInrRupees, { min: 0, label: "Min Razorpay top-up (₹)" });
                if (!minInrRes.ok) { setErr(minInrRes.error); return; }
                const minUsdRes = parseStrictNumber(minUsdDollars, { min: 0, label: "Min Dodo top-up ($)" });
                if (!minUsdRes.ok) { setErr(minUsdRes.error); return; }
                const starterRes = parseStrictNumber(starterGrantUsd, { min: 0, label: "Starter grant ($)" });
                if (!starterRes.ok) { setErr(starterRes.error); return; }
                setErr(null);
                onConfirm({
                  title: "Update Live FX & Payment Controls",
                  description: `Applies ₹${fxRes.value}/USD, min ₹${minInrRes.value} / $${minUsdRes.value}, starter grant $${starterRes.value}.`,
                  onConfirm: async (reason) => {
                    await api.put(
                      "/api/admin/platform-settings",
                      {
                        inr_per_usd_rate_millis: Math.round(fxRes.value * 1000),
                        min_topup_inr_paise: Math.round(minInrRes.value * 100),
                        min_topup_usd_cents: Math.round(minUsdRes.value * 100),
                        starter_grant_nano_usd: Math.round(starterRes.value * 1_000_000_000),
                        razorpay_enabled: razorpayOn,
                        dodo_enabled: dodoOn,
                        supplier_tax: {
                          legal_name: supLegalName,
                          address: supAddress,
                          state_name: settings.supplier_tax?.state_name ?? "Odisha",
                          state_code: supStateCode,
                          sac_code: supSac,
                          gst_registered: supGstReg,
                          supplier_gstin: supGstin.trim() ? supGstin.trim().toUpperCase() : null,
                          gst_rate_bps: settings.supplier_tax?.gst_rate_bps ?? 1800,
                          prices_gst_inclusive: supInclusive,
                          invoice_prefix: supPrefix,
                        },
                      },
                      reason,
                    );
                    await load();
                  },
                });
              }}
            >
              Save Payment &amp; Tax Settings
            </button>
          </div>

          <div style={{ borderTop: "1px solid var(--border-hairline)", paddingTop: 12, display: "grid", gap: 10 }}>
            <strong style={{ fontSize: 13 }}>Supplier GST &amp; CGST Rule 46 Config</strong>
            <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(180px, 1fr))", gap: 10 }}>
              <div>
                <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>Legal Name</label>
                <input className="input" value={supLegalName} onChange={(e) => setSupLegalName(e.target.value)} />
              </div>
              <div>
                <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>Registered Address</label>
                <input className="input" value={supAddress} onChange={(e) => setSupAddress(e.target.value)} />
              </div>
              <div>
                <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>State Code / SAC / Prefix</label>
                <div style={{ display: "flex", gap: 6 }}>
                  <input className="input mono" style={{ width: 54 }} value={supStateCode} onChange={(e) => setSupStateCode(e.target.value)} />
                  <input className="input mono" style={{ width: 82 }} value={supSac} onChange={(e) => setSupSac(e.target.value)} />
                  <input className="input mono" style={{ width: 66 }} value={supPrefix} onChange={(e) => setSupPrefix(e.target.value)} />
                </div>
              </div>
              <div>
                <label style={{ fontSize: 11, color: "var(--text-secondary)" }}>Supplier GSTIN</label>
                <input className="input mono" value={supGstin} onChange={(e) => setSupGstin(e.target.value)} placeholder="21ABCDE1234F1Z5" />
              </div>
            </div>
            <div style={{ display: "flex", gap: 16, flexWrap: "wrap" }}>
              <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 6 }}>
                <input type="checkbox" checked={supGstReg} onChange={(e) => setSupGstReg(e.target.checked)} />
                GST Registered (issues Tax Invoice instead of Bill of Supply)
              </label>
              <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 6 }}>
                <input type="checkbox" checked={supInclusive} onChange={(e) => setSupInclusive(e.target.checked)} />
                Prices GST-Inclusive
              </label>
            </div>
          </div>
        </div>
      ) : null}

      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
          <strong style={{ fontSize: 14 }}>Payment Webhook Delivery Log ({deliveries.length})</strong>
          <div style={{ display: "flex", gap: 8 }}>
            <select
              className="select"
              style={{ width: 130 }}
              value={providerFilter}
              onChange={(e) => {
                setProviderFilter(e.target.value);
                setDeliveriesOffset(0);
              }}
            >
              <option value="">All Providers</option>
              <option value="razorpay">razorpay</option>
              <option value="dodo">dodo</option>
            </select>
            <select
              className="select"
              style={{ width: 130 }}
              value={statusFilter}
              onChange={(e) => {
                setStatusFilter(e.target.value);
                setDeliveriesOffset(0);
              }}
            >
              <option value="">All Statuses</option>
              <option value="credited">credited</option>
              <option value="duplicate">duplicate</option>
              <option value="failed">failed</option>
              <option value="rejected">rejected</option>
            </select>
          </div>
        </div>

        <div style={{ overflowX: "auto" }}>
          <table className="table">
            <thead>
              <tr>
                <th>Provider</th>
                <th>External Ref</th>
                <th>Tenant</th>
                <th>Amount</th>
                <th>Signature</th>
                <th>Status</th>
                <th>Replays</th>
                <th>Actions</th>
              </tr>
            </thead>
            <tbody>
              {deliveries.map((d) => (
                <React.Fragment key={d.delivery_id}>
                  <tr>
                    <td className="mono">{d.provider}</td>
                    <td className="mono">{d.external_ref}</td>
                    <td className="mono">{d.tenant_id ?? "-"}</td>
                    <td className="mono">{formatUsd(d.computed_nano_usd)}</td>
                    <td>
                      <span className={`badge ${d.signature_verified ? "badge-ok" : "badge-danger"}`}>
                        {d.signature_verified ? "verified" : "unverified"}
                      </span>
                    </td>
                    <td>
                      <span className="badge">{d.status}</span>
                    </td>
                    <td className="mono">{d.replay_count}</td>
                    <td style={{ display: "flex", gap: 6 }}>
                      <button
                        className="btn"
                        onClick={() =>
                          setExpandedId(expandedId === d.delivery_id ? null : d.delivery_id)
                        }
                      >
                        Payload
                      </button>
                      <button
                        className="btn btn-primary"
                        disabled={!d.signature_verified || !d.tenant_id || d.computed_nano_usd <= 0}
                        title={
                          !d.signature_verified
                            ? "Replay blocked: HMAC signature was not verified"
                            : "Idempotent 1-click credit replay"
                        }
                        onClick={() =>
                          onConfirm({
                            title: `Replay Webhook ${d.external_ref}`,
                            description: `Executes idempotent credit top-up for ${d.tenant_id} (${formatUsd(d.computed_nano_usd)}). Safe against double-crediting.`,
                            onConfirm: async (reason) => {
                              await api.post(
                                `/api/admin/webhooks/deliveries/${encodeURIComponent(d.delivery_id)}/replay`,
                                {},
                                reason,
                              );
                              await load();
                            },
                          })
                        }
                      >
                        <RotateCcw size={12} /> Replay
                      </button>
                    </td>
                  </tr>
                  {expandedId === d.delivery_id ? (
                    <tr>
                      <td colSpan={8}>
                        <pre className="mono" style={{ margin: 0, fontSize: 11, color: "var(--text-secondary)", overflowX: "auto" }}>
                          {JSON.stringify(d.payload_sanitized_json, null, 2)}
                        </pre>
                      </td>
                    </tr>
                  ) : null}
                </React.Fragment>
              ))}
            </tbody>
          </table>
          <PaginationBar
            offset={deliveriesOffset}
            limit={WEBHOOK_PAGE_SIZE}
            count={deliveries.length}
            total={deliveriesTotal}
            hasMore={deliveriesHasMore}
            loading={loading}
            onChangeOffset={setDeliveriesOffset}
          />
        </div>
      </div>
      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
          <strong style={{ fontSize: 14 }}>Global Issued Invoices ({invoices.length})</strong>
          <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
            <input
              className="input mono"
              style={{ width: 140 }}
              placeholder="FY e.g. 26-27"
              value={fyFilter}
              onChange={(e) => setFyFilter(e.target.value)}
            />
            <button
              className="btn"
              disabled={invoices.length === 0}
              onClick={() => {
                const csv = buildInvoicesCsv(invoices);
                const blob = new Blob([csv], { type: "text/csv;charset=utf-8" });
                const url = URL.createObjectURL(blob);
                const a = document.createElement("a");
                a.href = url;
                a.download = `orbit-invoices-${loadedFyFilter || "all"}.csv`;
                a.click();
                URL.revokeObjectURL(url);
              }}
            >
              <Download size={13} /> Export Invoices CSV
            </button>
          </div>
        </div>
        <div style={{ overflowX: "auto" }}>
          <table className="table">
            <thead>
              <tr>
                <th>Invoice #</th>
                <th>Tenant</th>
                <th>Kind / Mode</th>
                <th>Tax Split</th>
                <th>Total</th>
                <th>Issued</th>
              </tr>
            </thead>
            <tbody>
              {invoices.map((inv) => (
                <tr key={inv.invoice_id}>
                  <td className="mono">{inv.invoice_number}</td>
                  <td className="mono">{inv.tenant_id}</td>
                  <td className="mono">{inv.document_kind} ({inv.tax_mode})</td>
                  <td className="mono">
                    C:{inv.cgst_minor_units} S:{inv.sgst_minor_units} I:{inv.igst_minor_units}
                  </td>
                  <td className="mono">{inv.currency} {(inv.total_minor_units / 100).toFixed(2)}</td>
                  <td className="mono">{inv.issued_at.slice(0, 10)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
};
