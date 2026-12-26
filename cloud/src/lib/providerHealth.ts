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
      pillColor: "#94A3B8",
    };
  }
  const s = (lastHealthStatus ?? "").trim().toLowerCase();
  if (s === "live" || s === "verified") {
    return {
      dotColor: "#10B981",
      label: typeof latencyMs === "number" && latencyMs > 0 ? `Live · ${latencyMs}ms` : "Live",
      pillBg: "rgba(16, 185, 129, 0.14)",
      pillBorder: "rgba(16, 185, 129, 0.35)",
      pillColor: "#34D399",
    };
  }
  if (s === "rate_limited") {
    return {
      dotColor: "#F59E0B",
      label: "Live (Rate-Limited)",
      pillBg: "rgba(245, 158, 11, 0.14)",
      pillBorder: "rgba(245, 158, 11, 0.35)",
      pillColor: "#FBBF24",
    };
  }
  if (s === "invalid_key") {
    return {
      dotColor: "#EF4444",
      label: httpStatus ? `Invalid Key (${httpStatus})` : "Invalid Key",
      pillBg: "rgba(239, 68, 68, 0.14)",
      pillBorder: "rgba(239, 68, 68, 0.4)",
      pillColor: "#FCA5A5",
    };
  }
  if (s === "out_of_credits") {
    return {
      dotColor: "#EF4444",
      label: "Out of Credits",
      pillBg: "rgba(239, 68, 68, 0.14)",
      pillBorder: "rgba(239, 68, 68, 0.4)",
      pillColor: "#FCA5A5",
    };
  }
  if (s === "provider_error" || s === "unreachable") {
    return {
      dotColor: "#F59E0B",
      label: "Not Responding",
      pillBg: "rgba(245, 158, 11, 0.14)",
      pillBorder: "rgba(245, 158, 11, 0.35)",
      pillColor: "#FBBF24",
    };
  }
  return {
    dotColor: "#64748B",
    label: "Not Tested",
    pillBg: "rgba(100, 116, 139, 0.14)",
    pillBorder: "rgba(100, 116, 139, 0.32)",
    pillColor: "#94A3B8",
  };
}
