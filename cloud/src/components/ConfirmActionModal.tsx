import React, { useEffect, useState } from "react";
import { AlertTriangle, X } from "lucide-react";

export interface ConfirmActionModalProps {
  open: boolean;
  title: string;
  impacts: string[];
  safeNote?: string;
  confirmLabel: string;
  cancelLabel?: string;
  requireTextMatch?: string;
  requireTextLabel?: string;
  busy?: boolean;
  onCancel: () => void;
  onConfirm: () => Promise<void> | void;
}

export const ConfirmActionModal: React.FC<ConfirmActionModalProps> = ({
  open,
  title,
  impacts,
  safeNote,
  confirmLabel,
  cancelLabel = "Cancel",
  requireTextMatch,
  requireTextLabel,
  busy = false,
  onCancel,
  onConfirm,
}) => {
  const [typed, setTyped] = useState("");

  useEffect(() => {
    if (!open) {
      setTyped("");
      return;
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !busy) {
        onCancel();
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [busy, onCancel, open]);

  if (!open) return null;

  const canConfirm =
    !busy &&
    (!requireTextMatch || typed.trim() === requireTextMatch.trim());

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="confirm-action-title"
      onClick={() => {
        if (!busy) onCancel();
      }}
      style={{
        position: "fixed",
        inset: 0,
        background: "rgba(5, 6, 9, 0.72)",
        backdropFilter: "blur(4px)",
        display: "grid",
        placeItems: "center",
        padding: 16,
        zIndex: 100,
      }}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        style={{
          width: "100%",
          maxWidth: 460,
          background: "var(--bg-surface)",
          border: "1px solid var(--border-hairline)",
          borderRadius: 12,
          padding: "20px 22px",
          boxShadow: "0 20px 56px rgba(0, 0, 0, 0.55)",
          display: "grid",
          gap: 14,
        }}
      >
        <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: 12 }}>
          <div style={{ display: "flex", alignItems: "center", gap: 9 }}>
            <span
              aria-hidden="true"
              style={{
                width: 30,
                height: 30,
                borderRadius: 8,
                background: "rgba(248, 113, 113, 0.12)",
                border: "1px solid rgba(248, 113, 113, 0.3)",
                display: "grid",
                placeItems: "center",
                color: "var(--status-danger)",
                flexShrink: 0,
              }}
            >
              <AlertTriangle size={15} />
            </span>
            <h2
              id="confirm-action-title"
              style={{ margin: 0, fontSize: "1rem", fontWeight: 600, color: "var(--ink-primary)" }}
            >
              {title}
            </h2>
          </div>
          <button
            type="button"
            aria-label="Close dialog"
            onClick={onCancel}
            disabled={busy}
            style={{
              background: "transparent",
              border: "none",
              color: "var(--ink-muted)",
              cursor: "pointer",
              padding: 4,
              borderRadius: 6,
            }}
          >
            <X size={16} />
          </button>
        </div>

        <ul style={{ margin: 0, paddingLeft: 18, color: "#d1d5db", fontSize: "0.84rem", display: "grid", gap: 6 }}>
          {impacts.map((line) => (
            <li key={line}>{line}</li>
          ))}
        </ul>

        {safeNote && (
          <div
            style={{
              fontSize: "0.78rem",
              color: "var(--ink-secondary)",
              background: "var(--bg-inset)",
              border: "1px solid var(--border-hairline)",
              borderRadius: 8,
              padding: "8px 10px",
            }}
          >
            {safeNote}
          </div>
        )}

        {requireTextMatch && (
          <label style={{ display: "grid", gap: 6, fontSize: "0.8rem", color: "var(--ink-secondary)" }}>
            <span>
              {requireTextLabel ?? (
                <>
                  Type <code className="mono" style={{ color: "var(--ink-primary)" }}>{requireTextMatch}</code> to confirm
                </>
              )}
            </span>
            <input
              type="text"
              className="input mono"
              autoComplete="off"
              autoFocus
              value={typed}
              onChange={(e) => setTyped(e.target.value)}
              placeholder={requireTextMatch}
              aria-label={`Type ${requireTextMatch} to confirm`}
              style={{ minHeight: 36 }}
            />
          </label>
        )}

        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 4 }}>
          <button
            type="button"
            className="btn"
            onClick={onCancel}
            disabled={busy}
            style={{ minHeight: 34, fontSize: "0.8rem" }}
          >
            {cancelLabel}
          </button>
          <button
            type="button"
            disabled={!canConfirm}
            onClick={() => void onConfirm()}
            style={{
              minHeight: 34,
              padding: "0 14px",
              borderRadius: 7,
              border: "none",
              background: canConfirm ? "#dc2626" : "#3f1f22",
              color: canConfirm ? "#fef2f2" : "var(--ink-secondary)",
              fontSize: "0.8rem",
              fontWeight: 600,
              cursor: canConfirm ? "pointer" : "not-allowed",
            }}
          >
            {busy ? "Deleting..." : confirmLabel}
          </button>
        </div>
      </div>
    </div>
  );
};
