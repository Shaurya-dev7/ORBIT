import React, { useCallback, useEffect, useState } from "react";
import { Download, Plus, RefreshCw, Trash2 } from "lucide-react";
import { AdminApiClient, formatUsdCompact } from "../lib/api";
import { buildAdminExportPath, formatBps, parseStrictNumber } from "../lib/format";
import type {
  AdminCouponsListResponse,
  CouponDto,
  CouponRedemptionDto,
  CouponRedemptionsListResponse,
  CreditPackDto,
  ListCreditPacksResponse,
  ListTenantNoticesResponse,
  TenantNoticeDto,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";

interface Props {
  api: AdminApiClient;
  onConfirm: (action: PendingConfirmAction) => void;
  breakGlassReadonly: boolean;
}

const EXPORT_DATASETS = [
  "tenants",
  "members",
  "support_tickets",
  "errors",
  "rate_limits",
  "coupons",
  "coupon_redemptions",
  "audit_log",
  "cohort_emails",
];

export const CouponsView: React.FC<Props> = ({
  api,
  onConfirm,
  breakGlassReadonly,
}) => {
  const [subTab, setSubTab] = useState<"coupons" | "packs" | "notices" | "exports">("coupons");
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [toast, setToast] = useState<string | null>(null);

  // Coupons state
  const [coupons, setCoupons] = useState<CouponDto[]>([]);
  const [redemptions, setRedemptions] = useState<CouponRedemptionDto[] | null>(null);
  const [redemptionsCode, setRedemptionsCode] = useState("");
  const [cpnCode, setCpnCode] = useState("");
  const [cpnDesc, setCpnDesc] = useState("");
  const [cpnKind, setCpnKind] = useState("fixed_credit");
  const [cpnUsd, setCpnUsd] = useState("5.00");
  const [cpnBps, setCpnBps] = useState("1000");
  const [cpnMax, setCpnMax] = useState("");
  const [cpnPerTenant, setCpnPerTenant] = useState("1");

  // Credit packs state
  const [packs, setPacks] = useState<CreditPackDto[]>([]);
  const [packCurrency, setPackCurrency] = useState<"USD" | "INR">("USD");
  const [packLabel, setPackLabel] = useState("");
  const [packMinor, setPackMinor] = useState("1000");
  const [packCreditUsd, setPackCreditUsd] = useState("10.00");
  const [packBonusBps, setPackBonusBps] = useState("0");
  const [packBadge, setPackBadge] = useState("");

  // Notices state
  const [notices, setNotices] = useState<TenantNoticeDto[]>([]);
  const [ntcScope, setNtcScope] = useState("all");
  const [ntcTenant, setNtcTenant] = useState("");
  const [ntcLevel, setNtcLevel] = useState("info");
  const [ntcTitle, setNtcTitle] = useState("");
  const [ntcMessage, setNtcMessage] = useState("");
  const [ntcCtaLabel, setNtcCtaLabel] = useState("");
  const [ntcCtaUrl, setNtcCtaUrl] = useState("");

  // Exports
  const [exportCohort, setExportCohort] = useState("all");

  const loadAll = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const [c, p, n] = await Promise.all([
        api.get<AdminCouponsListResponse>("/api/admin/coupons?limit=100"),
        api.get<ListCreditPacksResponse>("/api/admin/credit-packs"),
        api.get<ListTenantNoticesResponse>("/api/admin/notices"),
      ]);
      setCoupons(c.coupons ?? []);
      setPacks(p.packs ?? []);
      setNotices(n.notices ?? []);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load growth data");
    } finally {
      setLoading(false);
    }
  }, [api]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const createCoupon = () => {
    const perTenant = parseStrictNumber(cpnPerTenant, { min: 1, max: 1000, integer: true, label: "Per-tenant limit" });
    if (!perTenant.ok) return setErr(perTenant.error);
    let creditNano = 0;
    let bonusBps = 0;
    let discountBps = 0;
    if (cpnKind === "fixed_credit") {
      const u = parseStrictNumber(cpnUsd, { min: 0.01, max: 10000, label: "Credit USD" });
      if (!u.ok) return setErr(u.error);
      creditNano = Math.round(u.value * 1_000_000_000);
    } else if (cpnKind === "topup_bonus_bps") {
      const b = parseStrictNumber(cpnBps, { min: 1, max: 10000, integer: true, label: "Bonus bps" });
      if (!b.ok) return setErr(b.error);
      bonusBps = b.value;
    } else {
      const d = parseStrictNumber(cpnBps, { min: 1, max: 9000, integer: true, label: "Discount bps" });
      if (!d.ok) return setErr(d.error);
      discountBps = d.value;
    }
    let maxRedemptions: number | undefined;
    if (cpnMax.trim()) {
      const m = parseStrictNumber(cpnMax, { min: 1, max: 1000000, integer: true, label: "Max redemptions" });
      if (!m.ok) return setErr(m.error);
      maxRedemptions = m.value;
    }
    onConfirm({
      title: `Create coupon ${cpnCode.trim().toUpperCase()}`,
      description: `Kind: ${cpnKind}. This coupon becomes immediately usable if active.`,
      submitLabel: "Create Coupon",
      onConfirm: async (reason) => {
        await api.post(
          "/api/admin/coupons",
          {
            code: cpnCode.trim(),
            description: cpnDesc.trim(),
            kind: cpnKind,
            credit_amount_nano_usd: creditNano,
            bonus_bps: bonusBps,
            discount_bps: discountBps,
            max_redemptions: maxRedemptions,
            per_tenant_limit: perTenant.value,
            active: true,
          },
          reason,
        );
        setCpnCode("");
        setCpnDesc("");
        setToast("Coupon created.");
        await loadAll();
      },
    });
  };

  const viewRedemptions = async (c: CouponDto) => {
    try {
      const r = await api.get<CouponRedemptionsListResponse>(
        `/api/admin/coupons/${encodeURIComponent(c.coupon_id)}/redemptions`,
      );
      setRedemptionsCode(c.code);
      setRedemptions(r.redemptions ?? []);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load redemptions");
    }
  };

  const createPack = () => {
    const minor = parseStrictNumber(packMinor, { min: 1, integer: true, label: "Amount minor units" });
    if (!minor.ok) return setErr(minor.error);
    const credit = parseStrictNumber(packCreditUsd, { min: 0.01, label: "Credit value USD" });
    if (!credit.ok) return setErr(credit.error);
    const bonus = parseStrictNumber(packBonusBps, { min: 0, max: 10000, integer: true, label: "Bonus bps" });
    if (!bonus.ok) return setErr(bonus.error);
    onConfirm({
      title: `Create ${packCurrency} credit pack`,
      description: `${packLabel.trim()} (${minor.value} minor units -> $${credit.value.toFixed(2)})`,
      submitLabel: "Create Pack",
      onConfirm: async (reason) => {
        await api.post(
          "/api/admin/credit-packs",
          {
            currency: packCurrency,
            label: packLabel.trim(),
            amount_minor: minor.value,
            credit_value_nano_usd: Math.round(credit.value * 1_000_000_000),
            bonus_bps: bonus.value,
            badge_text: packBadge.trim(),
            sort_order: packs.length + 1,
            active: true,
          },
          reason,
        );
        setPackLabel("");
        setPackBadge("");
        setToast("Credit pack created.");
        await loadAll();
      },
    });
  };

  const createNotice = () => {
    if (!ntcTitle.trim() || !ntcMessage.trim()) {
      return setErr("Notice title and message are required.");
    }
    onConfirm({
      title: "Publish Targeted Notice",
      description: `Scope: ${ntcScope}${ntcTenant.trim() ? ` (${ntcTenant.trim()})` : ""} · Level: ${ntcLevel}`,
      submitLabel: "Publish Notice",
      onConfirm: async (reason) => {
        await api.post(
          "/api/admin/notices",
          {
            target_scope: ntcScope,
            target_tenant_id: ntcScope === "tenant" ? ntcTenant.trim() : undefined,
            level: ntcLevel,
            title: ntcTitle.trim(),
            message: ntcMessage.trim(),
            cta_label: ntcCtaLabel.trim() || undefined,
            cta_url: ntcCtaUrl.trim() || undefined,
            active: true,
          },
          reason,
        );
        setNtcTitle("");
        setNtcMessage("");
        setToast("Targeted notice created.");
        await loadAll();
      },
    });
  };

  const downloadDataset = async (dataset: string) => {
    try {
      const path = buildAdminExportPath(dataset, {
        cohort: dataset === "cohort_emails" ? exportCohort : undefined,
        limit: 1000,
      });
      await api.downloadText(path, `orbit-${dataset}.csv`);
      setToast(`Exported orbit-${dataset}.csv`);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "CSV export failed");
    }
  };

  return (
    <div style={{ display: "grid", gap: 16 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10 }}>
        <div>
          <h1 style={{ margin: 0, fontSize: 19, fontWeight: 700 }}>Coupons & Growth</h1>
          <div style={{ fontSize: 12, color: "var(--text-muted)", marginTop: 2 }}>
            Promo codes, server-authoritative INR/USD credit packs, targeted customer notices & audited CSV exports.
          </div>
        </div>
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          {(["coupons", "packs", "notices", "exports"] as const).map((t) => (
            <button key={t} type="button" className={`btn ${subTab === t ? "btn-primary" : ""}`} onClick={() => setSubTab(t)}>
              {t === "coupons" ? `Coupons (${coupons.length})` : t === "packs" ? `Credit Packs (${packs.length})` : t === "notices" ? `Notices (${notices.length})` : "CSV Exports"}
            </button>
          ))}
          <button type="button" className="btn" disabled={loading} onClick={() => void loadAll()}>
            <RefreshCw size={14} /> Refresh
          </button>
        </div>
      </div>

      {err ? <div className="banner banner-error">{err}</div> : null}
      {toast ? <div className="banner banner-ok">{toast}</div> : null}

      {subTab === "coupons" ? (
        <>
          <div className="card" style={{ padding: 14, display: "grid", gap: 10 }}>
            <div style={{ fontSize: 13, fontWeight: 600 }}>Create Promo Coupon</div>
            <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(150px, 1fr))", gap: 8 }}>
              <input className="input mono" placeholder="CODE (e.g. LAUNCH5)" value={cpnCode} onChange={(e) => setCpnCode(e.target.value)} />
              <select className="input" value={cpnKind} onChange={(e) => setCpnKind(e.target.value)}>
                <option value="fixed_credit">fixed_credit ($)</option>
                <option value="topup_bonus_bps">topup_bonus_bps</option>
                <option value="checkout_discount_bps">checkout_discount_bps</option>
              </select>
              {cpnKind === "fixed_credit" ? (
                <input className="input mono" placeholder="Credit USD" value={cpnUsd} onChange={(e) => setCpnUsd(e.target.value)} />
              ) : (
                <input className="input mono" placeholder="bps (1000=10%)" value={cpnBps} onChange={(e) => setCpnBps(e.target.value)} />
              )}
              <input className="input mono" placeholder="Max uses (optional)" value={cpnMax} onChange={(e) => setCpnMax(e.target.value)} />
              <input className="input mono" placeholder="Per tenant limit" value={cpnPerTenant} onChange={(e) => setCpnPerTenant(e.target.value)} />
              <input className="input" placeholder="Description" value={cpnDesc} onChange={(e) => setCpnDesc(e.target.value)} />
            </div>
            <div>
              <button type="button" className="btn btn-primary" disabled={breakGlassReadonly || !cpnCode.trim()} onClick={createCoupon}>
                <Plus size={14} /> Create Coupon
              </button>
            </div>
          </div>

          <div className="card" style={{ padding: 14 }}>
            <div className="table-wrap">
              <table className="table">
                <thead>
                  <tr>
                    <th>Code</th>
                    <th>Kind</th>
                    <th>Value</th>
                    <th>Used / Limit</th>
                    <th>Active</th>
                    <th>Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {coupons.map((c) => (
                    <tr key={c.coupon_id}>
                      <td className="mono" style={{ fontWeight: 600 }}>{c.code}</td>
                      <td className="mono">{c.kind}</td>
                      <td className="mono">
                        {c.kind === "fixed_credit"
                          ? formatUsdCompact(c.credit_amount_nano_usd)
                          : c.kind === "topup_bonus_bps"
                            ? `+${formatBps(c.bonus_bps)}`
                            : `-${formatBps(c.discount_bps)}`}
                      </td>
                      <td className="mono">{c.redeemed_count} / {c.max_redemptions ?? "∞"}</td>
                      <td><span className={`badge ${c.active ? "badge-ok" : ""}`}>{c.active ? "active" : "paused"}</span></td>
                      <td style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
                        <button type="button" className="btn" style={{ padding: "3px 7px", fontSize: 11 }} onClick={() => void viewRedemptions(c)}>
                          Redemptions
                        </button>
                        <button
                          type="button"
                          className="btn"
                          style={{ padding: "3px 7px", fontSize: 11 }}
                          disabled={breakGlassReadonly}
                          onClick={() =>
                            onConfirm({
                              title: `${c.active ? "Pause" : "Activate"} ${c.code}`,
                              description: `Toggle active status for coupon ${c.code}.`,
                              submitLabel: c.active ? "Pause" : "Activate",
                              onConfirm: async (reason) => {
                                await api.patch(`/api/admin/coupons/${encodeURIComponent(c.coupon_id)}`, { active: !c.active }, reason);
                                await loadAll();
                              },
                            })
                          }
                        >
                          {c.active ? "Pause" : "Activate"}
                        </button>
                        <button
                          type="button"
                          className="btn btn-danger"
                          style={{ padding: "3px 7px", fontSize: 11 }}
                          disabled={breakGlassReadonly}
                          onClick={() =>
                            onConfirm({
                              title: `Delete coupon ${c.code}`,
                              description: "Remove this promo coupon from the active catalog.",
                              submitLabel: "Delete",
                              danger: true,
                              onConfirm: async (reason) => {
                                await api.delete(`/api/admin/coupons/${encodeURIComponent(c.coupon_id)}`, reason);
                                await loadAll();
                              },
                            })
                          }
                        >
                          <Trash2 size={11} />
                        </button>
                      </td>
                    </tr>
                  ))}
                  {coupons.length === 0 ? (
                    <tr><td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>No coupons created yet.</td></tr>
                  ) : null}
                </tbody>
              </table>
            </div>
          </div>
        </>
      ) : null}

      {subTab === "packs" ? (
        <>
          <div className="card" style={{ padding: 14, display: "grid", gap: 10 }}>
            <div style={{ fontSize: 13, fontWeight: 600 }}>Create Credit Pack</div>
            <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(140px, 1fr))", gap: 8 }}>
              <select className="input" value={packCurrency} onChange={(e) => setPackCurrency(e.target.value as "USD" | "INR")}>
                <option value="USD">USD</option>
                <option value="INR">INR</option>
              </select>
              <input className="input" placeholder="Label (e.g. $25 Starter)" value={packLabel} onChange={(e) => setPackLabel(e.target.value)} />
              <input className="input mono" placeholder="Amount minor (cents/paise)" value={packMinor} onChange={(e) => setPackMinor(e.target.value)} />
              <input className="input mono" placeholder="Credit USD" value={packCreditUsd} onChange={(e) => setPackCreditUsd(e.target.value)} />
              <input className="input mono" placeholder="Bonus bps" value={packBonusBps} onChange={(e) => setPackBonusBps(e.target.value)} />
              <input className="input" placeholder="Badge text" value={packBadge} onChange={(e) => setPackBadge(e.target.value)} />
            </div>
            <div>
              <button type="button" className="btn btn-primary" disabled={breakGlassReadonly || !packLabel.trim()} onClick={createPack}>
                <Plus size={14} /> Add Credit Pack
              </button>
            </div>
          </div>
          <div className="card" style={{ padding: 14 }}>
            <div className="table-wrap">
              <table className="table">
                <thead>
                  <tr><th>Currency</th><th>Label</th><th>Minor Units</th><th>Credit Value</th><th>Bonus</th><th>Status</th><th>Action</th></tr>
                </thead>
                <tbody>
                  {packs.map((p) => (
                    <tr key={p.pack_id}>
                      <td className="mono">{p.currency}</td>
                      <td>{p.label}</td>
                      <td className="mono">{p.amount_minor}</td>
                      <td className="mono">{formatUsdCompact(p.credit_value_nano_usd)}</td>
                      <td className="mono">{formatBps(p.bonus_bps)}</td>
                      <td><span className={`badge ${p.active ? "badge-ok" : ""}`}>{p.active ? "active" : "hidden"}</span></td>
                      <td>
                        <button
                          type="button"
                          className="btn"
                          style={{ padding: "3px 7px", fontSize: 11 }}
                          disabled={breakGlassReadonly}
                          onClick={() =>
                            onConfirm({
                              title: `${p.active ? "Hide" : "Enable"} pack ${p.label}`,
                              description: "Toggle visibility on public pricing & checkout.",
                              submitLabel: p.active ? "Hide" : "Enable",
                              onConfirm: async (reason) => {
                                await api.patch(`/api/admin/credit-packs/${encodeURIComponent(p.pack_id)}`, { active: !p.active }, reason);
                                await loadAll();
                              },
                            })
                          }
                        >
                          {p.active ? "Hide" : "Enable"}
                        </button>
                      </td>
                    </tr>
                  ))}
                  {packs.length === 0 ? (
                    <tr><td colSpan={7} style={{ textAlign: "center", color: "var(--text-muted)", padding: 18 }}>No credit packs configured.</td></tr>
                  ) : null}
                </tbody>
              </table>
            </div>
          </div>
        </>
      ) : null}

      {subTab === "notices" ? (
        <>
          <div className="card" style={{ padding: 14, display: "grid", gap: 10 }}>
            <div style={{ fontSize: 13, fontWeight: 600 }}>Publish Targeted Tenant Notice</div>
            <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(150px, 1fr))", gap: 8 }}>
              <select className="input" value={ntcScope} onChange={(e) => setNtcScope(e.target.value)}>
                <option value="all">All Tenants</option>
                <option value="tenant">Specific Tenant</option>
                <option value="low_balance">Low Balance Cohort</option>
                <option value="suspended">Suspended Cohort</option>
              </select>
              {ntcScope === "tenant" ? (
                <input className="input mono" placeholder="target tenant_id" value={ntcTenant} onChange={(e) => setNtcTenant(e.target.value)} />
              ) : null}
              <select className="input" value={ntcLevel} onChange={(e) => setNtcLevel(e.target.value)}>
                <option value="info">info</option>
                <option value="success">success</option>
                <option value="warning">warning</option>
                <option value="critical">critical</option>
              </select>
              <input className="input" placeholder="Title" value={ntcTitle} onChange={(e) => setNtcTitle(e.target.value)} />
              <input className="input" placeholder="CTA label (optional)" value={ntcCtaLabel} onChange={(e) => setNtcCtaLabel(e.target.value)} />
              <input className="input" placeholder="CTA URL (https:// or /...)" value={ntcCtaUrl} onChange={(e) => setNtcCtaUrl(e.target.value)} />
            </div>
            <textarea className="input" rows={2} placeholder="Message shown in customer Cloud console…" value={ntcMessage} onChange={(e) => setNtcMessage(e.target.value)} />
            <div>
              <button type="button" className="btn btn-primary" disabled={breakGlassReadonly} onClick={createNotice}>
                <Plus size={14} /> Publish Notice
              </button>
            </div>
          </div>
          <div className="card" style={{ padding: 14, display: "grid", gap: 8 }}>
            {notices.map((n) => (
              <div key={n.notice_id} className="card" style={{ padding: 10, display: "flex", justifyContent: "space-between", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
                <div>
                  <div style={{ fontWeight: 600, fontSize: 13 }}>{n.title} <span className="badge">{n.level}</span> <span className="badge">{n.target_scope}{n.target_tenant_id ? `:${n.target_tenant_id}` : ""}</span></div>
                  <div style={{ fontSize: 12, color: "var(--text-muted)" }}>{n.message}</div>
                </div>
                <button
                  type="button"
                  className="btn"
                  disabled={breakGlassReadonly}
                  onClick={() =>
                    onConfirm({
                      title: `${n.active ? "Deactivate" : "Reactivate"} notice`,
                      description: n.title,
                      submitLabel: n.active ? "Deactivate" : "Reactivate",
                      onConfirm: async (reason) => {
                        await api.patch(`/api/admin/notices/${encodeURIComponent(n.notice_id)}`, { active: !n.active }, reason);
                        await loadAll();
                      },
                    })
                  }
                >
                  {n.active ? "Deactivate" : "Activate"}
                </button>
              </div>
            ))}
            {notices.length === 0 ? <div style={{ color: "var(--text-muted)", fontSize: 12 }}>No notices created yet.</div> : null}
          </div>
        </>
      ) : null}

      {subTab === "exports" ? (
        <div className="card" style={{ padding: 16, display: "grid", gap: 12 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
            <div style={{ fontSize: 13, fontWeight: 600 }}>Audited Formula-Safe CSV & Cohort Exports</div>
            <select className="input" style={{ width: 170 }} value={exportCohort} onChange={(e) => setExportCohort(e.target.value)}>
              <option value="all">Cohort: all</option>
              <option value="active">Cohort: active</option>
              <option value="low_balance">Cohort: low_balance</option>
              <option value="suspended">Cohort: suspended</option>
              <option value="pilot_leads">Cohort: pilot_leads</option>
              <option value="inactive_30d">Cohort: inactive_30d</option>
            </select>
          </div>
          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(190px, 1fr))", gap: 8 }}>
            {EXPORT_DATASETS.map((ds) => (
              <button key={ds} type="button" className="btn" style={{ justifyContent: "space-between" }} onClick={() => void downloadDataset(ds)}>
                <span className="mono">{ds}.csv</span>
                <Download size={13} />
              </button>
            ))}
          </div>
        </div>
      ) : null}

      {redemptions ? (
        <div className="drawer-backdrop" onClick={() => setRedemptions(null)}>
          <div className="drawer-panel" onClick={(e) => e.stopPropagation()}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <h3 style={{ margin: 0, fontSize: 15 }}>Redemptions — {redemptionsCode}</h3>
              <button type="button" className="btn" onClick={() => setRedemptions(null)}>Close</button>
            </div>
            <div style={{ marginTop: 12, display: "grid", gap: 6 }}>
              {redemptions.length === 0 ? (
                <div style={{ color: "var(--text-muted)", fontSize: 12 }}>No redemptions yet.</div>
              ) : (
                redemptions.map((r) => (
                  <div key={r.redemption_id} className="card" style={{ padding: 10, fontSize: 12 }}>
                    <div className="mono">{r.tenant_id} · {formatUsdCompact(r.credited_nano_usd)}</div>
                    <div className="mono" style={{ fontSize: 11, color: "var(--text-muted)" }}>{r.redeemed_by} · {r.redeemed_at}</div>
                  </div>
                ))
              )}
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
};
