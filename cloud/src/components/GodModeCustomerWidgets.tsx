import React, { useCallback, useEffect, useState } from "react";

export interface CloudNotice {
  notice_id: string;
  level: string;
  title: string;
  message: string;
  cta_label?: string | null;
  cta_url?: string | null;
}

export interface CloudTicket {
  ticket_id: string;
  category: string;
  severity: string;
  status: string;
  subject: string;
  resolution_note?: string | null;
  created_at: string;
}

export interface CloudApiLike {
  get: <T>(path: string) => Promise<T>;
  post: <T>(path: string, body?: unknown) => Promise<T>;
}

function safeCtaHref(raw?: string | null): string | null {
  if (!raw) return null;
  const t = raw.trim();
  if (t.startsWith("/") && !t.startsWith("//")) return t;
  if (t.toLowerCase().startsWith("https://")) return t;
  return null;
}

export const TenantNoticesBanner: React.FC<{ api: CloudApiLike }> = ({ api }) => {
  const [notices, setNotices] = useState<CloudNotice[]>([]);

  useEffect(() => {
    let active = true;
    void api
      .get<{ notices?: CloudNotice[] }>("/api/cloud/notices")
      .then((res) => {
        if (active) setNotices(res.notices ?? []);
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [api]);

  if (notices.length === 0) return null;

  return (
    <div style={{ display: "grid", gap: 6, marginBottom: 12 }}>
      {notices.map((n) => {
        const href = safeCtaHref(n.cta_url);
        return (
          <div
            key={n.notice_id}
            role="status"
            style={{
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              gap: 10,
              padding: "8px 12px",
              borderRadius: 10,
              fontSize: 12,
              border: "1px solid rgba(148,163,184,0.28)",
              background:
                n.level === "critical"
                  ? "rgba(239,68,68,0.14)"
                  : n.level === "warning"
                    ? "rgba(245,158,11,0.14)"
                    : "rgba(56,189,248,0.10)",
            }}
          >
            <div>
              <strong>{n.title}:</strong> {n.message}{" "}
              {href && n.cta_label ? (
                <a href={href} style={{ textDecoration: "underline", color: "inherit" }}>
                  {n.cta_label}
                </a>
              ) : null}
            </div>
            <button
              type="button"
              onClick={() => {
                setNotices((prev) => prev.filter((x) => x.notice_id !== n.notice_id));
                void api
                  .post(`/api/cloud/notices/${encodeURIComponent(n.notice_id)}/dismiss`, {})
                  .catch(() => undefined);
              }}
              style={{
                border: "none",
                background: "transparent",
                color: "inherit",
                cursor: "pointer",
                fontSize: 11,
                fontWeight: 600,
              }}
            >
              Dismiss
            </button>
          </div>
        );
      })}
    </div>
  );
};

export const CouponRedeemBox: React.FC<{
  api: CloudApiLike;
  onRedeemed?: (newBalanceNanoUsd: number) => void;
}> = ({ api, onRedeemed }) => {
  const [code, setCode] = useState("");
  const [preview, setPreview] = useState<{
    valid: boolean;
    bonus_credit_nano_usd?: number;
    discount_nano_usd?: number;
    reason?: string;
  } | null>(null);
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);

  const validate = async () => {
    if (!code.trim()) return;
    setBusy(true);
    setErr(null);
    setMsg(null);
    try {
      const r = await api.get<{
        valid: boolean;
        bonus_credit_nano_usd?: number;
        discount_nano_usd?: number;
        reason?: string;
      }>(`/api/cloud/coupons/validate?code=${encodeURIComponent(code.trim())}`);
      setPreview(r);
      if (!r.valid) setErr(r.reason ?? "Coupon is not eligible.");
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to validate coupon.");
    } finally {
      setBusy(false);
    }
  };

  const redeem = async () => {
    if (!code.trim()) return;
    setBusy(true);
    setErr(null);
    setMsg(null);
    try {
      const r = await api.post<{ redeemed: boolean; new_balance_nano_usd: number }>(
        "/api/cloud/coupons/redeem",
        { code: code.trim() },
      );
      setMsg(`Redeemed! New balance: $${(r.new_balance_nano_usd / 1_000_000_000).toFixed(2)}`);
      setCode("");
      setPreview(null);
      onRedeemed?.(r.new_balance_nano_usd);
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Redemption failed.");
    } finally {
      setBusy(false);
    }
  };

  return (
    <div style={{ border: "1px solid rgba(148,163,184,0.22)", borderRadius: 10, padding: 12, display: "grid", gap: 8 }}>
      <div style={{ fontSize: 12.5, fontWeight: 600 }}>Promo / Coupon Code</div>
      <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
        <input
          value={code}
          onChange={(e) => setCode(e.target.value)}
          placeholder="Enter promo code"
          style={{ flex: 1, minWidth: 160, padding: "7px 10px", borderRadius: 8, border: "1px solid rgba(148,163,184,0.3)", background: "transparent", color: "inherit", fontFamily: "monospace" }}
        />
        <button type="button" disabled={busy || !code.trim()} onClick={() => void validate()} style={{ padding: "7px 12px", borderRadius: 8, border: "1px solid rgba(148,163,184,0.3)", background: "transparent", color: "inherit", cursor: "pointer" }}>
          Check
        </button>
        <button type="button" disabled={busy || !code.trim()} onClick={() => void redeem()} style={{ padding: "7px 12px", borderRadius: 8, border: "none", background: "#0a84ff", color: "#fff", cursor: "pointer", fontWeight: 600 }}>
          Redeem
        </button>
      </div>
      {preview?.valid ? (
        <div style={{ fontSize: 11.5, color: "#30d158" }}>
          Eligible: +${((preview.bonus_credit_nano_usd ?? 0) / 1_000_000_000).toFixed(2)} credit
          {(preview.discount_nano_usd ?? 0) > 0
            ? ` / -$${((preview.discount_nano_usd ?? 0) / 1_000_000_000).toFixed(2)} discount`
            : ""}
        </div>
      ) : null}
      {err ? <div style={{ fontSize: 11.5, color: "#f87171" }}>{err}</div> : null}
      {msg ? <div style={{ fontSize: 11.5, color: "#30d158" }}>{msg}</div> : null}
    </div>
  );
};

export const SupportFeedbackModal: React.FC<{
  api: CloudApiLike;
  open: boolean;
  onClose: () => void;
}> = ({ api, open, onClose }) => {
  const [category, setCategory] = useState("bug");
  const [severity, setSeverity] = useState("normal");
  const [subject, setSubject] = useState("");
  const [description, setDescription] = useState("");
  const [tickets, setTickets] = useState<CloudTicket[]>([]);
  const [msg, setMsg] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);

  const loadTickets = useCallback(async () => {
    try {
      const r = await api.get<{ tickets?: CloudTicket[] }>("/api/cloud/support-tickets");
      setTickets(r.tickets ?? []);
    } catch {
      // ignore
    }
  }, [api]);

  useEffect(() => {
    if (open) void loadTickets();
  }, [open, loadTickets]);

  if (!open) return null;

  const submit = async () => {
    if (!subject.trim() || !description.trim()) {
      setErr("Subject and description are required.");
      return;
    }
    setErr(null);
    try {
      await api.post("/api/cloud/support-tickets", {
        category,
        severity,
        subject: subject.trim(),
        description: description.trim(),
        page_url: typeof window !== "undefined" ? window.location.pathname : "/",
      });
      setSubject("");
      setDescription("");
      setMsg("Ticket submitted.");
      await loadTickets();
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to submit ticket.");
    }
  };

  return (
    <div style={{ position: "fixed", inset: 0, zIndex: 90, background: "rgba(0,0,0,0.65)", display: "grid", placeItems: "center", padding: 16 }} onClick={onClose}>
      <div style={{ width: "100%", maxWidth: 500, background: "#111827", color: "#f3f4f6", borderRadius: 12, padding: 18, border: "1px solid rgba(148,163,184,0.25)", display: "grid", gap: 10 }} onClick={(e) => e.stopPropagation()}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
          <strong style={{ fontSize: 15 }}>Support &amp; Feedback</strong>
          <button type="button" onClick={onClose} style={{ background: "transparent", border: "none", color: "#9ca3af", cursor: "pointer" }}>Close</button>
        </div>
        {err ? <div style={{ color: "#f87171", fontSize: 12 }}>{err}</div> : null}
        {msg ? <div style={{ color: "#34d399", fontSize: 12 }}>{msg}</div> : null}
        <div style={{ display: "flex", gap: 8 }}>
          <select value={category} onChange={(e) => setCategory(e.target.value)} style={{ flex: 1, padding: 7, borderRadius: 8, background: "#0b1220", color: "#fff", border: "1px solid rgba(148,163,184,0.3)" }}>
            <option value="bug">Bug</option>
            <option value="complaint">Complaint</option>
            <option value="suggestion">Suggestion</option>
            <option value="billing">Billing</option>
          </select>
          <select value={severity} onChange={(e) => setSeverity(e.target.value)} style={{ width: 130, padding: 7, borderRadius: 8, background: "#0b1220", color: "#fff", border: "1px solid rgba(148,163,184,0.3)" }}>
            <option value="low">Low</option>
            <option value="normal">Normal</option>
            <option value="high">High</option>
            <option value="critical">Critical</option>
          </select>
        </div>
        <input value={subject} onChange={(e) => setSubject(e.target.value)} placeholder="Subject" style={{ padding: 8, borderRadius: 8, background: "#0b1220", color: "#fff", border: "1px solid rgba(148,163,184,0.3)" }} />
        <textarea value={description} onChange={(e) => setDescription(e.target.value)} rows={3} placeholder="Describe the issue or feedback…" style={{ padding: 8, borderRadius: 8, background: "#0b1220", color: "#fff", border: "1px solid rgba(148,163,184,0.3)" }} />
        <button type="button" onClick={() => void submit()} style={{ padding: "8px 14px", borderRadius: 8, border: "none", background: "#0a84ff", color: "#fff", fontWeight: 600, cursor: "pointer" }}>
          Submit Ticket
        </button>
        {tickets.length > 0 ? (
          <div style={{ borderTop: "1px solid rgba(148,163,184,0.2)", paddingTop: 10, display: "grid", gap: 6, maxHeight: 160, overflowY: "auto" }}>
            <div style={{ fontSize: 12, fontWeight: 600 }}>My Tickets</div>
            {tickets.map((t) => (
              <div key={t.ticket_id} style={{ fontSize: 11.5, padding: 8, borderRadius: 8, background: "#0b1220" }}>
                <strong>{t.subject}</strong> — <span>{t.status}</span>
                {t.resolution_note ? <div style={{ color: "#34d399", marginTop: 3 }}>Resolution: {t.resolution_note}</div> : null}
              </div>
            ))}
          </div>
        ) : null}
      </div>
    </div>
  );
};

export function useTenantFeatureFlags(api: CloudApiLike | null): Record<string, boolean> {
  const [flags, setFlags] = useState<Record<string, boolean>>({});
  useEffect(() => {
    if (!api) return;
    let active = true;
    void api
      .get<{ flags?: Array<{ flag_key: string; enabled: boolean }> }>("/api/cloud/feature-flags")
      .then((r) => {
        if (!active) return;
        const map: Record<string, boolean> = {};
        for (const f of r.flags ?? []) map[f.flag_key] = Boolean(f.enabled);
        setFlags(map);
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [api]);
  return flags;
}
