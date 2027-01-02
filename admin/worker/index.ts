import { authenticateAdminRequest, parseAdminAllowlist } from "./auth";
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
  { method: "POST", pattern: /^\/v1\/admin\/tenants$/ },
  { method: "GET", pattern: /^\/v1\/admin\/tenants\/[^/]+$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tenants\/[^/]+\/status$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/tenants\/[^/]+\/quotas$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/tenants\/[^/]+\/guardrails$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tenants\/[^/]+\/api-keys\/[^/]+\/revoke$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tenants\/[^/]+\/credits\/adjust$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tenants\/[^/]+\/kill-all$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tenants\/[^/]+\/break-glass$/ },
  // Cross-tenant members & invites
  { method: "GET", pattern: /^\/v1\/admin\/members$/ },
  { method: "PATCH", pattern: /^\/v1\/admin\/tenants\/[^/]+\/members\/[^/]+$/ },
  { method: "DELETE", pattern: /^\/v1\/admin\/tenants\/[^/]+\/members\/[^/]+$/ },
  { method: "DELETE", pattern: /^\/v1\/admin\/tenants\/[^/]+\/invites\/[^/]+$/ },
  // Receipt signer keys
  { method: "GET", pattern: /^\/v1\/admin\/signer\/keys$/ },
  { method: "POST", pattern: /^\/v1\/admin\/signer\/keys\/rotate$/ },
  { method: "POST", pattern: /^\/v1\/admin\/signer\/keys\/[^/]+\/revoke$/ },
  // Worker Cards (F2 emergency controls)
  { method: "GET", pattern: /^\/v1\/admin\/worker-cards$/ },
  { method: "POST", pattern: /^\/v1\/admin\/worker-cards\/[^/]+\/quarantine$/ },
  // Kill Switches & Fleet
  { method: "GET", pattern: /^\/v1\/admin\/kill-switches$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/kill-switches$/ },
  { method: "GET", pattern: /^\/v1\/admin\/fleet\/tasks$/ },
  { method: "POST", pattern: /^\/v1\/admin\/fleet\/tasks\/bulk-cancel$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tasks\/[^/]+\/steer$/ },
  { method: "POST", pattern: /^\/v1\/admin\/tasks\/[^/]+\/cancel$/ },
  // Support Inbox, Errors & Crash Explorer, Rate-Limit Radar, Overrides, IP Rules,
  // Anomalies, Diagnostic Bundle, Feature Flags & Notices
  { method: "GET", pattern: /^\/v1\/admin\/support-tickets$/ },
  { method: "PATCH", pattern: /^\/v1\/admin\/support-tickets\/[^/]+$/ },
  { method: "GET", pattern: /^\/v1\/admin\/errors$/ },
  { method: "GET", pattern: /^\/v1\/admin\/errors\/[^/]+$/ },
  { method: "PATCH", pattern: /^\/v1\/admin\/errors\/[^/]+$/ },
  { method: "GET", pattern: /^\/v1\/admin\/rate-limits\/events$/ },
  { method: "POST", pattern: /^\/v1\/admin\/rate-limits\/reset$/ },
  { method: "GET", pattern: /^\/v1\/admin\/tenants\/[^/]+\/rate-limit-override$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/tenants\/[^/]+\/rate-limit-override$/ },
  { method: "GET", pattern: /^\/v1\/admin\/ip-rules$/ },
  { method: "POST", pattern: /^\/v1\/admin\/ip-rules$/ },
  { method: "DELETE", pattern: /^\/v1\/admin\/ip-rules\/[^/]+$/ },
  { method: "GET", pattern: /^\/v1\/admin\/anomalies$/ },
  { method: "GET", pattern: /^\/v1\/admin\/tenants\/[^/]+\/diagnostic-bundle$/ },
  { method: "GET", pattern: /^\/v1\/admin\/tenants\/[^/]+\/feature-flags$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/tenants\/[^/]+\/feature-flags\/[^/]+$/ },
  { method: "GET", pattern: /^\/v1\/admin\/notices$/ },
  { method: "POST", pattern: /^\/v1\/admin\/notices$/ },
  { method: "PATCH", pattern: /^\/v1\/admin\/notices\/[^/]+$/ },
  // Coupons, Live CMS & Media Library, Status Incidents, Changelog, Credit Packs, Exports
  { method: "GET", pattern: /^\/v1\/admin\/coupons$/ },
  { method: "POST", pattern: /^\/v1\/admin\/coupons$/ },
  { method: "PATCH", pattern: /^\/v1\/admin\/coupons\/[^/]+$/ },
  { method: "DELETE", pattern: /^\/v1\/admin\/coupons\/[^/]+$/ },
  { method: "GET", pattern: /^\/v1\/admin\/coupons\/[^/]+\/redemptions$/ },
  { method: "GET", pattern: /^\/v1\/admin\/cms\/revisions$/ },
  { method: "PUT", pattern: /^\/v1\/admin\/cms\/draft$/ },
  { method: "POST", pattern: /^\/v1\/admin\/cms\/publish$/ },
  { method: "POST", pattern: /^\/v1\/admin\/cms\/revisions\/[^/]+\/rollback$/ },
  { method: "GET", pattern: /^\/v1\/admin\/cms\/media$/ },
  { method: "POST", pattern: /^\/v1\/admin\/cms\/media\/upload$/ },
  { method: "DELETE", pattern: /^\/v1\/admin\/cms\/media\/[^/]+$/ },
  { method: "GET", pattern: /^\/v1\/admin\/status-incidents$/ },
  { method: "POST", pattern: /^\/v1\/admin\/status-incidents$/ },
  { method: "PATCH", pattern: /^\/v1\/admin\/status-incidents\/[^/]+$/ },
  { method: "DELETE", pattern: /^\/v1\/admin\/status-incidents\/[^/]+$/ },
  { method: "GET", pattern: /^\/v1\/admin\/changelog$/ },
  { method: "POST", pattern: /^\/v1\/admin\/changelog$/ },
  { method: "PATCH", pattern: /^\/v1\/admin\/changelog\/[^/]+$/ },
  { method: "DELETE", pattern: /^\/v1\/admin\/changelog\/[^/]+$/ },
  { method: "GET", pattern: /^\/v1\/admin\/credit-packs$/ },
  { method: "POST", pattern: /^\/v1\/admin\/credit-packs$/ },
  { method: "PATCH", pattern: /^\/v1\/admin\/credit-packs\/[^/]+$/ },
  { method: "DELETE", pattern: /^\/v1\/admin\/credit-packs\/[^/]+$/ },
  { method: "GET", pattern: /^\/v1\/admin\/exports\/[^/]+$/ },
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

function isHttpLoopbackUrl(url: URL): boolean {
  return (
    url.protocol === "http:" &&
    (url.hostname === "localhost" || url.hostname === "127.0.0.1" || url.hostname === "::1")
  );
}

function restoreUpstreamCookieHeader(rawCookie: string, isHttpLoopback: boolean): string {
  if (!isHttpLoopback || !rawCookie) return rawCookie;
  return rawCookie
    .replace(/(^|;\s*)__orbit_sec_/g, "$1__Secure-")
    .replace(/(^|;\s*)__orbit_host_/g, "$1__Host-");
}

function rewriteSetCookieForPortal(rawSetCookie: string, isHttpLoopback: boolean): string {
  let out = rawSetCookie
    .replace(/;\s*domain=[^;]*/gi, "")
    .replace(/;\s*path=[^;]*/gi, "; Path=/")
    .replace(/;\s*samesite=none/gi, "; SameSite=Lax");
  if (!/;\s*path=/i.test(out)) {
    out += "; Path=/";
  }
  if (!/;\s*samesite=/i.test(out)) {
    out += "; SameSite=Lax";
  }
  if (isHttpLoopback) {
    out = out
      .replace(/;\s*secure\b/gi, "")
      .replace(/;\s*partitioned\b/gi, "")
      .replace(/^__Secure-/i, "__orbit_sec_")
      .replace(/^__Host-/i, "__orbit_host_");
  }
  return out;
}

async function handleNeonAuthProxy(
  req: Request,
  env: AdminEnv,
  url: URL,
  fetchFn: typeof fetch,
): Promise<Response> {
  const methodUpper = req.method.toUpperCase();
  const isLoopbackHttp = isHttpLoopbackUrl(url);

  if (["POST", "PUT", "PATCH", "DELETE"].includes(methodUpper)) {
    const secFetchSite = (req.headers.get("sec-fetch-site") || "").trim().toLowerCase();
    if (secFetchSite === "cross-site") {
      return adminErrorResponse(
        "CSRF_ORIGIN_MISMATCH",
        "Cross-site state-changing auth request blocked",
        403,
      );
    }
    const reqOrigin = req.headers.get("origin")?.trim();
    if (reqOrigin) {
      const allowedOrigins = new Set([url.origin]);
      if (isLoopbackHttp || env.ADMIN_DEV_AUTH_BYPASS === "1") {
        for (const devOrigin of [
          "http://localhost:5175",
          "http://127.0.0.1:5175",
          "http://localhost:5174",
          "http://127.0.0.1:5174",
          "http://localhost:8788",
          "http://127.0.0.1:8788",
        ]) {
          allowedOrigins.add(devOrigin);
        }
      }
      if (!allowedOrigins.has(reqOrigin)) {
        return adminErrorResponse(
          "CSRF_ORIGIN_MISMATCH",
          "Untrusted Origin for auth mutation",
          403,
        );
      }
    }
  }

  if (!env.NEON_AUTH_BASE_URL || !env.NEON_AUTH_BASE_URL.trim()) {
    return adminErrorResponse(
      "NEON_AUTH_NOT_CONFIGURED",
      "NEON_AUTH_BASE_URL is not configured",
      503,
    );
  }

  const base = env.NEON_AUTH_BASE_URL.trim().replace(/\/+$/, "");
  const suffix = url.pathname.slice("/api/neon-auth".length);
  const targetUrl = `${base}${suffix}${url.search}`;

  // Strict header allowlist: never forward host, cf-*, x-forwarded-*, or content-length
  const headers = new Headers();
  const contentType = req.headers.get("content-type");
  if (contentType) headers.set("content-type", contentType);
  const accept = req.headers.get("accept");
  if (accept) headers.set("accept", accept);
  const authorization = req.headers.get("authorization");
  if (authorization) headers.set("authorization", authorization);
  const forceFetch = req.headers.get("x-force-fetch");
  if (forceFetch) headers.set("x-force-fetch", forceFetch);
  const cookie = req.headers.get("cookie");
  if (cookie) {
    headers.set("cookie", restoreUpstreamCookieHeader(cookie, isLoopbackHttp));
  }
  headers.set("origin", url.origin);

  const hasBody = !["GET", "HEAD"].includes(methodUpper);
  const body = hasBody ? await req.arrayBuffer() : undefined;

  let upstream: Response;
  try {
    upstream = await fetchFn(targetUrl, {
      method: req.method,
      headers,
      body,
      redirect: "manual",
    });
  } catch (err) {
    return adminErrorResponse(
      "NEON_AUTH_UPSTREAM_FAILED",
      err instanceof Error ? err.message : "Failed to reach Neon Auth upstream",
      502,
    );
  }

  const respHeaders = new Headers();
  const upContentType = upstream.headers.get("content-type");
  if (upContentType) respHeaders.set("content-type", upContentType);
  const setAuthJwt = upstream.headers.get("set-auth-jwt");
  if (setAuthJwt) respHeaders.set("set-auth-jwt", setAuthJwt);
  const location = upstream.headers.get("location");
  if (location) respHeaders.set("location", location);
  respHeaders.set("cache-control", "private, no-store");
  respHeaders.set("x-robots-tag", "noindex, nofollow");
  respHeaders.set("x-content-type-options", "nosniff");
  respHeaders.set("x-frame-options", "DENY");
  respHeaders.set("referrer-policy", "no-referrer");
  respHeaders.set("strict-transport-security", "max-age=63072000; includeSubDomains; preload");

  const headersWithGetSetCookie = upstream.headers as Headers & {
    getSetCookie?: () => string[];
  };
  const setCookies: string[] =
    typeof headersWithGetSetCookie.getSetCookie === "function"
      ? headersWithGetSetCookie.getSetCookie()
      : upstream.headers.get("set-cookie")
        ? [upstream.headers.get("set-cookie") as string]
        : [];
  for (const sc of setCookies) {
    respHeaders.append("set-cookie", rewriteSetCookieForPortal(sc, isLoopbackHttp));
  }

  return new Response(upstream.body, {
    status: upstream.status,
    headers: respHeaders,
  });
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

  if (path === "/api/neon-auth" || path.startsWith("/api/neon-auth/")) {
    return handleNeonAuthProxy(req, env, url, fetchFn);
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
    const allowlist = Array.from(parseAdminAllowlist(env.ADMIN_EMAILS)).sort();
    return adminJsonResponse({
      actor_email: principal.email,
      cf_access_verified: principal.cfAccessVerified,
      auth_mode: principal.authMode,
      orbit_api_configured: Boolean(env.ORBIT_API_BASE_URL && env.ORBIT_ADMIN_API_KEY),
      admin_allowlist_count: allowlist.length,
      admin_allowlist_emails: allowlist,
    });
  }

  if (path === "/api/admin/site/deploy/status" && req.method === "GET") {
    return adminJsonResponse({
      site_hook_configured: Boolean(env.SITE_DEPLOY_HOOK_URL?.trim()),
      cloud_hook_configured: Boolean(env.CLOUD_DEPLOY_HOOK_URL?.trim()),
    });
  }

  if (path === "/api/admin/site/deploy" && req.method === "POST") {
    if (req.headers.get("x-orbit-break-glass-readonly") === "1") {
      return adminErrorResponse(
        "BREAK_GLASS_READONLY_ACTIVE",
        "Mutating admin requests are blocked while break-glass read-only mode is active.",
        403,
      );
    }
    const reason = req.headers.get("x-admin-reason")?.trim() ?? "";
    if (reason.length < 3 || reason.length > 500) {
      return adminErrorResponse(
        "ADMIN_REASON_REQUIRED",
        "X-Admin-Reason header (3..=500 chars) is required for admin mutations",
        400,
      );
    }
    let target = "";
    try {
      const parsed = (await req.json()) as { target?: unknown };
      target = typeof parsed?.target === "string" ? parsed.target.trim().toLowerCase() : "";
    } catch {
      return adminErrorResponse("INVALID_INPUT", "Invalid JSON body", 400);
    }
    if (!["site", "cloud", "both"].includes(target)) {
      return adminErrorResponse(
        "INVALID_INPUT",
        "target must be 'site', 'cloud', or 'both'",
        400,
      );
    }
    const hooks: Array<{ name: "site" | "cloud"; url: string }> = [];
    if (target === "site" || target === "both") {
      const u = env.SITE_DEPLOY_HOOK_URL?.trim();
      if (!u) {
        return adminErrorResponse(
          "DEPLOY_HOOK_NOT_CONFIGURED",
          "Configure SITE_DEPLOY_HOOK_URL / CLOUD_DEPLOY_HOOK_URL in Cloudflare Worker secrets to trigger remote redeploys.",
          503,
        );
      }
      hooks.push({ name: "site", url: u });
    }
    if (target === "cloud" || target === "both") {
      const u = env.CLOUD_DEPLOY_HOOK_URL?.trim();
      if (!u) {
        return adminErrorResponse(
          "DEPLOY_HOOK_NOT_CONFIGURED",
          "Configure SITE_DEPLOY_HOOK_URL / CLOUD_DEPLOY_HOOK_URL in Cloudflare Worker secrets to trigger remote redeploys.",
          503,
        );
      }
      hooks.push({ name: "cloud", url: u });
    }

    const results: Array<{ target: string; ok: boolean; status: number }> = [];
    for (const h of hooks) {
      try {
        const res = await fetchFn(h.url, {
          method: "POST",
          signal:
            typeof AbortSignal.timeout === "function"
              ? AbortSignal.timeout(10_000)
              : undefined,
        });
        results.push({ target: h.name, ok: res.ok, status: res.status });
      } catch {
        // Never leak the secret deploy hook URL in error messages.
        results.push({ target: h.name, ok: false, status: 502 });
      }
    }
    const allOk = results.every((r) => r.ok);
    return adminJsonResponse(
      {
        target,
        triggered_at: new Date().toISOString(),
        actor: principal.email,
        results,
      },
      allOk ? 202 : 502,
    );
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

  const isMediaUpload =
    req.method.toUpperCase() === "POST" && targetPath === "/v1/admin/cms/media/upload";
  const maxBodyBytes = isMediaUpload ? 3_145_728 : 262_144;
  const maxBodyLabel = isMediaUpload ? "3 MiB" : "256 KiB";
  const hasBody = !["GET", "HEAD"].includes(req.method.toUpperCase());
  let body: string | undefined;
  if (hasBody) {
    const contentLength = Number(req.headers.get("content-length") ?? "");
    if (Number.isFinite(contentLength) && contentLength > maxBodyBytes) {
      return adminErrorResponse(
        "PAYLOAD_TOO_LARGE",
        `Request body exceeds ${maxBodyLabel} limit`,
        413,
      );
    }
    body = await req.text();
    if (new TextEncoder().encode(body).byteLength > maxBodyBytes) {
      return adminErrorResponse(
        "PAYLOAD_TOO_LARGE",
        `Request body exceeds ${maxBodyLabel} limit`,
        413,
      );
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

  const upstreamCt = upstream.headers.get("content-type") ?? "";
  if (upstreamCt.toLowerCase().includes("text/csv")) {
    const csvText = await upstream.text();
    const outHeaders = new Headers({
      "content-type": "text/csv; charset=utf-8",
      "cache-control": "no-store",
      "x-content-type-options": "nosniff",
    });
    const disp = upstream.headers.get("content-disposition");
    if (disp) outHeaders.set("content-disposition", disp);
    return new Response(csvText, { status: upstream.status, headers: outHeaders });
  }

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
