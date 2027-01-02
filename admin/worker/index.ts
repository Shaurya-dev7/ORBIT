import { authenticateAdminRequest } from "./auth";
import { AdminEnv, adminErrorResponse, adminJsonResponse } from "./types";

const adminRateBuckets = new Map<string, { count: number; resetAt: number }>();

export function clearAdminRateLimitForTest(): void {
  adminRateBuckets.clear();
}

function checkAdminRateLimit(actorKey: string): { allowed: boolean; retryAfterSecs: number } {
  const now = Date.now();
  const windowMs = 60_000;
  const limit = 60;
  const existing = adminRateBuckets.get(actorKey);
  if (!existing || now >= existing.resetAt) {
    if (!existing && adminRateBuckets.size >= 500) {
      const oldest = adminRateBuckets.keys().next().value;
      if (oldest) adminRateBuckets.delete(oldest);
    }
    adminRateBuckets.set(actorKey, { count: 1, resetAt: now + windowMs });
    return { allowed: true, retryAfterSecs: 0 };
  }
  if (existing.count >= limit) {
    return { allowed: false, retryAfterSecs: Math.max(1, Math.ceil((existing.resetAt - now) / 1000)) };
  }
  existing.count += 1;
  return { allowed: true, retryAfterSecs: 0 };
}

interface RouteRule {
  method: string;
  pattern: RegExp;
  reasonExempt?: boolean;
}

const ADMIN_ROUTE_ALLOWLIST: RouteRule[] = [
  // Overview & Vitals
  { method: "GET", pattern: /^\/v1\/admin\/overview$/ },
  { method: "GET", pattern: /^\/v1\/admin\/system\/vitals$/ },
  // Tenants
  { method: "GET", pattern: /^\/v1\/admin\/tenants$/ },
  { method: "GET", pattern: /^\/v1\/admin\/tenants\/[^/]+$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tenants\/[^/]+\/status$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/tenants\/[^/]+\/quotas$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/tenants\/[^/]+\/guardrails$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tenants\/[^/]+\/api-keys\/[^/]+\/revoke$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tenants\/[^/]+\/credits\/adjust$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tenants\/[^/]+\/kill-all$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tenants\/[^/]+\/break-glass$/ },
  // Worker Cards (F2 emergency controls)
  { method: "GET", pattern: /^\/v1\/admin\/worker-cards$/ },
  { method: "POST", pattern: /^\/v1\/admin\/worker-cards\/[^/]+\/quarantine$/ },
  // Kill Switches & Fleet
  { method: "GET", pattern: /^\/v1\/admin\/kill-switches$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/kill-switches$/ },
  { method: "GET", pattern: /^\/v1\/admin\/fleet\/tasks$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tasks\/[^/]+\/steer$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tasks\/[^/]+\/cancel$/ },
  // Providers & Pricing
  { method: "GET", pattern: /^\/v1\/admin\/providers$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/providers\/[^/]+\/circuit$/ },
  { method: "GET", pattern: /^\/v1\/admin\/pricing$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/pricing$/ },
  // Billing & Webhooks
  { method: "GET", pattern: /^\/v1\/admin\/webhooks\/deliveries$/ },
  { method: "POST", pattern: /^\/v1\/admin\/webhooks\/deliveries\/[^/]+\/replay$/ },
  { method: "GET", pattern: /^\/v1\/admin\/billing\/invoices$/ },
  // Enterprise CRM & Licenses
  { method: "GET", pattern: /^\/v1\/admin\/enterprise\/leads$/ },
  { method: "PATCH", pattern: /^\/v1\/admin\/enterprise\/leads\/[^/]+$/ },
  { method: "GET", pattern: /^\/v1\/admin\/enterprise\/licenses$/ },
  { method: "POST", pattern: /^\/v1\/admin\/enterprise\/licenses$/ },
  { method: "PATCH", pattern: /^\/v1\/admin\/enterprise\/licenses\/[^/]+$/ },
  {
    method: "POST",
    pattern: /^\/v1\/admin\/enterprise\/licenses\/command-preview$/,
    reasonExempt: true,
  },
  // Security, Website Controls & Audit Log
  { method: "GET", pattern: /^\/v1\/admin\/security\/shield$/ },
  { method: "GET", pattern: /^\/v1\/admin\/platform-settings$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/platform-settings$/ },
  { method: "GET", pattern: /^\/v1\/admin\/audit-log$/ },
  { method: "GET", pattern: /^\/v1\/admin\/audit-log\/verify$/ },
];

function matchAllowlistedRoute(method: string, targetPath: string): RouteRule | null {
  if (/%2f|%5c/i.test(targetPath)) {
    return null;
  }
  let decodedPath = targetPath;
  try {
    decodedPath = decodeURIComponent(targetPath);
  } catch {
    return null;
  }
  if (
    decodedPath.includes("..") ||
    decodedPath.includes("\\") ||
    decodedPath.includes("//") ||
    !/^\/v1\/admin\/[A-Za-z0-9\-._~/]+$/.test(decodedPath)
  ) {
    return null;
  }
  const upper = method.toUpperCase();
  for (const rule of ADMIN_ROUTE_ALLOWLIST) {
    if (rule.method === upper && rule.pattern.test(targetPath)) {
      return rule;
    }
  }
  return null;
}

export async function handleAdminRequest(
  req: Request,
  env: AdminEnv,
  fetchFn: typeof fetch = fetch,
): Promise<Response> {
  const url = new URL(req.url);
  const path = url.pathname;

  if (!path.startsWith("/api/")) {
    if (env.ASSETS) {
      return env.ASSETS.fetch(req);
    }
    return adminErrorResponse("NOT_FOUND", "Static assets binding unavailable", 404);
  }

  if (!path.startsWith("/api/admin/")) {
    return adminErrorResponse("NOT_FOUND", "Unknown API route", 404);
  }

  const principalOrResp = await authenticateAdminRequest(req, env, fetchFn);
  if (principalOrResp instanceof Response) {
    return principalOrResp;
  }
  const principal = principalOrResp;
  const rate = checkAdminRateLimit(principal.email);
  if (!rate.allowed) {
    return new Response(
      JSON.stringify({
        code: "RATE_LIMITED",
        error: "RATE_LIMITED",
        message: `Admin rate limit exceeded. Retry after ${rate.retryAfterSecs}s.`,
      }),
      {
        status: 429,
        headers: {
          "content-type": "application/json; charset=utf-8",
          "retry-after": String(rate.retryAfterSecs),
          "cache-control": "private, no-store",
          "x-robots-tag": "noindex, nofollow",
          "x-content-type-options": "nosniff",
        },
      },
    );
  }

  if (path === "/api/admin/session" && req.method === "GET") {
    return adminJsonResponse({
      actor_email: principal.email,
      cf_access_verified: principal.cfAccessVerified,
      auth_mode: principal.authMode,
      orbit_api_configured: Boolean(env.ORBIT_API_BASE_URL && env.ORBIT_ADMIN_API_KEY),
    });
  }

  const suffix = path.slice("/api/admin".length);
  const targetPath = `/v1/admin${suffix}`;
  const matched = matchAllowlistedRoute(req.method, targetPath);
  if (!matched) {
    return adminErrorResponse(
      "NOT_FOUND",
      `Admin route ${req.method} ${path} is not allowlisted`,
      404,
    );
  }

  const isMutating = ["POST", "PUT", "PATCH", "DELETE"].includes(req.method.toUpperCase());
  const breakGlassReadonly = req.headers.get("x-orbit-break-glass-readonly") === "1";
  const isBreakGlassEndpoint =
    req.method.toUpperCase() === "POST" &&
    /^\/v1\/admin\/tenants\/[^/]+\/break-glass$/.test(targetPath);

  const hasBody = !["GET", "HEAD"].includes(req.method.toUpperCase());
  let body: string | undefined;
  if (hasBody) {
    const contentLength = Number(req.headers.get("content-length") ?? "");
    if (Number.isFinite(contentLength) && contentLength > 262_144) {
      return adminErrorResponse("PAYLOAD_TOO_LARGE", "Request body exceeds 256 KiB limit", 413);
    }
    body = await req.text();
    if (new TextEncoder().encode(body).byteLength > 262_144) {
      return adminErrorResponse("PAYLOAD_TOO_LARGE", "Request body exceeds 256 KiB limit", 413);
    }
  }

  if (breakGlassReadonly && isMutating) {
    let allowEnd = false;
    if (isBreakGlassEndpoint && body) {
      try {
        const parsed = JSON.parse(body) as { action?: unknown };
        allowEnd =
          typeof parsed?.action === "string" &&
          parsed.action.trim().toLowerCase() === "end";
      } catch {
        allowEnd = false;
      }
    }
    if (!allowEnd) {
      return adminErrorResponse(
        "BREAK_GLASS_READONLY_ACTIVE",
        "Mutating admin requests are blocked while break-glass read-only mode is active.",
        403,
      );
    }
  }

  const reason = req.headers.get("x-admin-reason")?.trim() ?? "";
  if (isMutating && !matched.reasonExempt) {
    if (reason.length < 3 || reason.length > 500) {
      return adminErrorResponse(
        "ADMIN_REASON_REQUIRED",
        "X-Admin-Reason header (3..=500 chars) is required for admin mutations",
        400,
      );
    }
  }

  if (!env.ORBIT_API_BASE_URL || !env.ORBIT_ADMIN_API_KEY) {
    return adminErrorResponse(
      "ORBIT_ADMIN_UNCONFIGURED",
      "ORBIT_API_BASE_URL or ORBIT_ADMIN_API_KEY is not configured",
      500,
    );
  }

  const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
  const headers = new Headers();
  headers.set("authorization", `Bearer ${env.ORBIT_ADMIN_API_KEY}`);
  headers.set("x-orbit-admin-actor", principal.email);
  if (reason) {
    headers.set("x-admin-reason", reason);
  }
  if (hasBody) {
    headers.set("content-type", "application/json");
  }

  const upstream = await fetchFn(`${base}${targetPath}${url.search}`, {
    method: req.method,
    headers,
    body,
  });

  const text = await upstream.text();
  if (!text) {
    return adminJsonResponse({}, upstream.status);
  }
  try {
    return adminJsonResponse(JSON.parse(text), upstream.status);
  } catch {
    return adminErrorResponse(
      "UPSTREAM_ERROR",
      text.slice(0, 300) || `Upstream HTTP ${upstream.status}`,
      upstream.status,
    );
  }
}

export default {
  async fetch(req: Request, env: AdminEnv): Promise<Response> {
    return handleAdminRequest(req, env);
  },
};
