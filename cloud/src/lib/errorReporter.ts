/**
 * Lightweight, rate-limited, redacted client error reporter for ORBIT Cloud UI.
 * Never throws, never logs raw tokens/URL queries, caps at 5 reports/minute.
 */

const MAX_REPORTS_PER_MIN = 5;
const reportTimestamps: number[] = [];

export function redactClientErrorText(raw: string): string {
  return raw
    .replace(/\b(orb_[a-zA-Z0-9_-]+|sk-[a-zA-Z0-9_-]+|Bearer\s+[A-Za-z0-9._-]+)\b/g, "[REDACTED]")
    .replace(/\?[^\s#)]*/g, "")
    .slice(0, 1000);
}

export function canSendErrorReport(nowMs: number = Date.now()): boolean {
  while (reportTimestamps.length > 0 && nowMs - reportTimestamps[0] > 60_000) {
    reportTimestamps.shift();
  }
  if (reportTimestamps.length >= MAX_REPORTS_PER_MIN) return false;
  reportTimestamps.push(nowMs);
  return true;
}

export function resetErrorReporterBudgetForTests(): void {
  reportTimestamps.length = 0;
}

export function reportClientError(
  payload: {
    title: string;
    message: string;
    stack?: string;
    route?: string;
  },
  fetchImpl: typeof fetch = fetch,
): void {
  try {
    if (!canSendErrorReport()) return;
    const body = JSON.stringify({
      source: "cloud_ui",
      error_code: "CLOUD_UI_ERROR",
      title: redactClientErrorText(payload.title || "Unhandled UI error"),
      message: redactClientErrorText(payload.message || "Unexpected error"),
      stack: payload.stack ? redactClientErrorText(payload.stack) : undefined,
      route: payload.route
        ? redactClientErrorText(payload.route.split("?")[0])
        : typeof window !== "undefined"
          ? window.location.pathname
          : undefined,
    });
    void fetchImpl("/api/public/client-errors", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body,
      keepalive: true,
    }).catch(() => undefined);
  } catch {
    // Never break rendering
  }
}

export function installGlobalErrorReporter(): () => void {
  if (typeof window === "undefined") return () => undefined;
  const onError = (ev: ErrorEvent) => {
    reportClientError({
      title: ev.message || "Window error",
      message: ev.message || "Unhandled script error",
      stack: ev.error?.stack,
    });
  };
  const onRejection = (ev: PromiseRejectionEvent) => {
    const r = ev.reason;
    const msg = r instanceof Error ? r.message : String(r ?? "Unhandled rejection");
    reportClientError({
      title: "Unhandled Promise Rejection",
      message: msg,
      stack: r instanceof Error ? r.stack : undefined,
    });
  };
  window.addEventListener("error", onError);
  window.addEventListener("unhandledrejection", onRejection);
  return () => {
    window.removeEventListener("error", onError);
    window.removeEventListener("unhandledrejection", onRejection);
  };
}
