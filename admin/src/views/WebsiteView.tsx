import React, { useCallback, useEffect, useState } from "react";
import {
  AlertTriangle,
  ArrowRight,
  Check,
  Copy,
  Globe,
  Megaphone,
  RefreshCw,
  Rocket,
  Wrench,
} from "lucide-react";
import { AdminApiClient } from "../lib/api";
import { CmsMediaStatusPanel } from "../components/CmsMediaStatusPanel";
import type {
  PlatformSettingsDto,
  SiteDeployStatusResponse,
  SiteDeployTriggerResponse,
  ViewId,
} from "../lib/types";
import type { PendingConfirmAction } from "../components/ConfirmActionModal";

interface Props {
  api: AdminApiClient;
  breakGlassActive?: boolean;
  onConfirm: (action: PendingConfirmAction) => void;
  onNavigate: (view: ViewId) => void;
}

const SIGNUP_MODES: Array<{
  id: "open" | "waitlist" | "invite_only";
  label: string;
  desc: string;
}> = [
  {
    id: "open",
    label: "Open Signup",
    desc: "Anyone can register a new workspace immediately on cloud/ and site/ CTAs.",
  },
  {
    id: "waitlist",
    label: "Waitlist Mode",
    desc: "Marketing CTAs switch to Join Waitlist and direct prospects to /contact/.",
  },
  {
    id: "invite_only",
    label: "Invite Only",
    desc: "Locks public onboarding to Request Invite & admin-provisioned pilot tenants.",
  },
];

const STATUS_OVERRIDES: Array<{ id: string; label: string }> = [
  { id: "auto", label: "auto (live telemetry)" },
  { id: "operational", label: "operational" },
  { id: "degraded", label: "degraded" },
  { id: "maintenance", label: "maintenance" },
];

export const WebsiteView: React.FC<Props> = ({
  api,
  breakGlassActive = false,
  onConfirm,
  onNavigate,
}) => {
  const [settings, setSettings] = useState<PlatformSettingsDto | null>(null);
  const [deployStatus, setDeployStatus] = useState<SiteDeployStatusResponse | null>(null);
  const [lastDeploy, setLastDeploy] = useState<SiteDeployTriggerResponse | null>(null);

  const [signupMode, setSignupMode] = useState("open");
  const [bannerEnabled, setBannerEnabled] = useState(false);
  const [bannerLevel, setBannerLevel] = useState("info");
  const [bannerMessage, setBannerMessage] = useState("");
  const [bannerCtaLabel, setBannerCtaLabel] = useState("");
  const [bannerCtaUrl, setBannerCtaUrl] = useState("");
  const [maintenanceMode, setMaintenanceMode] = useState(false);
  const [maintenanceMessage, setMaintenanceMessage] = useState("");
  const [statusOverride, setStatusOverride] = useState("auto");
  const [promoBadgeText, setPromoBadgeText] = useState("");

  const [copiedCmd, setCopiedCmd] = useState(false);
  const [loading, setLoading] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [savedMsg, setSavedMsg] = useState<string | null>(null);

  const load = useCallback(async () => {
    setLoading(true);
    setErr(null);
    try {
      const [sRes, dRes] = await Promise.allSettled([
        api.get<PlatformSettingsDto>("/api/admin/platform-settings"),
        api.get<SiteDeployStatusResponse>("/api/admin/site/deploy/status"),
      ]);
      if (sRes.status === "fulfilled") {
        const s = sRes.value;
        setSettings(s);
        setSignupMode(s.signup_mode);
        setBannerEnabled(Boolean(s.announcement_banner?.enabled));
        setBannerLevel(s.announcement_banner?.level ?? "info");
        setBannerMessage(s.announcement_banner?.message ?? "");
        setBannerCtaLabel(s.announcement_banner?.cta_label ?? "");
        setBannerCtaUrl(s.announcement_banner?.cta_url ?? "");
        setMaintenanceMode(Boolean(s.maintenance_mode));
        setMaintenanceMessage(s.maintenance_message ?? "");
        setStatusOverride(s.status_override ?? "auto");
        setPromoBadgeText(s.promo_badge_text ?? "");
      } else {
        setErr(
          sRes.reason instanceof Error
            ? sRes.reason.message
            : "Failed to load platform settings",
        );
      }
      if (dRes.status === "fulfilled") {
        setDeployStatus(dRes.value);
      } else {
        setDeployStatus({ site_hook_configured: false, cloud_hook_configured: false });
      }
    } finally {
      setLoading(false);
    }
  }, [api]);

  useEffect(() => {
    void load();
  }, [load]);

  const handleSave = () => {
    const turningMaintenanceOn = maintenanceMode && !settings?.maintenance_mode;
    onConfirm({
      title: turningMaintenanceOn
        ? "Enable Public Maintenance Mode"
        : "Save & Push Live to Website",
      description: turningMaintenanceOn
        ? "Displays a maintenance banner across site/ and updates /v1/public/site-config immediately (30s edge TTL)."
        : `Updates signup_mode=${signupMode}, status_override=${statusOverride}, and banner=${bannerEnabled ? "on" : "off"} live.`,
      danger: turningMaintenanceOn,
      confirmPhrase: turningMaintenanceOn ? "MAINTENANCE" : undefined,
      submitLabel: turningMaintenanceOn ? "Activate Maintenance" : "Push Live",
      onConfirm: async (reason) => {
        const updated = await api.put<PlatformSettingsDto>(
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
            maintenance_mode: maintenanceMode,
            maintenance_message: maintenanceMessage.trim(),
            status_override: statusOverride,
            promo_badge_text: promoBadgeText.trim(),
          },
          reason,
        );
        setSettings(updated);
        setSavedMsg(`Published live at ${updated.site_updated_at ?? updated.updated_at}`);
      },
    });
  };

  const triggerDeploy = (target: "site" | "cloud" | "both") => {
    onConfirm({
      title: `Trigger Cloudflare Redeploy (${target})`,
      description: `Sends an authenticated POST from the Admin Worker BFF to the configured ${target} deploy hook secret. Hook URLs never leave the server.`,
      submitLabel: `Redeploy ${target}`,
      onConfirm: async (reason) => {
        const res = await api.post<SiteDeployTriggerResponse>(
          "/api/admin/site/deploy",
          { target },
          reason,
        );
        setLastDeploy(res);
      },
    });
  };

  const previewStyle = (() => {
    if (bannerLevel === "incident") {
      return { background: "#450a0a", color: "#fecaca", borderColor: "#ef4444" };
    }
    if (bannerLevel === "warning") {
      return { background: "#422006", color: "#fef3c7", borderColor: "#f59e0b" };
    }
    if (bannerLevel === "promo") {
      return { background: "#064e3b", color: "#ecfdf5", borderColor: "#10b981" };
    }
    return { background: "#0a0d13", color: "#f4ead5", borderColor: "#6366f1" };
  })();

  const wranglerHint =
    "npx wrangler secret put SITE_DEPLOY_HOOK_URL && npx wrangler secret put CLOUD_DEPLOY_HOOK_URL";

  const copyHint = async () => {
    try {
      await navigator.clipboard.writeText(wranglerHint);
      setCopiedCmd(true);
      setTimeout(() => setCopiedCmd(false), 1800);
    } catch {
      // Clipboard may be blocked in non-HTTPS test runners
    }
  };

  const siteReady = Boolean(deployStatus?.site_hook_configured);
  const cloudReady = Boolean(deployStatus?.cloud_hook_configured);

  return (
    <div style={{ display: "grid", gap: 16 }}>
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: 10,
        }}
      >
        <div>
          <h2 style={{ margin: 0, fontSize: 18, fontWeight: 600 }}>
            Website &amp; Growth Control Room
          </h2>
          <p style={{ margin: "2px 0 0", fontSize: 12, color: "var(--text-secondary)" }}>
            Live signup gate, announcement banners, maintenance mode, status override, and Cloudflare deploy triggers.
          </p>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          {settings?.site_updated_at || settings?.updated_at ? (
            <span className="badge mono">
              Last pushed: {(settings.site_updated_at ?? settings.updated_at).slice(0, 19).replace("T", " ")}Z
            </span>
          ) : null}
          <button className="btn" onClick={() => void load()} disabled={loading}>
            <RefreshCw size={13} /> Refresh
          </button>
        </div>
      </div>

      {err ? <div className="badge badge-danger">{err}</div> : null}
      {savedMsg ? <div className="badge badge-ok">{savedMsg}</div> : null}

      <div className="card" style={{ display: "grid", gap: 12 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Globe size={15} color="var(--accent)" />
          <strong style={{ fontSize: 14 }}>Public Signup Gate (site/ &amp; cloud/)</strong>
        </div>
        <div
          style={{
            display: "grid",
            gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))",
            gap: 10,
          }}
        >
          {SIGNUP_MODES.map((m) => (
            <button
              key={m.id}
              type="button"
              className="crg-radio-card"
              aria-pressed={signupMode === m.id}
              disabled={breakGlassActive}
              onClick={() => setSignupMode(m.id)}
            >
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                <strong style={{ fontSize: 13 }}>{m.label}</strong>
                <span className={`badge mono ${signupMode === m.id ? "badge-ok" : ""}`}>
                  {m.id}
                </span>
              </div>
              <span style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
                {m.desc}
              </span>
            </button>
          ))}
        </div>
      </div>

      <div className="card" style={{ display: "grid", gap: 12 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Megaphone size={15} color="var(--warn)" />
          <strong style={{ fontSize: 14 }}>Announcement Banner &amp; Promo Pill</strong>
        </div>

        <div
          style={{
            display: "grid",
            gridTemplateColumns: "150px 1fr",
            gap: 8,
          }}
        >
          <select
            className="select"
            aria-label="Banner level"
            value={bannerLevel}
            onChange={(e) => setBannerLevel(e.target.value)}
            disabled={breakGlassActive}
          >
            <option value="info">info</option>
            <option value="warning">warning</option>
            <option value="promo">promo</option>
            <option value="incident">incident</option>
          </select>
          <input
            className="input"
            maxLength={240}
            value={bannerMessage}
            onChange={(e) => setBannerMessage(e.target.value)}
            placeholder="Announcement message shown across top of site/ (<= 240 chars)"
            disabled={breakGlassActive}
          />
        </div>

        <div
          style={{
            display: "grid",
            gridTemplateColumns: "1fr 1fr auto",
            gap: 8,
            alignItems: "center",
          }}
        >
          <input
            className="input"
            value={bannerCtaLabel}
            onChange={(e) => setBannerCtaLabel(e.target.value)}
            placeholder="Optional CTA label (e.g. Read Release Notes)"
            disabled={breakGlassActive}
          />
          <input
            className="input"
            value={bannerCtaUrl}
            onChange={(e) => setBannerCtaUrl(e.target.value)}
            placeholder="Optional CTA URL (/docs/ or https://...)"
            disabled={breakGlassActive}
          />
          <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 6, whiteSpace: "nowrap" }}>
            <input
              type="checkbox"
              checked={bannerEnabled}
              onChange={(e) => setBannerEnabled(e.target.checked)}
              disabled={breakGlassActive}
            />
            Banner Live
          </label>
        </div>

        <div style={{ display: "grid", gridTemplateColumns: "1fr 220px", gap: 8 }}>
          <div>
            <label style={{ display: "block", fontSize: 11, color: "var(--text-secondary)", marginBottom: 4 }}>
              Promo Badge Text (optional pill, ≤ 80 chars)
            </label>
            <input
              className="input"
              maxLength={80}
              value={promoBadgeText}
              onChange={(e) => setPromoBadgeText(e.target.value)}
              placeholder="e.g. v1.1 GA · 50% Pilot Credits"
              disabled={breakGlassActive}
            />
          </div>
          <div>
            <label style={{ display: "block", fontSize: 11, color: "var(--text-secondary)", marginBottom: 4 }}>
              Public Status Override
            </label>
            <select
              className="select"
              value={statusOverride}
              onChange={(e) => setStatusOverride(e.target.value)}
              disabled={breakGlassActive}
            >
              {STATUS_OVERRIDES.map((o) => (
                <option key={o.id} value={o.id}>
                  {o.label}
                </option>
              ))}
            </select>
          </div>
        </div>

        {bannerEnabled && bannerMessage.trim() ? (
          <div
            style={{
              ...previewStyle,
              border: `1px solid ${previewStyle.borderColor}`,
              borderRadius: 10,
              padding: "9px 14px",
              fontSize: 12,
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              gap: 10,
            }}
          >
            <span>
              <strong>Live Preview:</strong> {bannerMessage.trim()}
            </span>
            {bannerCtaLabel.trim() ? (
              <span style={{ textDecoration: "underline", fontWeight: 600 }}>
                {bannerCtaLabel.trim()}
              </span>
            ) : null}
          </div>
        ) : null}
      </div>

      <div className="card" style={{ display: "grid", gap: 10 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Wrench size={15} color="var(--down)" />
            <strong style={{ fontSize: 14 }}>Maintenance Mode</strong>
          </div>
          <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 6 }}>
            <input
              type="checkbox"
              checked={maintenanceMode}
              onChange={(e) => setMaintenanceMode(e.target.checked)}
              disabled={breakGlassActive}
            />
            {maintenanceMode ? "Scheduled / Active" : "Off"}
          </label>
        </div>
        <textarea
          className="textarea"
          rows={2}
          maxLength={500}
          value={maintenanceMessage}
          onChange={(e) => setMaintenanceMessage(e.target.value)}
          placeholder="Message shown on site/ while maintenance mode is active (<= 500 chars)."
          disabled={breakGlassActive}
        />
        {maintenanceMode && !settings?.maintenance_mode ? (
          <div className="badge badge-warn" style={{ borderRadius: 8, padding: "6px 10px" }}>
            <AlertTriangle size={12} /> Turning Maintenance Mode ON requires typing{" "}
            <span className="mono">MAINTENANCE</span> in the audit confirmation dialog.
          </div>
        ) : null}
        <div>
          <button
            type="button"
            className="btn btn-primary"
            disabled={breakGlassActive}
            onClick={handleSave}
          >
            Save &amp; Push Live to Website
          </button>
        </div>
      </div>

      <div className="card" style={{ display: "grid", gap: 12 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Rocket size={15} color="var(--accent)" />
            <strong style={{ fontSize: 14 }}>Cloudflare Remote Redeploy Triggers</strong>
          </div>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            <span className={`badge mono ${siteReady ? "badge-ok" : "badge-warn"}`}>
              SITE_HOOK: {siteReady ? "configured" : "not configured"}
            </span>
            <span className={`badge mono ${cloudReady ? "badge-ok" : "badge-warn"}`}>
              CLOUD_HOOK: {cloudReady ? "configured" : "not configured"}
            </span>
          </div>
        </div>

        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          <button
            type="button"
            className="btn"
            disabled={breakGlassActive || !siteReady}
            onClick={() => triggerDeploy("site")}
          >
            <Rocket size={12} /> Redeploy Site (site/)
          </button>
          <button
            type="button"
            className="btn"
            disabled={breakGlassActive || !cloudReady}
            onClick={() => triggerDeploy("cloud")}
          >
            <Rocket size={12} /> Redeploy Cloud (cloud/)
          </button>
          <button
            type="button"
            className="btn btn-primary"
            disabled={breakGlassActive || !siteReady || !cloudReady}
            onClick={() => triggerDeploy("both")}
          >
            <Rocket size={12} /> Redeploy Both
          </button>
        </div>

        {!siteReady || !cloudReady ? (
          <div
            style={{
              display: "flex",
              justifyContent: "space-between",
              alignItems: "center",
              gap: 10,
              flexWrap: "wrap",
              padding: "9px 12px",
              borderRadius: 10,
              background: "var(--fill)",
              border: "1px solid var(--border-hairline)",
              fontSize: 11.5,
            }}
          >
            <span className="mono" style={{ color: "var(--text-secondary)" }}>
              {wranglerHint}
            </span>
            <button type="button" className="btn" style={{ padding: "4px 9px", fontSize: 11 }} onClick={() => void copyHint()}>
              {copiedCmd ? <Check size={12} /> : <Copy size={12} />}
              {copiedCmd ? "Copied" : "Copy setup cmd"}
            </button>
          </div>
        ) : null}

        {lastDeploy ? (
          <div className="badge badge-ok mono" style={{ borderRadius: 8, padding: "7px 10px" }}>
            Triggered {lastDeploy.target} at {lastDeploy.triggered_at}:{" "}
            {lastDeploy.results.map((r) => `${r.target}=${r.status}`).join(", ")}
          </div>
        ) : null}
      </div>

      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(240px, 1fr))", gap: 12 }}>
        <button
          type="button"
          className="card card-kpi"
          onClick={() => onNavigate("billing")}
        >
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <strong style={{ fontSize: 13 }}>FX Rate, Starter Grant &amp; Gateways</strong>
            <ArrowRight size={14} color="var(--accent)" />
          </div>
          <div style={{ fontSize: 11.5, color: "var(--text-secondary)", marginTop: 4 }}>
            Jump to Treasury &amp; Replay for INR/USD conversion, Razorpay/Dodo toggles, and GST Rule 46 invoices.
          </div>
        </button>

        <button
          type="button"
          className="card card-kpi"
          onClick={() => onNavigate("enterprise")}
        >
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <strong style={{ fontSize: 13 }}>Enterprise Inbound Leads</strong>
            <ArrowRight size={14} color="var(--accent)" />
          </div>
          <div style={{ fontSize: 11.5, color: "var(--text-secondary)", marginTop: 4 }}>
            Review /contact/ waitlist &amp; enterprise VPC requests inside Enterprise &amp; Licenses.
          </div>
        </button>
      </div>

      <CmsMediaStatusPanel
        api={api}
        breakGlassActive={breakGlassActive}
        onConfirm={onConfirm}
      />
    </div>
  );
};
