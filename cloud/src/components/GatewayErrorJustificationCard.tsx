import React from "react";
import { AlertTriangle, KeyRound, Route, ShieldCheck } from "lucide-react";
import type { ParsedOrbitGatewayError } from "../lib/consoleApi";

export interface GatewayErrorJustificationCardProps {
  error: ParsedOrbitGatewayError;
  onAddProviderKey?: () => void;
  onEditProjectRouting?: () => void;
  onDismiss?: () => void;
}

const ROLE_OR_KEY_CODES = new Set([
  "PROJECT_KEY_NOT_PINNED",
  "PROJECT_SCOPE_MISMATCH",
  "ROLE_NOT_MAPPED",
]);

export const GatewayErrorJustificationCard: React.FC<GatewayErrorJustificationCardProps> = ({
  error,
  onAddProviderKey,
  onEditProjectRouting,
  onDismiss,
}) => {
  const { code, message, details } = error;
  const showRoutingCta = ROLE_OR_KEY_CODES.has(code) || details.pinned_key_names.length > 0;
  const showAddKeyCta =
    code === "PROVIDER_KEY_MISSING" || code === "TENANT_BYOK_REQUIRED" || !showRoutingCta;

  return (
    <div
      role="alert"
      data-testid="gateway-error-justification-card"
      style={{
        padding: "0.95rem 1.05rem",
        borderRadius: "10px",
        background: "rgba(248, 113, 113, 0.08)",
        border: "1px solid rgba(248, 113, 113, 0.34)",
        display: "flex",
        flexDirection: "column",
        gap: "0.7rem",
        color: "var(--ink-primary)",
      }}
    >
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: "0.5rem",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: "0.5rem", flexWrap: "wrap" }}>
          <AlertTriangle size={16} color="var(--status-danger)" />
          <span
            className="mono"
            style={{
              fontSize: "0.75rem",
              fontWeight: 700,
              padding: "0.18rem 0.5rem",
              borderRadius: "5px",
              background: "rgba(248, 113, 113, 0.16)",
              border: "1px solid rgba(248, 113, 113, 0.4)",
              color: "var(--status-danger)",
            }}
          >
            {code}
          </span>
          <span
            className="mono"
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "0.3rem",
              fontSize: "0.72rem",
              padding: "0.18rem 0.5rem",
              borderRadius: "999px",
              background: "rgba(16, 185, 129, 0.12)",
              border: "1px solid rgba(16, 185, 129, 0.35)",
              color: "var(--status-ok)",
            }}
          >
            <ShieldCheck size={12} /> $0.00 charged · No upstream call
          </span>
        </div>
        {onDismiss ? (
          <button
            type="button"
            className="btn"
            style={{ minHeight: 28, padding: "0 0.55rem", fontSize: "0.72rem" }}
            onClick={onDismiss}
          >
            Dismiss
          </button>
        ) : null}
      </div>

      <div style={{ fontSize: "0.86rem", color: "var(--ink-primary)", lineHeight: 1.45 }}>{message}</div>

      <div
        style={{
          display: "grid",
          gridTemplateColumns: "repeat(auto-fit, minmax(180px, 1fr))",
          gap: "0.5rem",
          padding: "0.65rem 0.75rem",
          borderRadius: "7px",
          background: "var(--bg-inset)",
          border: "1px solid rgba(244, 234, 213, 0.1)",
          fontSize: "0.76rem",
        }}
      >
        {details.requested_model ? (
          <div>
            <div style={{ color: "var(--ink-muted)", marginBottom: 2 }}>Requested Model → Provider</div>
            <div className="mono" style={{ color: "var(--ink-primary)" }}>
              {details.requested_model}
              {details.resolved_provider ? ` → ${details.resolved_provider}` : ""}
            </div>
          </div>
        ) : null}
        {details.project ? (
          <div>
            <div style={{ color: "var(--ink-muted)", marginBottom: 2 }}>Project</div>
            <div className="mono" style={{ color: "var(--accent-brand)" }}>
              {details.project}
            </div>
          </div>
        ) : null}
        {details.available_providers.length > 0 ? (
          <div>
            <div style={{ color: "var(--ink-muted)", marginBottom: 2 }}>Active Workspace Providers</div>
            <div className="mono" style={{ color: "#D1D5DB" }}>
              {details.available_providers.join(", ")}
            </div>
          </div>
        ) : null}
        {details.pinned_key_names.length > 0 ? (
          <div>
            <div style={{ color: "var(--ink-muted)", marginBottom: 2 }}>Pinned Project Keys</div>
            <div className="mono" style={{ color: "#D1D5DB" }}>
              {details.pinned_key_names.join(", ")}
            </div>
          </div>
        ) : details.available_key_names.length > 0 ? (
          <div>
            <div style={{ color: "var(--ink-muted)", marginBottom: 2 }}>Workspace Keys</div>
            <div className="mono" style={{ color: "#D1D5DB" }}>
              {details.available_key_names.join(", ")}
            </div>
          </div>
        ) : null}
        {details.configured_roles.length > 0 ? (
          <div>
            <div style={{ color: "var(--ink-muted)", marginBottom: 2 }}>Configured Roles</div>
            <div className="mono" style={{ color: "#D1D5DB" }}>
              {details.configured_roles.join(", ")}
            </div>
          </div>
        ) : null}
      </div>

      {details.suggested_fixes.length > 0 ? (
        <div style={{ fontSize: "0.78rem", color: "#D1D5DB" }}>
          <div style={{ color: "var(--ink-muted)", marginBottom: "0.25rem", fontWeight: 600 }}>
            Suggested Fixes
          </div>
          <ul style={{ margin: 0, paddingLeft: "1.15rem", display: "grid", gap: "0.2rem" }}>
            {details.suggested_fixes.map((fix, idx) => (
              <li key={idx}>{fix}</li>
            ))}
          </ul>
        </div>
      ) : null}

      <div style={{ display: "flex", gap: "0.5rem", flexWrap: "wrap", alignItems: "center" }}>
        {showAddKeyCta && (
          <a
            href="/app/provider-keys"
            className="btn btn-primary"
            style={{ minHeight: 34, fontSize: "0.76rem", textDecoration: "none" }}
            onClick={(e) => {
              if (onAddProviderKey) {
                e.preventDefault();
                onAddProviderKey();
              }
            }}
          >
            <KeyRound size={13} /> Add Provider Key
          </a>
        )}
        <a
          href="/app/projects"
          className="btn"
          style={{ minHeight: 34, fontSize: "0.76rem", textDecoration: "none" }}
          onClick={(e) => {
            if (onEditProjectRouting) {
              e.preventDefault();
              onEditProjectRouting();
            }
          }}
        >
          <Route size={13} /> Edit Project Routing
        </a>
        {details.docs_url ? (
          <a
            href={details.docs_url}
            className="mono"
            style={{ fontSize: "0.72rem", color: "var(--ink-muted)", textDecoration: "underline", marginLeft: "auto" }}
          >
            Error Reference
          </a>
        ) : null}
      </div>
    </div>
  );
};
