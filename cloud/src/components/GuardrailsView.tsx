import React, { useEffect, useState } from "react";
import { Check, Info, ShieldCheck, X } from "lucide-react";
import {
  COMPLIANCE_EXPLAINERS,
  COMPLIANCE_PRESETS,
  COMPLIANCE_PRESET_MAP,
  normalizePiiMode,
  normalizePiiPreset,
  type PiiModeId,
  type PiiPresetId,
} from "../lib/complianceCatalog";

export type { PiiPresetId, PiiModeId };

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

const CAP_PRESETS = [
  { label: "No cap", value: "" },
  { label: "$10", value: "10" },
  { label: "$25", value: "25" },
  { label: "$100", value: "100" },
];

export const GuardrailsView: React.FC<GuardrailsViewProps> = ({
  initialPreset,
  initialMode,
  initialDailyCapUsd,
  initialLoopHealing,
  busy,
  onSave,
  onOpenProjects,
}) => {
  const [preset, setPreset] = useState<PiiPresetId>(() => normalizePiiPreset(initialPreset));
  const [mode, setMode] = useState<PiiModeId>(() => normalizePiiMode(initialMode));
  const [dailyCap, setDailyCap] = useState(initialDailyCapUsd);
  const [loopHealing, setLoopHealing] = useState(initialLoopHealing);
  const [inspectedPresetId, setInspectedPresetId] = useState<PiiPresetId | null>(null);
  const [savedNotice, setSavedNotice] = useState(false);

  useEffect(() => {
    setPreset(normalizePiiPreset(initialPreset));
  }, [initialPreset]);

  useEffect(() => {
    setMode(normalizePiiMode(initialMode));
  }, [initialMode]);

  useEffect(() => {
    setDailyCap(initialDailyCapUsd);
  }, [initialDailyCapUsd]);

  useEffect(() => {
    setLoopHealing(initialLoopHealing);
  }, [initialLoopHealing]);

  const activePresetTitle = COMPLIANCE_PRESET_MAP[preset]?.title ?? "India DPDP";
  const inspectedPreset = inspectedPresetId ? COMPLIANCE_PRESET_MAP[inspectedPresetId] : null;
  const isDirty =
    preset !== normalizePiiPreset(initialPreset) ||
    mode !== normalizePiiMode(initialMode) ||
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
          <h1
            style={{
              margin: 0,
              fontFamily: "var(--font-serif)",
              fontSize: "clamp(1.65rem, 2.6vw, 2.05rem)",
              fontWeight: 600,
              letterSpacing: "-0.02em",
              color: "var(--ink-primary)",
            }}
          >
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
            background: "var(--accent-brand-soft)",
            border: "1px solid var(--accent-brand-border)",
          }}
        >
          <ShieldCheck size={13} aria-hidden="true" />
          Active: {activePresetTitle} · {mode === "refuse" ? "Block" : "Mask"}
        </span>
      </div>

      {/* 4 Selectable 2x2 Compliance Cards */}
      <section className="acct-card" style={{ padding: "20px 22px", display: "grid", gap: 14 }}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", flexWrap: "wrap", gap: 8 }}>
          <div>
            <h2 style={{ margin: 0, fontSize: 15, fontWeight: 600, color: "var(--ink-primary)" }}>
              Compliance preset
            </h2>
            <p style={{ margin: "4px 0 0", fontSize: 12.5, color: "var(--ink-muted)" }}>
              Choose which sensitive identifiers are detected on inbound prompts and outbound streams.
            </p>
          </div>
          <a
            href="/app/docs#compliance"
            className="proj-inline-link"
            style={{ fontSize: 12.5 }}
          >
            Read full Compliance &amp; PII guide in Docs
          </a>
        </div>

        <div
          role="radiogroup"
          aria-label="Compliance preset"
          style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(240px, 1fr))", gap: 10 }}
        >
          {COMPLIANCE_PRESETS.map((p) => {
            const active = preset === p.id;
            const inspecting = inspectedPresetId === p.id;
            return (
              <div
                key={p.id}
                role="radio"
                tabIndex={busy ? -1 : 0}
                aria-checked={active}
                aria-disabled={busy}
                onClick={() => {
                  if (busy) return;
                  setPreset(p.id);
                  setSavedNotice(false);
                }}
                onKeyDown={(e) => {
                  if (busy) return;
                  if (e.key === " " || e.key === "Enter") {
                    e.preventDefault();
                    setPreset(p.id);
                    setSavedNotice(false);
                  }
                }}
                style={{
                  textAlign: "left",
                  padding: "14px 16px",
                  borderRadius: 10,
                  background: active ? "var(--accent-brand-soft)" : "var(--bg-elevated)",
                  border: active
                    ? "1px solid var(--accent-brand)"
                    : "1px solid var(--border-hairline)",
                  cursor: busy ? "not-allowed" : "pointer",
                  display: "grid",
                  gap: 8,
                  transition: "border-color 140ms ease, background-color 140ms ease",
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                  <span style={{ fontSize: 14, fontWeight: 600, color: "var(--ink-primary)" }}>
                    {p.title}
                  </span>
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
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
                    <button
                      type="button"
                      aria-label={`Learn more about ${p.title}`}
                      aria-expanded={inspecting}
                      onClick={(e) => {
                        e.stopPropagation();
                        setInspectedPresetId((cur) => (cur === p.id ? null : p.id));
                      }}
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 4,
                        padding: "2px 7px",
                        borderRadius: 999,
                        border: inspecting
                          ? "1px solid var(--accent-brand-border)"
                          : "1px solid var(--border-hairline)",
                        background: inspecting ? "var(--accent-brand-soft)" : "transparent",
                        color: inspecting ? "var(--ink-primary)" : "var(--ink-muted)",
                        fontSize: 11,
                        fontWeight: 500,
                        cursor: "pointer",
                      }}
                    >
                      <Info size={11} aria-hidden="true" />
                      Learn more
                    </button>
                  </div>
                </div>
                <span style={{ fontSize: 12.5, color: "var(--ink-secondary)", lineHeight: 1.45 }}>
                  {p.summary}
                </span>
                <span className="mono" style={{ fontSize: 11, color: "var(--ink-muted)" }}>
                  {p.jurisdiction}
                </span>
              </div>
            );
          })}
        </div>

        {/* Inline Preset Detail Drawer */}
        {inspectedPreset && (
          <div
            data-testid="compliance-preset-detail"
            style={{
              padding: "16px 18px",
              borderRadius: 10,
              background: "var(--glass-bg, var(--bg-inset))",
              border: "1px solid var(--accent-brand-border)",
              display: "grid",
              gap: 12,
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 10 }}>
              <div>
                <div style={{ fontSize: 14, fontWeight: 600, color: "var(--ink-primary)" }}>
                  {inspectedPreset.title}
                </div>
                <div className="mono" style={{ fontSize: 11.5, color: "var(--accent-brand)", marginTop: 2 }}>
                  {inspectedPreset.lawTitle}
                </div>
              </div>
              <button
                type="button"
                aria-label="Close compliance details"
                onClick={() => setInspectedPresetId(null)}
                style={{
                  background: "transparent",
                  border: 0,
                  color: "var(--ink-muted)",
                  cursor: "pointer",
                  padding: 4,
                }}
              >
                <X size={15} aria-hidden="true" />
              </button>
            </div>

            <div style={{ display: "grid", gap: 4 }}>
              <div style={{ fontSize: 12, fontWeight: 600, color: "var(--ink-primary)" }}>
                Who needs it
              </div>
              <p style={{ margin: 0, fontSize: 12.5, lineHeight: 1.55, color: "var(--ink-secondary)" }}>
                {inspectedPreset.whoNeedsIt}
              </p>
            </div>

            <div style={{ display: "grid", gap: 6 }}>
              <div style={{ fontSize: 12, fontWeight: 600, color: "var(--ink-primary)" }}>
                What gets detected &amp; masked
              </div>
              <ul style={{ margin: 0, paddingLeft: 18, display: "grid", gap: 3, fontSize: 12.5, color: "var(--ink-secondary)" }}>
                {inspectedPreset.whatDetected.map((item) => (
                  <li key={item}>{item}</li>
                ))}
              </ul>
            </div>

            <div
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(auto-fit, minmax(220px, 1fr))",
                gap: 10,
              }}
            >
              <div style={{ padding: "10px 12px", borderRadius: 8, background: "var(--bg-code)", border: "1px solid var(--bg-code-border)" }}>
                <div className="mono" style={{ fontSize: 10.5, color: "var(--status-danger)", marginBottom: 4 }}>
                  BEFORE (RAW INPUT)
                </div>
                <code className="mono" style={{ fontSize: 11.5, color: "var(--bg-code-ink)", wordBreak: "break-word" }}>
                  {inspectedPreset.exampleBefore}
                </code>
              </div>
              <div style={{ padding: "10px 12px", borderRadius: 8, background: "var(--bg-code)", border: "1px solid var(--bg-code-border)" }}>
                <div className="mono" style={{ fontSize: 10.5, color: "var(--status-ok)", marginBottom: 4 }}>
                  AFTER (ORBIT MASKED)
                </div>
                <code className="mono" style={{ fontSize: 11.5, color: "var(--bg-code-ink)", wordBreak: "break-word" }}>
                  {inspectedPreset.exampleAfter}
                </code>
              </div>
            </div>

            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
              <span style={{ fontSize: 11.5, color: "var(--ink-muted)" }}>
                {COMPLIANCE_EXPLAINERS.disclaimer}
              </span>
              <a
                href="/app/docs#compliance"
                className="proj-inline-link"
                style={{ fontSize: 12.5, whiteSpace: "nowrap" }}
              >
                Read full Compliance &amp; PII guide in Docs
              </a>
            </div>
          </div>
        )}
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
              ? COMPLIANCE_EXPLAINERS.maskVsBlock.mask
              : COMPLIANCE_EXPLAINERS.maskVsBlock.block}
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
              {COMPLIANCE_EXPLAINERS.loopHealing}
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
