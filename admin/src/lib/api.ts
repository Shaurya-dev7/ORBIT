export interface AdminCredentials {
  jwtToken?: string;
  devEmail?: string;
  breakGlassReadonly?: boolean;
  onUnauthorizedRefresh?: () => Promise<string | null>;
}

export function formatUsd(nanoUsd: number | undefined | null): string {
  const v = (nanoUsd ?? 0) / 1_000_000_000;
  return `$${v.toFixed(4)}`;
}

export function formatUsdCompact(nanoUsd: number | undefined | null): string {
  const v = (nanoUsd ?? 0) / 1_000_000_000;
  return `$${v.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let val = bytes;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx += 1;
  }
  return `${val.toFixed(idx === 0 ? 0 : 1)} ${units[idx]}`;
}

export function formatUptime(secs: number): string {
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (d > 0) return `${d}d ${h}h ${m}m`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m ${secs % 60}s`;
}

export class AdminApiClient {
  private creds: AdminCredentials;

  constructor(creds: AdminCredentials) {
    this.creds = creds;
  }

  private headers(reason?: string, tokenOverride?: string): Record<string, string> {
    const h: Record<string, string> = { "content-type": "application/json" };
    const effectiveToken = tokenOverride ?? this.creds.jwtToken;
    if (effectiveToken) {
      h["authorization"] = `Bearer ${effectiveToken}`;
    } else if (this.creds.devEmail) {
      h["x-orbit-admin-dev-user"] = this.creds.devEmail;
    }
    if (this.creds.breakGlassReadonly) {
      h["x-orbit-break-glass-readonly"] = "1";
    }
    if (reason) {
      h["x-admin-reason"] = reason;
    }
    return h;
  }

  async request<T>(
    method: string,
    path: string,
    opts?: { body?: unknown; reason?: string },
    allowRefreshRetry = true,
    tokenOverride?: string,
  ): Promise<T> {
    const res = await fetch(path, {
      method,
      headers: this.headers(opts?.reason, tokenOverride),
      body: opts?.body !== undefined ? JSON.stringify(opts.body) : undefined,
      signal: AbortSignal.timeout(15_000),
    });
    if (
      res.status === 401 &&
      allowRefreshRetry &&
      this.creds.onUnauthorizedRefresh
    ) {
      const freshToken = await Promise.race([
        this.creds.onUnauthorizedRefresh(),
        new Promise<null>((resolve) => {
          setTimeout(() => resolve(null), 10_000);
        }),
      ]);
      if (freshToken) {
        this.creds.jwtToken = freshToken;
        return this.request<T>(method, path, opts, false, freshToken);
      }
    }
    const text = await res.text();
    let data: { message?: string; code?: string } = {};
    if (text) {
      try {
        data = JSON.parse(text) as { message?: string; code?: string };
      } catch {
        if (res.ok) {
          throw new Error(`Invalid JSON response from ${path} (${res.status})`);
        }
      }
    }
    if (!res.ok) {
      throw new Error(
        data.message
          ? `${data.code ?? res.status}: ${data.message}`
          : `Request failed (${res.status})`,
      );
    }
    return data as T;
  }

  get<T>(path: string): Promise<T> {
    return this.request<T>("GET", path);
  }

  post<T>(path: string, body: unknown, reason?: string): Promise<T> {
    return this.request<T>("POST", path, { body, reason });
  }

  put<T>(path: string, body: unknown, reason: string): Promise<T> {
    return this.request<T>("PUT", path, { body, reason });
  }

  patch<T>(path: string, body: unknown, reason: string): Promise<T> {
    return this.request<T>("PATCH", path, { body, reason });
  }

  delete<T>(path: string, reason: string, body?: unknown): Promise<T> {
    return this.request<T>("DELETE", path, { body, reason });
  }

  async downloadText(path: string, filename: string): Promise<void> {
    const h = this.headers();
    delete h["content-type"];
    const res = await fetch(path, {
      method: "GET",
      headers: h,
      signal: AbortSignal.timeout(20_000),
    });
    if (!res.ok) {
      const txt = await res.text().catch(() => "");
      throw new Error(txt || `Download failed (${res.status})`);
    }
    const blob = await res.blob();
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1_000);
  }
}
