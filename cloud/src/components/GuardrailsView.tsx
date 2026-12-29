import React, { useEffect, useState } from "react";
import { Check, ShieldCheck } from "lucide-react";

export type PiiPresetId = "dpdp" | "gdpr" | "hipaa" | "all";
export type PiiModeId = "mask" | "refuse";

export interface GuardrailsViewProps {
  initialPreset: string;
  initialMode: string;
  initialDailyCapUsd: string;
  initialLoopHealing: boolean;
  busy: boolean;
  onSave: (input: {
    pii_mode: PiiModeId;
    pii_preset: PiiPresetId;
    dailyCapUsd: string;
    loopHealing: boolean;
  }) => Promise<void> | void;
  onOpenProjects: () => void;
}

const PRESETS: Array<{
  id: PiiPresetId;
  title: string;
  description: string;
}> = [
  {
    id: "dpdp",
    title: "India DPDP",
    description: "Aadhaar, PAN, Indian phone numbers & personal identifiers.",
  },
  {
    id: "gdpr",
    title: "EU GDPR",
    description: "EU emails, IBANs, national IDs, IP addresses & personal data.",
  },
  {
    id: "hipaa",
    title: "US HIPAA",
    description: "SSNs, MRNs, patient names & clinical PHI.",
  },
  {
    id: "all",
    title: "Strict All",
    description: "Combines DPDP, GDPR, HIPAA + API keys & private credentials.",
  },
];

const CAP_PRESETS = [
  { label: "No cap", value: "" },
  { label: "$10", value: "10" },
  { label: "$25", value: "25" },
  { label: "$100", value: "100" },
];

function normalizePreset(v: string): PiiPresetId {
  const s = v.toLowerCase();
  if (s === "gdpr" || s === "hipaa" || s === "all" || s === "dpdp") return s;
  return "dpdp";
}

function normalizeMode(v: string): PiiModeId {
  return v.toLowerCase() === "refuse" || v.toLowerCase() === "block" ? "refuse" : "mask";
}

export const GuardrailsView: React.FC<GuardrailsViewProps> = ({
  initialPreset,
  initialMode,
  initialDailyCapUsd,
  initialLoopHealing,
  busy,
  onSave,
  onOpenProjects,
}) => {
  const [preset, setPreset] = useState<PiiPresetId>(() => normalizePreset(initialPreset));
  const [mode, setMode] = useState<PiiModeId>(() => normalizeMode(initialMode));
  const [dailyCap, setDailyCap] = useState(initialDailyCapUsd);
  const [loopHealing, setLoopHealing] = useState(initialLoopHealing);
  const [savedNotice, setSavedNotice] = useState(false);

  useEffect(() => {
    setPreset(normalizePreset(initialPreset));
  }, [initialPreset]);

  useEffect(() => {
    setMode(normalizeMode(initialMode));
  }, [initialMode]);

  useEffect(() => {
    setDailyCap(initialDailyCapUsd);
  }, [initialDailyCapUsd]);

  useEffect(() => {
    setLoopHealing(initialLoopHealing);
  }, [initialLoopHealing]);

  const activePresetTitle = PRESETS.find((p) => p.id === preset)?.title ?? "India DPDP";
  const isDirty =
    preset !== normalizePreset(initialPreset) ||
    mode !== normalizeMode(initialMode) ||
    dailyCap.trim() !== initialDailyCapUsd.trim() ||
    loopHealing !== initialLoopHealing;

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setSavedNotice(false);
    await onSave({
      pii_mode: mode,
      pii_preset: preset,
      dailyCapUsd: dailyCap.trim(),
      loopHealing,
    });
    setSavedNotice(true);
    window.setTimeout(() => setSavedNotice(false), 2600);
  };

  return (
    <form onSubmit={handleSubmit} style={{ display: "grid", gap: 20 }}>
      {/* Clean Header */}
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-end", gap: 12, flexWrap: "wrap" }}>
        <div>
          <h1 style={{ margin: 0, fontSize: "1.55rem", fontWeight: 650, letterSpacing: "-0.02em", color: "var(--ink-primary)" }}>
            Guardrails
          </h1>
          <p style={{ margin: "6px 0 0", fontSize: 13.5, color: "var(--ink-secondary)" }}>
            Enforce compliance redaction, hard daily spend caps, and loop self-healing before inference leaves the kernel.
          </p>
        </div>

        <span
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: 6,
            padding: "5px 11px",
            borderRadius: 999,
            fontSize: 12,
            fontWeight: 500,
            color: "var(--accent-brand)",
            background: "rgba(229, 169, 92, 0.12)",
            border: "1px solid rgba(229, 169, 92, 0.3)",
          }}
        >
          <ShieldCheck size={13} aria-hidden="true" />
          Active: {activePresetTitle} · {mode === "refuse" ? "Block" : "Mask"}
        </span>
      </div>

      {/* 4 Selectable 2x2 Compliance Cards */}
      <section className="acct-card" style={{ padding: "20px 22px", display: "grid", gap: 14 }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
            Compliance preset
          </h2>
          <p style={{ margin: "4px 0 0", fontSize: 12.5, color: "var(--ink-muted)" }}>
            Choose which sensitive identifiers are detected on inbound prompts and outbound streams.
          </p>
        </div>

        <div
          role="radiogroup"
          aria-label="Compliance preset"
          style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(240px, 1fr))", gap: 10 }}
        >
          {PRESETS.map((p) => {
            const active = preset === p.id;
            return (
              <button
                key={p.id}
                type="button"
                role="radio"
                aria-checked={active}
                disabled={busy}
                onClick={() => {
                  setPreset(p.id);
                  setSavedNotice(false);
                }}
                style={{
                  textAlign: "left",
                  padding: "14px 16px",
                  borderRadius: 10,
                  background: active ? "var(--accent-brand-soft)" : "var(--bg-elevated)",
                  border: active
                    ? "1px solid var(--accent-brand)"
                    : "1px solid rgba(244, 234, 213, 0.1)",
                  cursor: busy ? "not-allowed" : "pointer",
                  display: "grid",
                  gap: 6,
                  transition: "border-color 140ms ease, background-color 140ms ease",
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                  <span style={{ fontSize: 14, fontWeight: 600, color: "var(--ink-primary)" }}>
                    {p.title}
                  </span>
                  {active && (
                    <span
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 4,
                        fontSize: 11,
                        fontWeight: 600,
                        color: "var(--accent-brand)",
                      }}
                    >
                      <Check size={13} aria-hidden="true" /> Selected
                    </span>
                  )}
                </div>
                <span style={{ fontSize: 12.5, color: "var(--ink-secondary)", lineHeight: 1.45 }}>
                  {p.description}
                </span>
              </button>
            );
          })}
        </div>
      </section>

      {/* Enforcement Mode & Spend Controls */}
      <section className="acct-card" style={{ padding: "20px 22px", display: "grid", gap: 18 }}>
        <div style={{ display: "grid", gap: 8 }}>
          <div style={{ fontSize: 13.5, fontWeight: 600, color: "var(--ink-primary)" }}>
            Enforcement mode
          </div>
          <div className="dash-seg-group" role="radiogroup" aria-label="Enforcement mode" style={{ width: "fit-content" }}>
            <button
              type="button"
              role="radio"
              aria-checked={mode === "mask"}
              className={`dash-seg-btn ${mode === "mask" ? "is-active" : ""}`}
              onClick={() => {
                setMode("mask");
                setSavedNotice(false);
              }}
            >
              Mask sensitive data (Recommended)
            </button>
            <button
              type="button"
              role="radio"
              aria-checked={mode === "refuse"}
              className={`dash-seg-btn ${mode === "refuse" ? "is-active" : ""}`}
              onClick={() => {
                setMode("refuse");
                setSavedNotice(false);
              }}
            >
              Block request
            </button>
          </div>
          <p style={{ margin: 0, fontSize: 12.5, color: "var(--ink-muted)" }}>
            {mode === "mask"
              ? "Detected PII is tokenized before calling upstream providers and restored safely on exit."
              : "Requests containing detected PII are rejected immediately with HTTP 422 before calling any provider."}
          </p>
        </div>

        <div style={{ height: 1, background: "var(--border-hairline)" }} />

        <div style={{ display: "grid", gap: 8 }}>
          <label htmlFor="gr-daily-cap" style={{ fontSize: 13.5, fontWeight: 600, color: "var(--ink-primary)" }}>
            Daily spend cap (USD)
          </label>
          <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
            <div style={{ position: "relative", display: "inline-flex", alignItems: "center" }}>
              <span
                className="mono"
                style={{ position: "absolute", left: 10, color: "var(--ink-muted)", fontSize: 13, pointerEvents: "none" }}
              >
                $
              </span>
              <input
                id="gr-daily-cap"
                type="number"
                min="0"
                step="any"
                className="input mono"
                placeholder="Uncapped"
                value={dailyCap}
                onChange={(e) => {
                  setDailyCap(e.target.value);
                  setSavedNotice(false);
                }}
                style={{ width: 132, minHeight: 36, paddingLeft: 24, fontSize: 13 }}
              />
            </div>
            <div className="dash-seg-group" role="group" aria-label="Quick daily cap presets">
              {CAP_PRESETS.map((c) => (
                <button
                  key={c.label}
                  type="button"
                  className={`dash-seg-btn ${dailyCap.trim() === c.value ? "is-active" : ""}`}
                  onClick={() => {
                    setDailyCap(c.value);
                    setSavedNotice(false);
                  }}
                >
                  {c.label}
                </button>
              ))}
            </div>
          </div>
          <p style={{ margin: 0, fontSize: 12.5, color: "var(--ink-muted)" }}>
            Requests stop cleanly with zero overshoot once daily workspace spend hits this ceiling.
          </p>
        </div>

        <div style={{ height: 1, background: "var(--border-hairline)" }} />

        <label style={{ display: "flex", alignItems: "flex-start", gap: 10, cursor: "pointer" }}>
          <input
            type="checkbox"
            checked={loopHealing}
            onChange={(e) => {
              setLoopHealing(e.target.checked);
              setSavedNotice(false);
            }}
            style={{ marginTop: 3, accentColor: "var(--accent-brand)" }}
          />
          <div>
            <div style={{ fontSize: 13.5, fontWeight: 600, color: "var(--ink-primary)" }}>
              4-tier loop self-healing
            </div>
            <div style={{ fontSize: 12.5, color: "var(--ink-muted)", marginTop: 2 }}>
              Detects repeated identical tool/LLM bursts, nudges oscillating agents, and pauses runaway loops to protect your credits.
            </div>
          </div>
        </label>

        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            flexWrap: "wrap",
            gap: 12,
            paddingTop: 8,
            borderTop: "1px solid var(--border-hairline)",
          }}
        >
          <button
            type="button"
            className="proj-inline-link"
            onClick={onOpenProjects}
          >
            Configure per-project overrides
          </button>

          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            {isDirty && !savedNotice && (
              <span style={{ fontSize: 12, color: "var(--accent-brand)" }}>Unsaved changes</span>
            )}
            {savedNotice && (
              <span style={{ fontSize: 12, color: "var(--status-ok)", display: "inline-flex", alignItems: "center", gap: 4 }}>
                <Check size={13} /> Saved
              </span>
            )}
            <button type="submit" className="btn btn-primary" disabled={busy} style={{ minHeight: 36, fontSize: 13 }}>
              {busy ? "Saving…" : "Save guardrails"}
            </button>
          </div>
        </div>
      </section>
    </form>
  );
};
