export interface ClientErrorReport {
  message: string;
  stack?: string;
  route: string;
  component?: string;
  releaseEnv: string;
  appVersion: string;
  requestId?: string;
  timestamp: string;
}

const MAX_REPORTS_PER_MINUTE = 10;
const reportTimestamps: number[] = [];
let installed = false;

export function scrubSensitiveText(input: string): string {
  return input
    .replace(/\borb_(?:live|test|wt)_[A-Za-z0-9_-]+/g, "[ORBIT_KEY_REDACTED]")
    .replace(/\b(?:sk-ant-|sk-or-|sk-|nvapi-|gsk_|AIza)[A-Za-z0-9_-]{8,}/g, "[PROVIDER_KEY_REDACTED]")
    .replace(/Bearer\s+[A-Za-z0-9\-._~+/]+=*/gi, "Bearer [JWT_REDACTED]")
    .replace(/\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{5,}/g, "[JWT_REDACTED]")
    .replace(/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g, "[EMAIL_REDACTED]");
}

function canEmitReport(): boolean {
  const now = Date.now();
  while (reportTimestamps.length > 0 && now - reportTimestamps[0]! > 60_000) {
    reportTimestamps.shift();
  }
  if (reportTimestamps.length >= MAX_REPORTS_PER_MINUTE) {
    return false;
  }
  reportTimestamps.push(now);
  return true;
}

export function reportClientError(
  err: unknown,
  meta: { component?: string; requestId?: string } = {},
): void {
  if (typeof window === "undefined" || !canEmitReport()) return;
  const rawMessage = err instanceof Error ? err.message : String(err ?? "Unknown client error");
  const rawStack = err instanceof Error && err.stack ? err.stack : undefined;

  const payload: ClientErrorReport = {
    message: scrubSensitiveText(rawMessage).slice(0, 600),
    stack: rawStack ? scrubSensitiveText(rawStack).slice(0, 1500) : undefined,
    route: window.location.pathname || "/app/",
    component: meta.component,
    releaseEnv: import.meta.env.VITE_APP_ENV || (import.meta.env.DEV ? "local" : "production"),
    appVersion: import.meta.env.VITE_APP_VERSION || "1.0.0",
    requestId: meta.requestId,
    timestamp: new Date().toISOString(),
  };

  try {
    const body = JSON.stringify(payload);
    if (typeof navigator !== "undefined" && typeof navigator.sendBeacon === "function") {
      const blob = new Blob([body], { type: "application/json" });
      navigator.sendBeacon("/api/cloud/telemetry/errors", blob);
    } else {
      void fetch("/api/cloud/telemetry/errors", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body,
        keepalive: true,
      }).catch(() => undefined);
    }
  } catch {
    // Telemetry must never throw
  }
}

export function installGlobalErrorHandlers(): void {
  if (installed || typeof window === "undefined") return;
  installed = true;

  window.addEventListener("error", (ev) => {
    reportClientError(ev.error ?? ev.message, { component: "window.error" });
  });

  window.addEventListener("unhandledrejection", (ev) => {
    reportClientError(ev.reason, { component: "unhandledrejection" });
  });
}
