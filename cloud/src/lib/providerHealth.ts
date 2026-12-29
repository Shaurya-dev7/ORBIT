export interface ProviderHealthMeta {
  dotColor: string;
  label: string;
  pillBg: string;
  pillBorder: string;
  pillColor: string;
}

export function getProviderHealthMeta(
  enabled: boolean,
  lastHealthStatus?: string | null,
  latencyMs?: number | null,
  httpStatus?: number | null,
): ProviderHealthMeta {
  if (!enabled) {
    return {
      dotColor: "#64748B",
      label: "Disabled",
      pillBg: "rgba(100, 116, 139, 0.14)",
      pillBorder: "rgba(100, 116, 139, 0.35)",
      pillColor: "var(--ink-secondary)",
    };
  }
  const s = (lastHealthStatus ?? "").trim().toLowerCase();
  if (s === "live" || s === "verified") {
    return {
      dotColor: "var(--status-ok)",
      label: typeof latencyMs === "number" && latencyMs > 0 ? `Live · ${latencyMs}ms` : "Live",
      pillBg: "rgba(16, 185, 129, 0.14)",
      pillBorder: "rgba(16, 185, 129, 0.35)",
      pillColor: "var(--status-ok)",
    };
  }
  if (s === "rate_limited") {
    return {
      dotColor: "var(--status-warn)",
      label: "Live (Rate-Limited)",
      pillBg: "rgba(245, 158, 11, 0.14)",
      pillBorder: "rgba(245, 158, 11, 0.35)",
      pillColor: "var(--status-warn)",
    };
  }
  if (s === "invalid_key") {
    return {
      dotColor: "var(--status-danger)",
      label: httpStatus ? `Invalid Key (${httpStatus})` : "Invalid Key",
      pillBg: "rgba(239, 68, 68, 0.14)",
      pillBorder: "rgba(239, 68, 68, 0.4)",
      pillColor: "var(--status-danger)",
    };
  }
  if (s === "out_of_credits") {
    return {
      dotColor: "var(--status-danger)",
      label: "Out of Credits",
      pillBg: "rgba(239, 68, 68, 0.14)",
      pillBorder: "rgba(239, 68, 68, 0.4)",
      pillColor: "var(--status-danger)",
    };
  }
  if (s === "provider_error" || s === "unreachable") {
    return {
      dotColor: "var(--status-warn)",
      label: "Not Responding",
      pillBg: "rgba(245, 158, 11, 0.14)",
      pillBorder: "rgba(245, 158, 11, 0.35)",
      pillColor: "var(--status-warn)",
    };
  }
  return {
    dotColor: "#64748B",
    label: "Not Tested",
    pillBg: "rgba(100, 116, 139, 0.14)",
    pillBorder: "rgba(100, 116, 139, 0.32)",
    pillColor: "var(--ink-secondary)",
  };
}
