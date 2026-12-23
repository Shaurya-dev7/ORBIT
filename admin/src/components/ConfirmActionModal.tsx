import React, { useEffect, useState } from "react";
import { AlertTriangle, X } from "lucide-react";

export interface PendingConfirmAction {
  title: string;
  description: string;
  danger?: boolean;
  confirmPhrase?: string;
  submitLabel?: string;
  onConfirm: (reason: string) => Promise<void>;
}

interface Props {
  action: PendingConfirmAction | null;
  onClose: () => void;
}

export const ConfirmActionModal: React.FC<Props> = ({ action, onClose }) => {
  const [reason, setReason] = useState("");
  const [phrase, setPhrase] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    setReason("");
    setPhrase("");
    setErr(null);
    setSubmitting(false);
  }, [action]);

  if (!action) return null;

  const trimmedReason = reason.trim();
  const reasonValid = trimmedReason.length >= 3 && trimmedReason.length <= 500;
  const phraseValid =
    !action.confirmPhrase || phrase.trim() === action.confirmPhrase;
  const canSubmit = reasonValid && phraseValid && !submitting;

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canSubmit) return;
    setSubmitting(true);
    setErr(null);
    try {
      await action.onConfirm(trimmedReason);
      onClose();
    } catch (e2) {
      setErr(e2 instanceof Error ? e2.message : "Action failed");
      setSubmitting(false);
    }
  };

  return (
    <div
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 60,
        background: "rgba(5, 7, 11, 0.78)",
        display: "grid",
        placeItems: "center",
        padding: 16,
      }}
      role="dialog"
      aria-modal="true"
    >
      <div className="card" style={{ width: "100%", maxWidth: 480 }}>
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            marginBottom: 10,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <AlertTriangle
              size={16}
              strokeWidth={1.6}
              color={action.danger ? "#f43f5e" : "#f59e0b"}
            />
            <h3 style={{ margin: 0, fontSize: 15, fontWeight: 600 }}>
              {action.title}
            </h3>
          </div>
          <button className="btn" onClick={onClose} type="button" aria-label="Close">
            <X size={14} />
          </button>
        </div>

        <p style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 0 }}>
          {action.description}
        </p>

        <form onSubmit={handleSubmit} style={{ display: "grid", gap: 12 }}>
          <div>
            <label
              style={{
                display: "block",
                fontSize: 11,
                color: "var(--text-secondary)",
                marginBottom: 4,
              }}
            >
              Audit Reason (required, 3–500 chars → X-Admin-Reason)
            </label>
            <textarea
              className="textarea"
              rows={3}
              placeholder="Ticket ID or operational justification..."
              value={reason}
              onChange={(e) => setReason(e.target.value)}
              autoFocus
            />
          </div>

          {action.confirmPhrase ? (
            <div>
              <label
                style={{
                  display: "block",
                  fontSize: 11,
                  color: "#fda4af",
                  marginBottom: 4,
                }}
              >
                High-Risk Confirmation: type{" "}
                <span className="mono">{action.confirmPhrase}</span> to unlock
              </label>
              <input
                className="input mono"
                value={phrase}
                onChange={(e) => setPhrase(e.target.value)}
                placeholder={action.confirmPhrase}
              />
            </div>
          ) : null}

          {err ? (
            <div className="badge badge-danger" style={{ borderRadius: 6, padding: 8 }}>
              {err}
            </div>
          ) : null}

          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button className="btn" type="button" onClick={onClose}>
              Cancel
            </button>
            <button
              className={`btn ${action.danger ? "btn-danger" : "btn-primary"}`}
              type="submit"
              disabled={!canSubmit}
            >
              {submitting ? "Executing..." : action.submitLabel ?? "Confirm & Execute"}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};
