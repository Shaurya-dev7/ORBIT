import React, { useCallback, useEffect, useState } from "react";
import { Download, Flag, Zap } from "lucide-react";
import { AdminApiClient } from "../lib/api";
import { parseStrictNumber } from "../lib/format";
import type {
  ListTenantFeatureFlagsResponse,
  TenantFeatureFlagDto,
  TenantRateLimitOverrideDto,
} from "../lib/types";
import type { PendingConfirmAction } from "./ConfirmActionModal";

interface Props {
  api: AdminApiClient;
  tenantId: string;
  onConfirm: (action: PendingConfirmAction) => void;
}

export const TenantV2DrawerExtras: React.FC<Props> = ({ api, tenantId, onConfirm }) => {
  const [flags, setFlags] = useState<TenantFeatureFlagDto[]>([]);
  const [newFlagKey, setNewFlagKey] = useState("");
  const [override, setOverride] = useState<TenantRateLimitOverrideDto | null>(null);
  const [rpm, setRpm] = useState("600");
  const [burst, setBurst] = useState("120");
  const [bypass, setBypass] = useState(false);
  const [ttlHours, setTtlHours] = useState("24");
  const [msg, setMsg] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);

  const load = useCallback(async () => {
    setErr(null);
    try {
      const [fl, ov] = await Promise.all([
        api.get<ListTenantFeatureFlagsResponse>(
          `/api/admin/tenants/${encodeURIComponent(tenantId)}/feature-flags`,
        ),
        api
          .get<TenantRateLimitOverrideDto>(
            `/api/admin/tenants/${encodeURIComponent(tenantId)}/rate-limit-override`,
          )
          .catch(() => null),
      ]);
      setFlags(fl.flags ?? []);
      setOverride(ov);
      if (ov?.rpm_limit) setRpm(String(ov.rpm_limit));
      if (ov?.burst_limit) setBurst(String(ov.burst_limit));
      if (ov) setBypass(Boolean(ov.bypass_rate_limit));
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Failed to load tenant flags/override");
    }
  }, [api, tenantId]);

  useEffect(() => {
    setFlags([]);
    setOverride(null);
    setMsg(null);
    void load();
  }, [load]);

  const setFlag = (key: string, enabled: boolean) => {
    onConfirm({
      title: `${enabled ? "Enable" : "Disable"} flag ${key}`,
      description: `Update feature flag "${key}" for ${tenantId}.`,
      onConfirm: async (reason) => {
        await api.put(
          `/api/admin/tenants/${encodeURIComponent(tenantId)}/feature-flags/${encodeURIComponent(key)}`,
          { enabled },
          reason,
        );
        setNewFlagKey("");
        setMsg(`Flag ${key} → ${enabled ? "ON" : "OFF"}`);
        await load();
      },
    });
  };

  const applyOverride = () => {
    const r = parseStrictNumber(rpm, { min: 1, max: 100000, integer: true, label: "RPM" });
    if (!r.ok) return setErr(r.error);
    const b = parseStrictNumber(burst, { min: 1, max: 100000, integer: true, label: "Burst" });
    if (!b.ok) return setErr(b.error);
    const t = parseStrictNumber(ttlHours, { min: 1, max: 720, integer: true, label: "TTL hours" });
    if (!t.ok) return setErr(t.error);
    const expires = new Date(Date.now() + t.value * 3600 * 1000).toISOString();
    onConfirm({
      title: `Set Surge Boost for ${tenantId}`,
      description: `RPM=${r.value}, Burst=${b.value}, bypass=${bypass}, expires ${expires}.`,
      onConfirm: async (reason) => {
        await api.put(
          `/api/admin/tenants/${encodeURIComponent(tenantId)}/rate-limit-override`,
          {
            rpm_limit: r.value,
            burst_limit: b.value,
            bypass_rate_limit: bypass,
            expires_at: expires,
          },
          reason,
        );
        setMsg("Rate-limit override saved.");
        await load();
      },
    });
  };

  const downloadBundle = async () => {
    try {
      await api.downloadText(
        `/api/admin/tenants/${encodeURIComponent(tenantId)}/diagnostic-bundle`,
        `orbit-diagnostic-${tenantId}.json`,
      );
      setMsg("Downloaded redacted diagnostic bundle JSON.");
    } catch (e) {
      setErr(e instanceof Error ? e.message : "Bundle download failed");
    }
  };

  return (
    <div style={{ display: "grid", gap: 12, borderTop: "1px solid var(--border-hairline)", paddingTop: 12 }}>
      {err ? <div className="banner banner-error">{err}</div> : null}
      {msg ? <div className="banner banner-ok">{msg}</div> : null}

      <div style={{ display: "grid", gap: 8 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12, fontWeight: 600 }}>
          <Flag size={13} color="var(--accent)" /> Per-Tenant Feature Flags
        </div>
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          <input
            className="input mono"
            style={{ flex: 1, minWidth: 140 }}
            placeholder="flag_key (e.g. beta_rag)"
            value={newFlagKey}
            onChange={(e) => setNewFlagKey(e.target.value)}
          />
          <button
            type="button"
            className="btn"
            disabled={!newFlagKey.trim()}
            onClick={() => setFlag(newFlagKey.trim(), true)}
          >
            Enable Flag
          </button>
        </div>
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          {flags.map((f) => (
            <button
              key={f.flag_key}
              type="button"
              className={`badge ${f.enabled ? "badge-ok" : ""}`}
              style={{ cursor: "pointer" }}
              onClick={() => setFlag(f.flag_key, !f.enabled)}
            >
              {f.flag_key}: {f.enabled ? "ON" : "OFF"}
            </button>
          ))}
          {flags.length === 0 ? (
            <span style={{ fontSize: 11, color: "var(--text-muted)" }}>No custom flags set.</span>
          ) : null}
        </div>
      </div>

      <div style={{ display: "grid", gap: 8 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12, fontWeight: 600 }}>
          <Zap size={13} color="var(--warn)" /> Rate-Limit Surge Boost
          {override?.active ? <span className="badge badge-ok">active</span> : null}
        </div>
        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 1fr", gap: 6 }}>
          <input className="input mono" value={rpm} onChange={(e) => setRpm(e.target.value)} placeholder="RPM" />
          <input className="input mono" value={burst} onChange={(e) => setBurst(e.target.value)} placeholder="Burst" />
          <input className="input mono" value={ttlHours} onChange={(e) => setTtlHours(e.target.value)} placeholder="TTL hrs" />
        </div>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
          <label style={{ fontSize: 11.5, display: "flex", alignItems: "center", gap: 5 }}>
            <input type="checkbox" checked={bypass} onChange={(e) => setBypass(e.target.checked)} />
            Bypass rate limit
          </label>
          <button type="button" className="btn" onClick={applyOverride}>
            Save Boost Override
          </button>
        </div>
      </div>

      <div>
        <button type="button" className="btn" onClick={() => void downloadBundle()}>
          <Download size={13} /> Download Redacted Diagnostic Bundle (JSON)
        </button>
      </div>
    </div>
  );
};
