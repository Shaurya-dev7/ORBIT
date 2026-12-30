export interface AdminCredentials {
  jwtToken?: string;
  devEmail?: string;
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

  private headers(reason?: string): Record<string, string> {
    const h: Record<string, string> = { "content-type": "application/json" };
    if (this.creds.jwtToken) {
      h["authorization"] = `Bearer ${this.creds.jwtToken}`;
    } else if (this.creds.devEmail) {
      h["x-orbit-admin-dev-user"] = this.creds.devEmail;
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
  ): Promise<T> {
    const res = await fetch(path, {
      method,
      headers: this.headers(opts?.reason),
      body: opts?.body !== undefined ? JSON.stringify(opts.body) : undefined,
      signal: AbortSignal.timeout(15_000),
    });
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
}
