import React from "react";

export interface EmptyStateCardProps {
  icon: React.ReactNode;
  title: string;
  description: string;
  actionLabel?: string;
  onAction?: () => void;
}

export function EmptyStateCard({
  icon,
  title,
  description,
  actionLabel,
  onAction,
}: EmptyStateCardProps) {
  return (
    <div
      className="acct-card"
      style={{
        padding: "28px 24px",
        display: "grid",
        justifyItems: "start",
        gap: 10,
      }}
    >
      <div
        style={{
          width: 36,
          height: 36,
          borderRadius: 8,
          display: "grid",
          placeItems: "center",
          background: "rgba(244, 234, 213, 0.06)",
          border: "1px solid rgba(244, 234, 213, 0.14)",
          color: "#E5A95C",
        }}
        aria-hidden="true"
      >
        {icon}
      </div>
      <div style={{ fontSize: 15, fontWeight: 600, color: "#F4EAD5" }}>{title}</div>
      <p style={{ margin: 0, fontSize: 13.5, color: "#8B95A5", maxWidth: 520, lineHeight: 1.5 }}>
        {description}
      </p>
      {actionLabel && onAction ? (
        <button type="button" className="acct-ivory-btn" onClick={onAction} style={{ marginTop: 4 }}>
          {actionLabel}
        </button>
      ) : null}
    </div>
  );
}
