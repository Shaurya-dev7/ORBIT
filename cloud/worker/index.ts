import { authenticateRequest } from "./auth";
import {
  handleCreateDodoSession,
  handleCreateRazorpayOrder,
  handleVerifyRazorpayCheckout,
} from "./checkout";
import {
  sendFounderLeadAlertEmail,
  sendLowBalanceEmail,
  sendPrivacyActionEmail,
  sendSecurityAlertEmail,
  sendTeamInviteEmail,
  sendWelcomeEmail,
} from "./email";
import {
  checkRateLimit,
  getClientIp,
  rateLimitedResponse,
  readBodyWithLimit,
} from "./security";
import {
  CACHE_TTL_SECS,
  invalidateMetadataKeys,
  readThroughMetadataCache,
  tenantCacheKeys,
} from "./cache";
import { detectOrbitEnv, resolveFeatureFlags } from "./flags";
import { getPlatformSettings } from "./settings";
import { AuthenticatedUser, CloudEnv, errorResponse, jsonResponse } from "./types";
import { handleDodoWebhook, handleRazorpayWebhook } from "./webhooks";

const RATE_CARD = {
  gateway_call_nano_usd: 500_000,
  durable_step_nano_usd: 1_500_000,
  security_check_nano_usd: 2_500_000,
  sandbox_exec_nano_usd: 1_000_000,
  sandbox_vcpu_sec_nano_usd: 50_000,
  storage_gb_day_nano_usd: 5_000_000,
};

// In-memory short-lived cache of tenant-scoped operational API keys created for BFF proxying
const tenantBffKeyCache = new Map<string, string>();
const tenantBffKeyInflight = new Map<string, Promise<string>>();

function isInternalOrbitKey(k: { name?: string } | null | undefined): boolean {
  const name = typeof k?.name === "string" ? k.name.trim() : "";
  return (
    name === "orbit-cloud-portal-bff" ||
    name === "cloud-sdk-key" ||
    name.startsWith("__orbit_internal_")
  );
}

function filterUserOrbitKeys<T extends { name?: string }>(keys: T[] | undefined): T[] {
  if (!Array.isArray(keys)) return [];
  return keys.filter((k) => !isInternalOrbitKey(k));
}

async function isProtectedInternalKeyId(
  env: CloudEnv,
  user: AuthenticatedUser,
  keyId: string,
  fetchFn: typeof fetch,
): Promise<boolean> {
  try {
    const listRes = await orbitAdminFetch(
      env,
      `/v1/auth/keys?tenant_id=${encodeURIComponent(user.tenantId)}`,
      { method: "GET" },
      fetchFn,
    );
    if (!listRes.ok) {
      console.error(
        JSON.stringify({
          event: "internal_key_guard_fail_closed",
          tenant_id: user.tenantId,
          key_id: keyId,
          status: listRes.status,
        }),
      );
      return true;
    }
    const data = (await listRes.json().catch(() => ({}))) as {
      keys?: Array<{ key_id?: string; name?: string }>;
    };
    const match = (data.keys ?? []).find((k) => k.key_id === keyId);
    return isInternalOrbitKey(match);
  } catch (err) {
    console.error(
      JSON.stringify({
        event: "internal_key_guard_error_fail_closed",
        tenant_id: user.tenantId,
        key_id: keyId,
        error: err instanceof Error ? err.message : String(err),
      }),
    );
    return true;
  }
}

async function orbitAdminFetch(
  env: CloudEnv,
  path: string,
  init: RequestInit,
  fetchFn: typeof fetch,
): Promise<Response> {
  const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
  const headers = new Headers(init.headers);
  headers.set("content-type", "application/json");
  if (env.ORBIT_ADMIN_API_KEY) {
    headers.set("x-api-key", env.ORBIT_ADMIN_API_KEY);
  }
  const signal =
    init.signal ??
    (!path.startsWith("/v1/events/stream") && typeof AbortSignal.timeout === "function"
      ? AbortSignal.timeout(15_000)
      : undefined);
  return fetchFn(`${base}${path}`, { ...init, headers, ...(signal ? { signal } : {}) });
}

async function ensureTenantAndBffKey(
  env: CloudEnv,
  user: AuthenticatedUser,
  fetchFn: typeof fetch,
): Promise<string> {
  const cached = tenantBffKeyCache.get(user.tenantId);
  if (cached) {
    return cached;
  }

  const inflight = tenantBffKeyInflight.get(user.tenantId);
  if (inflight) {
    return inflight;
  }

  const mintPromise = (async () => {
    const createTenantRes = await orbitAdminFetch(
      env,
      "/v1/tenants",
      {
        method: "POST",
        body: JSON.stringify({
          tenant_id: user.tenantId,
          display_name: user.email,
        }),
      },
      fetchFn,
    );
    if (!createTenantRes.ok && createTenantRes.status !== 409) {
      console.error(
        JSON.stringify({
          event: "ensure_tenant_create_failed",
          tenant_id: user.tenantId,
          status: createTenantRes.status,
        }),
      );
    }

    // Reuse an existing active BFF key when retrievable, otherwise mint one and
    // revoke any superseded "orbit-cloud-portal-bff" keys so api_keys stays O(1) per tenant.
    let existingBffKeyIds: string[] = [];
    try {
      const listRes = await orbitAdminFetch(
        env,
        `/v1/auth/keys?tenant_id=${encodeURIComponent(user.tenantId)}`,
        { method: "GET" },
        fetchFn,
      );
      if (listRes.ok) {
        const listData = (await listRes.json()) as {
          keys?: Array<{
            key_id?: string;
            name?: string;
            status?: string;
            revoked_at?: string | null;
            plaintext_key?: string;
          }>;
        };
        const activeBff = (listData.keys ?? []).filter(
          (k) =>
            k.name === "orbit-cloud-portal-bff" &&
            !k.revoked_at &&
            k.status !== "revoked" &&
            typeof k.key_id === "string",
        );
        existingBffKeyIds = activeBff.map((k) => k.key_id as string);
        const reusable = activeBff.find((k) => typeof k.plaintext_key === "string" && k.plaintext_key.length > 0);
        if (reusable?.plaintext_key) {
          if (tenantBffKeyCache.size >= 500) {
            const oldest = tenantBffKeyCache.keys().next().value;
            if (oldest) tenantBffKeyCache.delete(oldest);
          }
          tenantBffKeyCache.set(user.tenantId, reusable.plaintext_key);
          return reusable.plaintext_key;
        }
      }
    } catch {
      // Best-effort reuse check; fall through to minting a fresh BFF key.
    }

    const keyResp = await orbitAdminFetch(
      env,
      "/v1/auth/keys",
      {
        method: "POST",
        body: JSON.stringify({
          tenant_id: user.tenantId,
          name: "orbit-cloud-portal-bff",
          roles: ["admin"],
        }),
      },
      fetchFn,
    );
    if (keyResp.ok) {
      const data = (await keyResp.json()) as { plaintext_key?: string; raw_key?: string };
      const tenantKey = data.plaintext_key ?? data.raw_key;
      if (tenantKey) {
        for (const oldKeyId of existingBffKeyIds) {
          await orbitAdminFetch(
            env,
            `/v1/auth/keys/${encodeURIComponent(oldKeyId)}?tenant_id=${encodeURIComponent(user.tenantId)}`,
            { method: "DELETE" },
            fetchFn,
          ).catch(() => undefined);
        }
        if (tenantBffKeyCache.size >= 500) {
          const oldest = tenantBffKeyCache.keys().next().value;
          if (oldest) tenantBffKeyCache.delete(oldest);
        }
        tenantBffKeyCache.set(user.tenantId, tenantKey);
        return tenantKey;
      }
    }
    throw new Error(`Failed to mint tenant BFF key for ${user.tenantId} (status ${keyResp.status})`);
  })();

  tenantBffKeyInflight.set(user.tenantId, mintPromise);
  try {
    return await mintPromise;
  } finally {
    tenantBffKeyInflight.delete(user.tenantId);
  }
}

async function orbitTenantFetch(
  env: CloudEnv,
  user: AuthenticatedUser,
  path: string,
  init: RequestInit,
  fetchFn: typeof fetch,
): Promise<Response> {
  const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
  const tenantKey = await ensureTenantAndBffKey(env, user, fetchFn);
  const headers = new Headers(init.headers);
  headers.set("content-type", "application/json");
  if (tenantKey) {
    headers.set("x-api-key", tenantKey);
  }
  const signal =
    init.signal ??
    (!path.startsWith("/v1/events/stream") && typeof AbortSignal.timeout === "function"
      ? AbortSignal.timeout(15_000)
      : undefined);
  const firstRes = await fetchFn(`${base}${path}`, { ...init, headers, ...(signal ? { signal } : {}) });
  if (firstRes.status === 401) {
    // Compare-and-evict: only delete the cached key if another concurrent request
    // has not already refreshed it.
    if (tenantKey && tenantBffKeyCache.get(user.tenantId) === tenantKey) {
      tenantBffKeyCache.delete(user.tenantId);
    }
    const freshKey = await ensureTenantAndBffKey(env, user, fetchFn);
    const retryHeaders = new Headers(init.headers);
    retryHeaders.set("content-type", "application/json");
    if (freshKey) {
      retryHeaders.set("x-api-key", freshKey);
    }
    return fetchFn(`${base}${path}`, { ...init, headers: retryHeaders, ...(signal ? { signal } : {}) });
  }
  return firstRes;
}

async function shouldSendSecurityKeyAlert(
  env: CloudEnv,
  user: AuthenticatedUser,
  fetchFn: typeof fetch,
): Promise<boolean> {
  try {
    const r = await orbitTenantFetch(env, user, "/v1/tenant/profile", { method: "GET" }, fetchFn);
    if (!r.ok) return true;
    const data = (await r.json().catch(() => ({}))) as {
      profile?: { notification_preferences?: { security_key_alerts?: boolean } };
    };
    return data.profile?.notification_preferences?.security_key_alerts !== false;
  } catch {
    return true;
  }
}

function resolvePublicCorsOrigin(req: Request, env: CloudEnv): string | null {
  const configured = (env.CLOUD_PUBLIC_SITE_ORIGINS ?? "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  if (configured.length === 0) {
    return "*";
  }
  const reqOrigin = req.headers.get("origin")?.trim();
  if (reqOrigin && configured.includes(reqOrigin)) {
    return reqOrigin;
  }
  return null;
}

function withPublicCorsHeaders(
  headers: Record<string, string>,
  req: Request,
  env: CloudEnv,
): Record<string, string> {
  const allowedOrigin = resolvePublicCorsOrigin(req, env);
  if (!allowedOrigin) {
    return headers;
  }
  return {
    ...headers,
    "access-control-allow-origin": allowedOrigin,
    "access-control-allow-methods": "GET, POST, OPTIONS",
    "access-control-allow-headers": "Content-Type",
    vary: "Origin",
  };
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
  env: CloudEnv,
  url: URL,
  fetchFn: typeof fetch,
): Promise<Response> {
  const methodUpper = req.method.toUpperCase();
  if (["POST", "PUT", "PATCH", "DELETE"].includes(methodUpper)) {
    const secFetchSite = (req.headers.get("sec-fetch-site") || "").trim().toLowerCase();
    if (secFetchSite === "cross-site") {
      return errorResponse("CSRF_ORIGIN_MISMATCH", "Cross-site state-changing auth request blocked", 403);
    }
    const reqOrigin = req.headers.get("origin")?.trim();
    if (reqOrigin) {
      const allowedOrigins = new Set([url.origin]);
      const envMap = env as unknown as Record<string, string | undefined>;
      for (const configured of [
        env.CLOUD_PUBLIC_URL,
        envMap.APP_ORIGIN,
        envMap.CLOUD_APP_URL,
        envMap.SITE_URL,
      ]) {
        if (configured) {
          try {
            allowedOrigins.add(new URL(configured).origin);
          } catch {
            // ignore malformed configured origin
          }
        }
      }
      if (detectOrbitEnv(env) !== "production") {
        for (const devOrigin of [
          "http://localhost:3000",
          "http://127.0.0.1:3000",
          "http://localhost:5173",
          "http://127.0.0.1:5173",
          "http://localhost:8787",
          "http://127.0.0.1:8787",
        ]) {
          allowedOrigins.add(devOrigin);
        }
      }
      if (!allowedOrigins.has(reqOrigin)) {
        return errorResponse("CSRF_ORIGIN_MISMATCH", "Untrusted Origin for auth mutation", 403);
      }
    }
  }

  if (!env.NEON_AUTH_BASE_URL || !env.NEON_AUTH_BASE_URL.trim()) {
    return errorResponse("NEON_AUTH_NOT_CONFIGURED", "NEON_AUTH_BASE_URL is not configured", 503);
  }
  const base = env.NEON_AUTH_BASE_URL.trim().replace(/\/+$/, "");
  const suffix = url.pathname.slice("/api/neon-auth".length);
  const targetUrl = `${base}${suffix}${url.search}`;
  const isLoopbackHttp = isHttpLoopbackUrl(url);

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

  const hasBody = !["GET", "HEAD"].includes(req.method.toUpperCase());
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
    return errorResponse(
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

interface WorkerWaitUntilCtx {
  waitUntil(promise: Promise<unknown>): void;
}

function scheduleBackground(ctx: WorkerWaitUntilCtx | undefined, promise: Promise<unknown>): void {
  const safe = promise.catch(() => undefined);
  if (ctx && typeof ctx.waitUntil === "function") {
    ctx.waitUntil(safe);
  }
}

export async function handleCloudRequest(
  req: Request,
  env: CloudEnv,
  fetchFn: typeof fetch = fetch,
  ctx?: WorkerWaitUntilCtx,
): Promise<Response> {
  const startedAt = Date.now();
  const requestId = req.headers.get("x-request-id")?.trim() || crypto.randomUUID();
  const url = new URL(req.url);
  const res = await handleCloudRequestInner(req, env, fetchFn, requestId, ctx);

  if (res.status >= 500) {
    console.error(
      JSON.stringify({
        level: "error",
        request_id: requestId,
        route: url.pathname,
        method: req.method,
        status: res.status,
        origin: url.origin,
        duration_ms: Date.now() - startedAt,
      }),
    );
  }

  try {
    const outHeaders = new Headers(res.headers);
    if (!outHeaders.has("x-request-id")) {
      outHeaders.set("x-request-id", requestId);
    }
    const isLoopbackHost =
      url.hostname === "localhost" || url.hostname === "127.0.0.1" || url.hostname === "::1";
    if (!isLoopbackHost && url.protocol === "https:" && !outHeaders.has("strict-transport-security")) {
      outHeaders.set("strict-transport-security", "max-age=31536000; includeSubDomains");
    }
    return new Response(res.body, {
      status: res.status,
      statusText: res.statusText,
      headers: outHeaders,
    });
  } catch {
    try {
      res.headers.set("x-request-id", res.headers.get("x-request-id") || requestId);
      const isLoopbackHost =
        url.hostname === "localhost" || url.hostname === "127.0.0.1" || url.hostname === "::1";
      if (!isLoopbackHost && url.protocol === "https:") {
        res.headers.set("strict-transport-security", "max-age=31536000; includeSubDomains");
      }
    } catch {
      // Immutable response headers; return original response unchanged.
    }
    return res;
  }
}

async function handleCloudRequestInner(
  req: Request,
  env: CloudEnv,
  fetchFn: typeof fetch = fetch,
  requestId: string = crypto.randomUUID(),
  ctx?: WorkerWaitUntilCtx,
): Promise<Response> {
  const url = new URL(req.url);
  const path = url.pathname;
  const isLoopbackHost =
    url.hostname === "localhost" || url.hostname === "127.0.0.1" || url.hostname === "::1";

  if (!isLoopbackHost && url.protocol === "http:") {
    const httpsUrl = new URL(url.toString());
    httpsUrl.protocol = "https:";
    return Response.redirect(httpsUrl.toString(), 301);
  }

  if (!path.startsWith("/api/")) {
    if (path === "/app") {
      return Response.redirect(new URL(`/app/${url.search}`, url.origin).toString(), 301);
    }
    if (path === "/console") {
      return Response.redirect(new URL(`/app/console${url.search}`, url.origin).toString(), 302);
    }
    if (path === "/dashboard") {
      return Response.redirect(new URL(`/app/dashboard${url.search}`, url.origin).toString(), 302);
    }
    if (path === "/login") {
      return Response.redirect(new URL(`/app/${url.search}`, url.origin).toString(), 302);
    }
    if (path === "/onboarding" || path === "/onboarding/") {
      return Response.redirect(new URL(`/app/onboarding${url.search}`, url.origin).toString(), 302);
    }
    if (env.ASSETS) {
      if (path.startsWith("/app/")) {
        const sub = path.slice("/app/".length);
        const isAssetFile = sub.includes(".");
        const targetReq = isAssetFile
          ? req
          : new Request(new URL("/app/index.html", url.origin).toString(), {
              method: "GET",
              headers: req.headers,
            });
        const assetRes = await env.ASSETS.fetch(targetReq);
        const headers = new Headers(assetRes.headers);
        headers.set("x-robots-tag", "noindex, nofollow");
        return new Response(assetRes.body, {
          status: assetRes.status,
          headers,
        });
      }
      const res = await env.ASSETS.fetch(req);
      if (res.status === 404 && !path.includes(".")) {
        const notFoundRes = await env.ASSETS.fetch(
          new Request(new URL("/404.html", url.origin).toString(), { method: "GET" }),
        );
        if (notFoundRes.ok) {
          return new Response(notFoundRes.body, {
            status: 404,
            headers: notFoundRes.headers,
          });
        }
      }
      return res;
    }
    return errorResponse("NOT_FOUND", "Static assets binding unavailable", 404);
  }

  if (path === "/api/health/live" && req.method === "GET") {
    return new Response(
      JSON.stringify({
        status: "alive",
        service: "orbit-cloud-bff",
        env: detectOrbitEnv(env),
        timestamp: new Date().toISOString(),
        request_id: requestId,
      }),
      {
        status: 200,
        headers: {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "no-store",
        },
      },
    );
  }

  if (path === "/api/health/ready" && req.method === "GET") {
    const started = Date.now();
    const orbitConfigured = Boolean(env.ORBIT_API_BASE_URL?.trim());
    const authConfigured = Boolean(env.NEON_AUTH_BASE_URL?.trim());
    let orbitdReady = false;
    let orbitdStatus = 0;

    if (orbitConfigured) {
      try {
        const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
        const r = await fetchFn(`${base}/v1/health/ready`, {
          method: "GET",
          signal: AbortSignal.timeout(3000),
          headers: { "x-request-id": requestId },
        });
        orbitdStatus = r.status;
        orbitdReady = r.ok;
      } catch {
        orbitdReady = false;
      }
    }

    const ready = orbitConfigured && orbitdReady;
    return new Response(
      JSON.stringify({
        status: ready ? "ready" : "not_ready",
        service: "orbit-cloud-bff",
        env: detectOrbitEnv(env),
        checks: {
          bff: "ok",
          orbitd: orbitdReady ? "ok" : `unhealthy (${orbitdStatus || "unreachable"})`,
          auth_config: authConfigured ? "configured" : "not_set",
        },
        latency_ms: Date.now() - started,
        request_id: requestId,
      }),
      {
        status: ready ? 200 : 503,
        headers: {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "no-store",
        },
      },
    );
  }

  if (path === "/api/public/flags" && req.method === "GET") {
    const flags = await resolveFeatureFlags(env, "public");
    return new Response(JSON.stringify({ env: detectOrbitEnv(env), flags }), {
      status: 200,
      headers: withPublicCorsHeaders(
        {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "public, max-age=30, s-maxage=60, stale-while-revalidate=120",
        },
        req,
        env,
      ),
    });
  }

  if (path === "/api/cloud/telemetry/errors" && req.method === "POST") {
    const telLimit = checkRateLimit(`client-telemetry:${getClientIp(req)}`, 20, 60_000);
    if (!telLimit.allowed) {
      return rateLimitedResponse(telLimit.retryAfterSecs);
    }
    const bodyOrErr = await readBodyWithLimit(req, 16_384);
    if (bodyOrErr instanceof Response) return bodyOrErr;
    let parsed: Record<string, unknown> = {};
    try {
      parsed = JSON.parse(bodyOrErr) as Record<string, unknown>;
    } catch {
      return errorResponse("INVALID_PAYLOAD", "Malformed JSON telemetry body", 400);
    }
    const scrub = (v: unknown, maxLen: number) =>
      String(v ?? "")
        .replace(/\borb_(?:live|test|wt)_[A-Za-z0-9_-]+/g, "[ORBIT_KEY_REDACTED]")
        .replace(/\b(?:sk-ant-|sk-or-|sk-|nvapi-|gsk_|AIza)[A-Za-z0-9_-]{8,}/g, "[PROVIDER_KEY_REDACTED]")
        .replace(/Bearer\s+[A-Za-z0-9\-._~+/]+=*/gi, "Bearer [JWT_REDACTED]")
        .replace(/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g, "[EMAIL_REDACTED]")
        .slice(0, maxLen);

    const safeEvent = {
      level: "client_error",
      request_id: requestId,
      env: detectOrbitEnv(env),
      route: scrub(parsed.route, 120),
      component: scrub(parsed.component, 120),
      message: scrub(parsed.message, 400),
      app_version: scrub(parsed.appVersion, 32),
      timestamp: new Date().toISOString(),
    };
    console.error(JSON.stringify(safeEvent));
    if (env.ERROR_ALERT_WEBHOOK_URL) {
      void fetchFn(env.ERROR_ALERT_WEBHOOK_URL, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(safeEvent),
      }).catch(() => undefined);
    }
    return jsonResponse({ ok: true, request_id: requestId }, 202);
  }

  if (
    (path === "/api/public/site-config" ||
      path === "/api/public/status" ||
      path === "/api/public/cms" ||
      path === "/api/public/status-incidents" ||
      path === "/api/public/changelog" ||
      path === "/api/public/credit-packs" ||
      path.startsWith("/api/public/media/") ||
      path === "/api/public/enterprise-leads" ||
      path === "/api/public/support-tickets" ||
      path === "/api/public/client-errors") &&
    req.method === "OPTIONS"
  ) {
    return new Response(null, {
      status: 204,
      headers: withPublicCorsHeaders({}, req, env),
    });
  }
  if (path === "/api/public/cms" && req.method === "GET") {
    const r = await orbitAdminFetch(env, "/v1/public/cms", { method: "GET" }, fetchFn);
    const body = await r.json().catch(() => ({ version_seq: 0, content_json: {} }));
    return new Response(JSON.stringify(body), {
      status: r.status,
      headers: withPublicCorsHeaders(
        {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "public, max-age=30, s-maxage=60, stale-while-revalidate=120",
        },
        req,
        env,
      ),
    });
  }
  const publicMediaMatch = path.match(/^\/api\/public\/media\/([^/]+)$/);
  if (publicMediaMatch && req.method === "GET") {
    const mediaId = encodeURIComponent(decodeURIComponent(publicMediaMatch[1]));
    const r = await orbitAdminFetch(env, `/v1/public/media/${mediaId}`, { method: "GET" }, fetchFn);
    const bytes = await r.arrayBuffer();
    return new Response(bytes, {
      status: r.status,
      headers: withPublicCorsHeaders(
        {
          "content-type": r.headers.get("content-type") || "application/octet-stream",
          "x-content-type-options": "nosniff",
          "cache-control": "public, max-age=31536000, immutable",
        },
        req,
        env,
      ),
    });
  }
  if (path === "/api/public/status-incidents" && req.method === "GET") {
    const r = await orbitAdminFetch(env, "/v1/public/status-incidents", { method: "GET" }, fetchFn);
    const body = await r.json().catch(() => ({ incidents: [] }));
    return new Response(JSON.stringify(body), {
      status: r.status,
      headers: withPublicCorsHeaders(
        {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "public, max-age=15, s-maxage=30",
        },
        req,
        env,
      ),
    });
  }
  if (path === "/api/public/changelog" && req.method === "GET") {
    const r = await orbitAdminFetch(
      env,
      `/v1/public/changelog${url.search}`,
      { method: "GET" },
      fetchFn,
    );
    const body = await r.json().catch(() => ({ entries: [], total: 0, has_more: false }));
    return new Response(JSON.stringify(body), {
      status: r.status,
      headers: withPublicCorsHeaders(
        {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "public, max-age=60, s-maxage=120",
        },
        req,
        env,
      ),
    });
  }
  if (path === "/api/public/credit-packs" && req.method === "GET") {
    const r = await orbitAdminFetch(env, "/v1/public/credit-packs", { method: "GET" }, fetchFn);
    const body = await r.json().catch(() => ({ packs: [] }));
    return new Response(JSON.stringify(body), {
      status: r.status,
      headers: withPublicCorsHeaders(
        {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "public, max-age=60, s-maxage=120",
        },
        req,
        env,
      ),
    });
  }
  if (path === "/api/public/status" && req.method === "GET") {
    const r = await orbitAdminFetch(env, "/v1/public/status", { method: "GET" }, fetchFn);
    const body = await r.json().catch(() => ({}));
    return new Response(JSON.stringify(body), {
      status: r.status,
      headers: withPublicCorsHeaders(
        {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "public, max-age=30, s-maxage=60, stale-while-revalidate=120",
        },
        req,
        env,
      ),
    });
  }
  if (path === "/api/public/site-config" && req.method === "GET") {
    const cached = await readThroughMetadataCache<{ status: number; body: unknown }>(
      env,
      "meta:public:site-config",
      CACHE_TTL_SECS.siteConfig,
      async () => {
        const r = await orbitAdminFetch(env, "/v1/public/site-config", { method: "GET" }, fetchFn);
        const body = await r.json().catch(() => ({}));
        return { status: r.status, body };
      },
    );
    return new Response(JSON.stringify(cached.value.body), {
      status: cached.value.status,
      headers: withPublicCorsHeaders(
        {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "public, max-age=30, s-maxage=60, stale-while-revalidate=120",
        },
        req,
        env,
      ),
    });
  }
  if (path === "/api/public/enterprise-leads" && req.method === "POST") {
    const leadLimit = checkRateLimit(`public-lead:${getClientIp(req)}`, 10, 60_000);
    if (!leadLimit.allowed) {
      return rateLimitedResponse(leadLimit.retryAfterSecs);
    }
    const bodyOrErr = await readBodyWithLimit(req, 65_536);
    if (bodyOrErr instanceof Response) return bodyOrErr;
    const body = bodyOrErr;
    const r = await orbitAdminFetch(
      env,
      "/v1/public/enterprise-leads",
      { method: "POST", body },
      fetchFn,
    );
    const respBody = (await r.json().catch(() => ({}))) as {
      lead_id?: string;
      company_name?: string;
    };
    if (r.status === 201) {
      try {
        const parsedLead = JSON.parse(body) as {
          company_name?: string;
          contact_name?: string;
          email?: string;
          deployment_model?: string;
        };
        scheduleBackground(
          ctx,
          sendFounderLeadAlertEmail(env, fetchFn, {
            companyName: parsedLead.company_name ?? respBody.company_name ?? "Unknown",
            contactName: parsedLead.contact_name ?? "Unknown",
            email: parsedLead.email ?? "",
            deploymentModel: parsedLead.deployment_model ?? "vpc",
            leadId: respBody.lead_id ?? String(Date.now()),
          }),
        );
      } catch {
        // Non-blocking
      }
    }
    return new Response(JSON.stringify(respBody), {
      status: r.status,
      headers: withPublicCorsHeaders(
        { "content-type": "application/json; charset=utf-8" },
        req,
        env,
      ),
    });
  }
  if (path === "/api/public/support-tickets" && req.method === "POST") {
    const ticketLimit = checkRateLimit(`public-ticket:${getClientIp(req)}`, 8, 60_000);
    if (!ticketLimit.allowed) {
      return rateLimitedResponse(ticketLimit.retryAfterSecs);
    }
    const bodyOrErr = await readBodyWithLimit(req, 32_768);
    if (bodyOrErr instanceof Response) return bodyOrErr;
    const r = await orbitAdminFetch(
      env,
      "/v1/public/support-tickets",
      { method: "POST", body: bodyOrErr },
      fetchFn,
    );
    const respBody = await r.json().catch(() => ({}));
    return new Response(JSON.stringify(respBody), {
      status: r.status,
      headers: withPublicCorsHeaders(
        { "content-type": "application/json; charset=utf-8" },
        req,
        env,
      ),
    });
  }
  if (path === "/api/public/client-errors" && req.method === "POST") {
    const errLimit = checkRateLimit(`public-client-err:${getClientIp(req)}`, 20, 60_000);
    if (!errLimit.allowed) {
      return rateLimitedResponse(errLimit.retryAfterSecs);
    }
    const bodyOrErr = await readBodyWithLimit(req, 16_384);
    if (bodyOrErr instanceof Response) return bodyOrErr;
    const r = await orbitAdminFetch(
      env,
      "/v1/public/client-errors",
      { method: "POST", body: bodyOrErr },
      fetchFn,
    );
    const respBody = await r.json().catch(() => ({}));
    return new Response(JSON.stringify(respBody), {
      status: r.status,
      headers: withPublicCorsHeaders(
        { "content-type": "application/json; charset=utf-8" },
        req,
        env,
      ),
    });
  }
  if (path === "/api/neon-auth" || path.startsWith("/api/neon-auth/")) {
    return handleNeonAuthProxy(req, env, url, fetchFn);
  }
  if (path === "/api/cloud/webhooks/dodo" && req.method === "POST") {
    // Verified webhooks are excluded from IP user throttles; enforce bounded payload size only.
    const lengthCheck = Number(req.headers.get("content-length") ?? "");
    if (Number.isFinite(lengthCheck) && lengthCheck > 524_288) {
      return errorResponse("PAYLOAD_TOO_LARGE", "Webhook payload exceeds 512 KiB limit", 413);
    }
    return handleDodoWebhook(req, env, fetchFn);
  }
  if (path === "/api/cloud/webhooks/razorpay" && req.method === "POST") {
    const lengthCheck = Number(req.headers.get("content-length") ?? "");
    if (Number.isFinite(lengthCheck) && lengthCheck > 524_288) {
      return errorResponse("PAYLOAD_TOO_LARGE", "Webhook payload exceeds 512 KiB limit", 413);
    }
    return handleRazorpayWebhook(req, env, fetchFn);
  }
  if (path === "/api/mcp" && req.method === "POST") {
    const authHeader = req.headers.get("authorization") ?? "";
    const bearer = authHeader.toLowerCase().startsWith("bearer ")
      ? authHeader.slice(7).trim()
      : "";
    const apiKeyHeader = (req.headers.get("x-orbit-api-key") ?? req.headers.get("x-api-key") ?? "").trim();
    const token = bearer || apiKeyHeader;
    if (!token.startsWith("orb_")) {
      return new Response(
        JSON.stringify({
          code: "ORBIT_API_KEY_REQUIRED",
          error: "ORBIT_API_KEY_REQUIRED",
          message: "Provide a valid Authorization: Bearer orb_... API key.",
        }),
        {
          status: 401,
          headers: {
            "content-type": "application/json; charset=utf-8",
            "www-authenticate": 'Bearer realm="ORBIT"',
            "cache-control": "private, no-store",
            "x-robots-tag": "noindex, nofollow",
          },
        },
      );
    }
    const mcpLimit = checkRateLimit(`mcp:${token.slice(0, 16)}`, 120, 60_000);
    if (!mcpLimit.allowed) {
      return rateLimitedResponse(mcpLimit.retryAfterSecs);
    }
    const bodyOrErr = await readBodyWithLimit(req, 262_144);
    if (bodyOrErr instanceof Response) return bodyOrErr;
    const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
    const body = bodyOrErr;
    const upstream = await fetchFn(`${base}/v1/mcp`, {
      method: "POST",
      headers: {
        "content-type": req.headers.get("content-type") || "application/json",
        authorization: `Bearer ${token}`,
      },
      body,
      ...(typeof AbortSignal.timeout === "function" ? { signal: AbortSignal.timeout(30_000) } : {}),
    });
    const respText = await upstream.text();
    return new Response(respText, {
      status: upstream.status,
      headers: {
        "content-type": upstream.headers.get("content-type") || "application/json; charset=utf-8",
        "cache-control": "private, no-store",
        "x-robots-tag": "noindex, nofollow",
      },
    });
  }

  if (path === "/api/v1" || path.startsWith("/api/v1/")) {
    const subPath = path === "/api/v1" ? "" : path.slice("/api/v1".length);
    if (subPath === "/admin" || subPath.startsWith("/admin/")) {
      return errorResponse(
        "ADMIN_ROUTE_FORBIDDEN",
        "Admin routes are not exposed on the customer Cloud API.",
        403,
      );
    }

    const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
    const targetUrl = `${base}/v1${subPath}${url.search}`;
    const isHealth =
      req.method === "GET" &&
      (subPath === "/health" || subPath === "/health/live" || subPath === "/health/ready");

    const forwardHeaders = new Headers();
    const allowlist = [
      "authorization",
      "x-orbit-api-key",
      "content-type",
      "accept",
      "x-orbit-project",
      "x-orbit-role",
      "x-orbit-context-from",
      "x-orbit-task-id",
      "x-orbit-attempt-epoch",
      "x-orbit-step-key",
      "x-orbit-priority",
      "x-orbit-provider-key",
      "x-orbit-provider",
      "x-orbit-provider-keys",
      "idempotency-key",
      "anthropic-version",
      "anthropic-beta",
      "x-api-key",
      "x-request-id",
      "traceparent",
      "last-event-id",
    ];
    for (const h of allowlist) {
      const val = req.headers.get(h);
      if (val !== null) forwardHeaders.set(h, val);
    }

    if (!isHealth) {
      const authHeader = req.headers.get("authorization") ?? "";
      const bearer = authHeader.toLowerCase().startsWith("bearer ")
        ? authHeader.slice(7).trim()
        : "";
      const apiKeyHeader = (req.headers.get("x-orbit-api-key") ?? "").trim();
      const anthropicKeyHeader = (req.headers.get("x-api-key") ?? "").trim();
      const token = bearer || apiKeyHeader || anthropicKeyHeader;
      if (!token.startsWith("orb_")) {
        return new Response(
          JSON.stringify({
            error: "ORBIT_API_KEY_REQUIRED",
            code: "ORBIT_API_KEY_REQUIRED",
            message: "Provide a valid Authorization: Bearer orb_... or X-Orbit-Api-Key header.",
          }),
          {
            status: 401,
            headers: {
              "content-type": "application/json; charset=utf-8",
              "www-authenticate": 'Bearer realm="ORBIT"',
              "cache-control": "private, no-store",
              "x-robots-tag": "noindex, nofollow",
            },
          },
        );
      }
      if (!forwardHeaders.has("authorization")) {
        forwardHeaders.set("authorization", `Bearer ${token}`);
      }
    }

    const hasBody = req.method !== "GET" && req.method !== "HEAD";
    const bodyBuf = hasBody ? await req.arrayBuffer() : undefined;
    let upstream: Response;
    try {
      upstream = await fetchFn(targetUrl, {
        method: req.method,
        headers: forwardHeaders,
        ...(hasBody ? { body: bodyBuf } : {}),
        ...(typeof AbortSignal.timeout === "function"
          ? { signal: AbortSignal.timeout(120_000) }
          : {}),
      });
    } catch (err) {
      return errorResponse(
        "UPSTREAM_UNREACHABLE",
        `Failed to reach ORBIT kernel: ${err instanceof Error ? err.message : String(err)}`,
        502,
      );
    }

    const respHeaders = new Headers();
    const ct = upstream.headers.get("content-type");
    if (ct) respHeaders.set("content-type", ct);
    const cc = upstream.headers.get("cache-control");
    if (cc) respHeaders.set("cache-control", cc);
    const rid = upstream.headers.get("x-request-id");
    if (rid) respHeaders.set("x-request-id", rid);
    upstream.headers.forEach((value, key) => {
      if (key.toLowerCase().startsWith("x-orbit-")) {
        respHeaders.set(key, value);
      }
    });
    respHeaders.set("x-robots-tag", "noindex, nofollow");

    return new Response(upstream.body, {
      status: upstream.status,
      headers: respHeaders,
    });
  }

  const authResult = await authenticateRequest(req, env, fetchFn);
  if (authResult instanceof Response) {
    return authResult;
  }
  let user = authResult;
  const isStrictCloudRoute =
    path.startsWith("/api/cloud/checkout/") ||
    path === "/api/cloud/api-keys";
  const isBootstrapRoute = path === "/api/cloud/bootstrap" && req.method === "POST";
  const cloudRate = checkRateLimit(
    `cloud:${isBootstrapRoute ? "bootstrap" : isStrictCloudRoute ? "strict" : "std"}:${user.tenantId}`,
    isBootstrapRoute ? 90 : isStrictCloudRoute ? 30 : 120,
    60_000,
  );
  if (!cloudRate.allowed) {
    return rateLimitedResponse(cloudRate.retryAfterSecs);
  }
  const requestedWorkspace = req.headers.get("x-orbit-workspace-tenant")?.trim();
  if (requestedWorkspace && requestedWorkspace !== user.tenantId) {
    const mResp = await orbitAdminFetch(
      env,
      `/v1/admin/team/memberships?email=${encodeURIComponent(user.email)}`,
      { method: "GET" },
      fetchFn,
    );
    const mBody = (await mResp.json().catch(() => ({}))) as {
      memberships?: Array<{ tenant_id: string }>;
    };
    const allowed = (mBody.memberships ?? []).some((m) => m.tenant_id === requestedWorkspace);
    if (!allowed) {
      return errorResponse(
        "WORKSPACE_ACCESS_DENIED",
        "You are not an active member of the requested workspace",
        403,
      );
    }
    user = { ...user, tenantId: requestedWorkspace };
  }

  if (path === "/api/cloud/bootstrap" && req.method === "POST") {
    const settings = await getPlatformSettings(env, fetchFn);
    const existingCheck = await orbitAdminFetch(
      env,
      `/v1/admin/tenants/${encodeURIComponent(user.tenantId)}`,
      { method: "GET" },
      fetchFn,
    );
    const isNewTenant = existingCheck.status === 404;

    if (isNewTenant) {
      if (settings.signup_mode === "waitlist") {
        return errorResponse(
          "SIGNUP_WAITLIST_ONLY",
          "New signups are currently waitlist-only.",
          403,
        );
      }
      if (settings.signup_mode === "invite_only") {
        const body = (await req.json().catch(() => ({}))) as { invite_code?: string };
        const provided = String(body.invite_code ?? "").trim();
        const allowed = (env.CLOUD_INVITE_CODES ?? "")
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean);
        if (!provided || !allowed.includes(provided)) {
          return errorResponse(
            "SIGNUP_INVITE_REQUIRED",
            "A valid invite code is required for new signups.",
            403,
          );
        }
      }
    }

    await ensureTenantAndBffKey(env, user, fetchFn);
    if (isNewTenant && settings.starter_grant_nano_usd > 0) {
      const topupRes = await orbitAdminFetch(
        env,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/credits/topup`,
        {
          method: "POST",
          body: JSON.stringify({
            amount_nano_usd: settings.starter_grant_nano_usd,
            external_ref: `starter_grant:${user.tenantId}`,
            kind: "starter_grant",
            description: "ORBIT Cloud starter grant",
            enforce_credits: true,
          }),
        },
        fetchFn,
      );
      if (!topupRes.ok && topupRes.status !== 409) {
        console.error(
          JSON.stringify({
            event: "starter_grant_topup_failed",
            tenant_id: user.tenantId,
            status: topupRes.status,
          }),
        );
      }
    }

    const [creditsResp, keysResp, guardResp, profileResp] = await Promise.all([
      orbitTenantFetch(env, user, "/v1/tenant/credits", { method: "GET" }, fetchFn),
      orbitTenantFetch(env, user, "/v1/tenant/provider-keys", { method: "GET" }, fetchFn),
      orbitTenantFetch(env, user, "/v1/tenant/guardrails", { method: "GET" }, fetchFn),
      orbitTenantFetch(env, user, "/v1/tenant/profile", { method: "GET" }, fetchFn),
    ]);
    const profileBody = (await profileResp.json().catch(() => ({}))) as {
      onboarding_completed?: boolean;
      profile?: unknown;
    };
    return jsonResponse({
      tenant_id: user.tenantId,
      email: user.email,
      orbit_api_base_url: env.ORBIT_API_BASE_URL,
      rate_card: RATE_CARD,
      checkout_links: {
        usd_25: env.DODO_CHECKOUT_URL_25 ?? "",
        usd_100: env.DODO_CHECKOUT_URL_100 ?? "",
        usd_500: env.DODO_CHECKOUT_URL_500 ?? "",
        inr_link: env.RAZORPAY_PAYMENT_LINK_INR ?? "",
      },
      credits: await creditsResp.json().catch(() => ({})),
      provider_keys: await keysResp.json().catch(() => ({ keys: [] })),
      guardrails: await guardResp.json().catch(() => ({})),
      onboarding_completed: Boolean(profileBody.onboarding_completed),
      profile: profileBody.profile ?? null,
    });
  }

  if (path === "/api/cloud/profile") {
    if (req.method === "GET") {
      const cached = await readThroughMetadataCache<{ status: number; body: unknown }>(
        env,
        `meta:profile:${user.tenantId}`,
        CACHE_TTL_SECS.profile,
        async () => {
          const r = await orbitTenantFetch(env, user, "/v1/tenant/profile", { method: "GET" }, fetchFn);
          return { status: r.status, body: await r.json().catch(() => ({})) };
        },
      );
      return jsonResponse(cached.value.body, cached.value.status);
    }
    if (req.method === "PUT") {
      await invalidateMetadataKeys(env, tenantCacheKeys(user.tenantId));
      const contentLen = Number(req.headers.get("content-length") ?? "0");
      if (Number.isFinite(contentLen) && contentLen > 256 * 1024) {
        return errorResponse(
          "PAYLOAD_TOO_LARGE",
          "Profile payload exceeds 256 KB limit.",
          413,
        );
      }
      const rawText = await req.text();
      if (new TextEncoder().encode(rawText).byteLength > 256 * 1024) {
        return errorResponse(
          "PAYLOAD_TOO_LARGE",
          "Profile payload exceeds 256 KB limit.",
          413,
        );
      }
      let raw: Record<string, unknown> = {};
      try {
        raw = rawText ? (JSON.parse(rawText) as Record<string, unknown>) : {};
      } catch {
        return errorResponse("INVALID_JSON", "Malformed JSON body.", 400);
      }
      const payload: Record<string, unknown> = { ...raw, actor_email: user.email };
      const clientIp =
        req.headers.get("cf-connecting-ip") ??
        req.headers.get("x-forwarded-for")?.split(",")[0]?.trim() ??
        "";
      const extraHeaders: Record<string, string> = {
        "x-orbit-actor-email": user.email,
      };
      if (clientIp) {
        extraHeaders["x-orbit-consent-ip"] = clientIp;
      }
      const r = await orbitTenantFetch(
        env,
        user,
        "/v1/tenant/profile",
        {
          method: "PUT",
          headers: extraHeaders,
          body: JSON.stringify(payload),
        },
        fetchFn,
      );
      const profResp = (await r.json().catch(() => ({}))) as {
        onboarding_completed?: boolean;
        profile?: { workspace_name?: string; account_type?: string };
      };
      if (r.ok && payload.onboarding_completed === true && profResp.onboarding_completed) {
        scheduleBackground(
          ctx,
          sendWelcomeEmail(env, fetchFn, {
            to: user.email,
            tenantId: user.tenantId,
            workspaceName: profResp.profile?.workspace_name ?? "My Workspace",
            accountType: profResp.profile?.account_type ?? "individual",
          }),
        );
      }
      return jsonResponse(profResp, r.status);
    }
  }

  if (path === "/api/cloud/console/summary" && req.method === "GET") {
    const [creditsRes, keysRes, apiKeysRes, projRes, actRes] = await Promise.all([
      orbitTenantFetch(env, user, "/v1/tenant/credits", { method: "GET" }, fetchFn),
      orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/provider-keys`,
        { method: "GET" },
        fetchFn,
      ),
      orbitAdminFetch(
        env,
        `/v1/auth/keys?tenant_id=${encodeURIComponent(user.tenantId)}`,
        { method: "GET" },
        fetchFn,
      ),
      orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/projects`,
        { method: "GET" },
        fetchFn,
      ),
      orbitTenantFetch(env, user, "/v1/tenant/activation", { method: "GET" }, fetchFn),
    ]);

    const wallet = (await creditsRes.json().catch(() => ({}))) as {
      balance_nano_usd?: number;
      enforced?: boolean;
    };
    const providerKeysData = (await keysRes.json().catch(() => ({ keys: [] }))) as {
      keys?: Array<{ enabled?: boolean; last_health_status?: string | null }>;
    };
    const apiKeysData = (await apiKeysRes.json().catch(() => ({ keys: [] }))) as {
      keys?: Array<{ name?: string }>;
    };
    apiKeysData.keys = filterUserOrbitKeys(apiKeysData.keys);
    const projectsData = (await projRes.json().catch(() => ({ projects: [] }))) as {
      projects?: Array<{
        project_id: string;
        slug: string;
        name: string;
        daily_budget_nano_usd?: number | null;
        daily_spent_nano_usd?: number;
      }>;
    };
    const onboardingChecklist = await actRes.json().catch(() => ({}));

    const activeAlerts: Array<{
      code: string;
      severity: "warning" | "error";
      title: string;
      message: string;
    }> = [];
    if (wallet.enforced && typeof wallet.balance_nano_usd === "number" && wallet.balance_nano_usd <= 0) {
      activeAlerts.push({
        code: "TENANT_CREDITS_EXHAUSTED",
        severity: "error",
        title: "Wallet balance is $0.00",
        message: "Top up prepaid credits so your agents can continue executing.",
      });
    }
    const providerKeys = Array.isArray(providerKeysData.keys) ? providerKeysData.keys : [];
    if (providerKeys.length > 0 && providerKeys.every((k) => k.enabled === false)) {
      activeAlerts.push({
        code: "TENANT_BYOK_REQUIRED",
        severity: "error",
        title: "All provider keys are paused",
        message: "Enable at least one AI provider key to resume agent calls.",
      });
    }
    const projects = Array.isArray(projectsData.projects) ? projectsData.projects : [];
    for (const p of projects) {
      if (
        typeof p.daily_budget_nano_usd === "number" &&
        typeof p.daily_spent_nano_usd === "number" &&
        p.daily_spent_nano_usd >= p.daily_budget_nano_usd
      ) {
        activeAlerts.push({
          code: "PROJECT_BUDGET_EXHAUSTED",
          severity: "warning",
          title: `Daily limit reached for ${p.name}`,
          message: `Project '${p.slug}' hit its daily spend cap. Raise the cap or wait until 00:00 UTC.`,
        });
      }
    }

    return jsonResponse({
      wallet,
      provider_keys: providerKeys,
      api_keys: Array.isArray(apiKeysData.keys) ? apiKeysData.keys : [],
      projects,
      active_alerts: activeAlerts,
      onboarding_checklist: onboardingChecklist,
    });
  }

  if (path === "/api/cloud/dashboard" && req.method === "GET") {
    const qs = url.search || "";
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tenants/${encodeURIComponent(user.tenantId)}/dashboard${qs}`,
      { method: "GET" },
      fetchFn,
    );
    const data = (await r.json().catch(() => ({}))) as {
      orbit_api_key_stats?: Array<{ name?: string }>;
    };
    if (r.ok && Array.isArray(data.orbit_api_key_stats)) {
      data.orbit_api_key_stats = filterUserOrbitKeys(data.orbit_api_key_stats);
    }
    return jsonResponse(data, r.status);
  }

  if (path === "/api/cloud/dashboard/ledger.csv" && req.method === "GET") {
    const qs = url.search || "";
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tenants/${encodeURIComponent(user.tenantId)}/dashboard${qs}`,
      { method: "GET" },
      fetchFn,
    );
    if (!r.ok) {
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
    const dash = (await r.json().catch(() => ({ ledger: [] }))) as {
      ledger?: Array<{
        entry_id?: string;
        ts?: string;
        entry_type?: string;
        operation?: string;
        project_name?: string | null;
        task_or_ref?: string | null;
        quantity?: number;
        unit_rate_label?: string;
        delta_nano_usd?: number;
        balance_after_nano_usd?: number;
      }>;
    };
    const esc = (v: unknown): string => {
      const s = String(v ?? "");
      if (/[",\n\r]/.test(s)) return `"${s.replace(/"/g, '""')}"`;
      return s;
    };
    const lines = [
      "entry_id,timestamp,type,operation,project,task_or_ref,quantity,rate_label,delta_usd,delta_coins,balance_after_usd,balance_after_coins",
    ];
    for (const row of dash.ledger ?? []) {
      const deltaUsd = ((row.delta_nano_usd ?? 0) / 1_000_000_000).toFixed(6);
      const deltaCoins = ((row.delta_nano_usd ?? 0) / 1_000_000).toFixed(2);
      const balUsd = ((row.balance_after_nano_usd ?? 0) / 1_000_000_000).toFixed(6);
      const balCoins = ((row.balance_after_nano_usd ?? 0) / 1_000_000).toFixed(2);
      lines.push(
        [
          esc(row.entry_id),
          esc(row.ts),
          esc(row.entry_type),
          esc(row.operation),
          esc(row.project_name ?? ""),
          esc(row.task_or_ref ?? ""),
          esc(row.quantity ?? 1),
          esc(row.unit_rate_label ?? ""),
          esc(deltaUsd),
          esc(deltaCoins),
          esc(balUsd),
          esc(balCoins),
        ].join(","),
      );
    }
    return new Response(lines.join("\n") + "\n", {
      status: 200,
      headers: {
        "content-type": "text/csv; charset=utf-8",
        "content-disposition": 'attachment; filename="orbit-ledger.csv"',
        "cache-control": "no-store",
      },
    });
  }

  if (path === "/api/cloud/provider-keys") {
    if (req.method === "GET") {
      const r = await orbitTenantFetch(
        env,
        user,
        "/v1/tenant/provider-keys",
        { method: "GET" },
        fetchFn,
      );
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
    if (req.method === "POST") {
      const bodyText = await req.text();
      let parsed: Record<string, unknown>;
      try {
        parsed = JSON.parse(bodyText) as Record<string, unknown>;
      } catch {
        return errorResponse("INVALID_JSON", "Malformed JSON request body.", 400);
      }
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/provider-keys`,
        { method: "POST", body: JSON.stringify(parsed) },
        fetchFn,
      );
      if (r.ok) {
        const keyName = typeof parsed.name === "string" ? parsed.name : "Named Key";
        const provider = typeof parsed.provider === "string" ? parsed.provider : "provider";
        scheduleBackground(
          ctx,
          shouldSendSecurityKeyAlert(env, user, fetchFn).then((ok) =>
            ok
              ? sendSecurityAlertEmail(env, fetchFn, {
                  to: user.email,
                  tenantId: user.tenantId,
                  eventKind: "byok_saved",
                  detail: `Encrypted BYOK credential '${keyName}' saved for provider '${provider}'`,
                  idempotencySuffix: `${provider}:${Date.now()}`,
                })
              : undefined,
          ),
        );
      }
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
  }

  if (path === "/api/cloud/provider-keys/order" && req.method === "PUT") {
    const bodyText = await req.text();
    try {
      JSON.parse(bodyText);
    } catch {
      return errorResponse("INVALID_JSON", "Malformed JSON request body.", 400);
    }
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tenants/${encodeURIComponent(user.tenantId)}/provider-keys/order`,
      { method: "PUT", body: bodyText },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path.startsWith("/api/cloud/provider-keys/")) {
    if (path.endsWith("/verify") && req.method === "POST") {
      const keyId = decodeURIComponent(
        path.slice("/api/cloud/provider-keys/".length, -"/verify".length),
      );
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/provider-keys/${encodeURIComponent(keyId)}/verify`,
        { method: "POST" },
        fetchFn,
      );
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }

    const segment = decodeURIComponent(path.slice("/api/cloud/provider-keys/".length));
    if (req.method === "PATCH") {
      const bodyText = await req.text();
      try {
        JSON.parse(bodyText);
      } catch {
        return errorResponse("INVALID_JSON", "Malformed JSON request body.", 400);
      }
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/provider-keys/${encodeURIComponent(segment)}`,
        { method: "PATCH", body: bodyText },
        fetchFn,
      );
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
    if (req.method === "PUT") {
      const body = await req.text();
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenant/provider-keys/${encodeURIComponent(segment)}`,
        { method: "PUT", body },
        fetchFn,
      );
      if (r.ok) {
        scheduleBackground(
          ctx,
          shouldSendSecurityKeyAlert(env, user, fetchFn).then((ok) =>
            ok
              ? sendSecurityAlertEmail(env, fetchFn, {
                  to: user.email,
                  tenantId: user.tenantId,
                  eventKind: "byok_saved",
                  detail: `Encrypted BYOK credential saved for provider '${segment}'`,
                  idempotencySuffix: `${segment}:${Date.now()}`,
                })
              : undefined,
          ),
        );
      }
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
    if (req.method === "DELETE") {
      const targetUrl = segment.startsWith("pvk_")
        ? `/v1/tenants/${encodeURIComponent(user.tenantId)}/provider-keys/${encodeURIComponent(segment)}`
        : `/v1/tenant/provider-keys/${encodeURIComponent(segment)}`;
      const r = await orbitTenantFetch(env, user, targetUrl, { method: "DELETE" }, fetchFn);
      if (r.ok) {
        scheduleBackground(
          ctx,
          shouldSendSecurityKeyAlert(env, user, fetchFn).then((ok) =>
            ok
              ? sendSecurityAlertEmail(env, fetchFn, {
                  to: user.email,
                  tenantId: user.tenantId,
                  eventKind: "byok_deleted",
                  detail: `Encrypted BYOK credential '${segment}' deleted`,
                  idempotencySuffix: `${segment}:${Date.now()}`,
                })
              : undefined,
          ),
        );
      }
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
  }

  if (path === "/api/cloud/guardrails") {
    if (req.method === "GET") {
      const cached = await readThroughMetadataCache<{ status: number; body: unknown }>(
        env,
        `meta:guardrails:${user.tenantId}`,
        CACHE_TTL_SECS.guardrails,
        async () => {
          const r = await orbitTenantFetch(env, user, "/v1/tenant/guardrails", { method: "GET" }, fetchFn);
          return { status: r.status, body: await r.json().catch(() => ({})) };
        },
      );
      return jsonResponse(cached.value.body, cached.value.status);
    }
    if (req.method === "PUT") {
      await invalidateMetadataKeys(env, tenantCacheKeys(user.tenantId));
      const body = await req.text();
      const r = await orbitTenantFetch(
        env,
        user,
        "/v1/tenant/guardrails",
        { method: "PUT", body },
        fetchFn,
      );
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
  }

  if (path === "/api/cloud/credits" && req.method === "GET") {
    const r = await orbitTenantFetch(env, user, "/v1/tenant/credits", { method: "GET" }, fetchFn);
    const data = (await r.json().catch(() => ({}))) as Record<string, unknown>;
    return jsonResponse(
      {
        ...data,
        rate_card: RATE_CARD,
        packs: {
          usd: [
            { label: "$25 Starter", amount_usd: 25, checkout_url: env.DODO_CHECKOUT_URL_25 ?? "" },
            { label: "$100 Growth", amount_usd: 100, checkout_url: env.DODO_CHECKOUT_URL_100 ?? "" },
            { label: "$500 Scale", amount_usd: 500, checkout_url: env.DODO_CHECKOUT_URL_500 ?? "" },
          ],
          inr: [
            { label: "₹2,000 Starter", amount_inr: 2000, checkout_url: env.RAZORPAY_PAYMENT_LINK_INR ?? "" },
            { label: "₹8,000 Growth", amount_inr: 8000, checkout_url: env.RAZORPAY_PAYMENT_LINK_INR ?? "" },
            { label: "₹40,000 Scale", amount_inr: 40000, checkout_url: env.RAZORPAY_PAYMENT_LINK_INR ?? "" },
          ],
        },
      },
      r.status,
    );
  }

  if (path === "/api/cloud/checkout/razorpay/order" && req.method === "POST") {
    return handleCreateRazorpayOrder(req, env, user, fetchFn);
  }
  if (path === "/api/cloud/checkout/razorpay/verify" && req.method === "POST") {
    return handleVerifyRazorpayCheckout(req, env, user, fetchFn);
  }
  if (path === "/api/cloud/checkout/dodo/session" && req.method === "POST") {
    return handleCreateDodoSession(req, env, user, fetchFn);
  }

  if (path === "/api/cloud/invoices" && req.method === "GET") {
    const r = await orbitTenantFetch(env, user, "/v1/tenant/invoices", { method: "GET" }, fetchFn);
    return jsonResponse(await r.json().catch(() => ({ invoices: [] })), r.status);
  }
  if (path.startsWith("/api/cloud/invoices/") && req.method === "GET") {
    const invoiceId = decodeURIComponent(path.slice("/api/cloud/invoices/".length));
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tenant/invoices/${encodeURIComponent(invoiceId)}`,
      { method: "GET" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path === "/api/cloud/workspaces" && req.method === "GET") {
    const mResp = await orbitAdminFetch(
      env,
      `/v1/admin/team/memberships?email=${encodeURIComponent(user.email)}`,
      { method: "GET" },
      fetchFn,
    );
    const mBody = (await mResp.json().catch(() => ({}))) as {
      memberships?: Array<{ tenant_id: string; role: string }>;
    };
    const list = [
      { tenant_id: authResult.tenantId, role: "admin", is_personal: true },
      ...(mBody.memberships ?? [])
        .filter((m) => m.tenant_id !== authResult.tenantId)
        .map((m) => ({ tenant_id: m.tenant_id, role: m.role, is_personal: false })),
    ];
    return jsonResponse({ workspaces: list, active_tenant_id: user.tenantId });
  }

  if (path === "/api/cloud/activation" && req.method === "GET") {
    const r = await orbitTenantFetch(env, user, "/v1/tenant/activation", { method: "GET" }, fetchFn);
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path === "/api/cloud/team" && req.method === "GET") {
    const r = await orbitTenantFetch(env, user, "/v1/tenant/team", { method: "GET" }, fetchFn);
    return jsonResponse(await r.json().catch(() => ({ members: [], invites: [] })), r.status);
  }

  if (path === "/api/cloud/team/invites" && req.method === "POST") {
    const raw = (await req.json().catch(() => ({}))) as { email?: string; role?: string };
    const r = await orbitTenantFetch(
      env,
      user,
      "/v1/tenant/team/invites",
      {
        method: "POST",
        body: JSON.stringify({
          email: raw.email ?? "",
          role: raw.role ?? "developer",
          invited_by_email: user.email,
        }),
      },
      fetchFn,
    );
    const data = (await r.json().catch(() => ({}))) as {
      invite?: { invite_id?: string; email?: string; role?: string };
      invite_token?: string;
    };
    if (r.ok && data.invite_token) {
      const basePortal = (env.CLOUD_PUBLIC_URL ?? url.origin).replace(/\/+$/, "");
      const inviteUrl = `${basePortal}/app/?invite=${encodeURIComponent(data.invite_token)}`;
      scheduleBackground(
        ctx,
        sendTeamInviteEmail(env, fetchFn, {
          to: data.invite?.email ?? raw.email ?? "",
          tenantId: user.tenantId,
          invitedByEmail: user.email,
          role: data.invite?.role ?? raw.role ?? "developer",
          inviteUrl,
          inviteId: data.invite?.invite_id ?? String(Date.now()),
        }),
      );
      return jsonResponse({ ...data, invite_url: inviteUrl }, r.status);
    }
    return jsonResponse(data, r.status);
  }

  if (
    path.startsWith("/api/cloud/team/invites/") &&
    ((path.endsWith("/revoke") && req.method === "POST") ||
      (!path.endsWith("/accept") && req.method === "DELETE"))
  ) {
    const rawSeg = path.slice("/api/cloud/team/invites/".length);
    const inviteId = decodeURIComponent(
      rawSeg.endsWith("/revoke") ? rawSeg.slice(0, -"/revoke".length) : rawSeg,
    );
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tenant/team/invites/${encodeURIComponent(inviteId)}/revoke`,
      { method: "POST" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path.startsWith("/api/cloud/team/members/") && req.method === "DELETE") {
    const memberId = decodeURIComponent(path.slice("/api/cloud/team/members/".length));
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tenant/team/members/${encodeURIComponent(memberId)}`,
      { method: "DELETE" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path === "/api/cloud/support-tickets" && req.method === "GET") {
    const r = await orbitTenantFetch(env, user, "/v1/tenant/support-tickets", { method: "GET" }, fetchFn);
    return jsonResponse(await r.json().catch(() => ({ tickets: [], total: 0, has_more: false })), r.status);
  }

  if (path === "/api/cloud/support-tickets" && req.method === "POST") {
    const bodyOrErr = await readBodyWithLimit(req, 32_768);
    if (bodyOrErr instanceof Response) return bodyOrErr;
    const r = await orbitTenantFetch(
      env,
      user,
      "/v1/tenant/support-tickets",
      { method: "POST", body: bodyOrErr },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path === "/api/cloud/notices" && req.method === "GET") {
    const r = await orbitTenantFetch(env, user, "/v1/tenant/notices", { method: "GET" }, fetchFn);
    return jsonResponse(await r.json().catch(() => ({ notices: [] })), r.status);
  }

  if (path === "/api/cloud/coupons/validate" && req.method === "GET") {
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tenant/coupons/validate${url.search}`,
      { method: "GET" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({ valid: false })), r.status);
  }

  if (path === "/api/cloud/coupons/redeem" && req.method === "POST") {
    const bodyOrErr = await readBodyWithLimit(req, 8_192);
    if (bodyOrErr instanceof Response) return bodyOrErr;
    const r = await orbitTenantFetch(
      env,
      user,
      "/v1/tenant/coupons/redeem",
      { method: "POST", body: bodyOrErr },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  const noticeDismissMatch = path.match(/^\/api\/cloud\/notices\/([^/]+)\/dismiss$/);
  if (noticeDismissMatch && req.method === "POST") {
    const noticeId = decodeURIComponent(noticeDismissMatch[1]);
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tenant/notices/${encodeURIComponent(noticeId)}/dismiss`,
      { method: "POST" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path === "/api/cloud/feature-flags" && req.method === "GET") {
    const r = await orbitTenantFetch(env, user, "/v1/tenant/feature-flags", { method: "GET" }, fetchFn);
    return jsonResponse(await r.json().catch(() => ({ flags: [] })), r.status);
  }

  if (path === "/api/cloud/team/invites/accept" && req.method === "POST") {
    const raw = (await req.json().catch(() => ({}))) as { invite_token?: string };
    const r = await orbitAdminFetch(
      env,
      "/v1/admin/team/invites/accept",
      {
        method: "POST",
        body: JSON.stringify({
          invite_token: raw.invite_token ?? "",
          accepting_email: user.email,
        }),
      },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path === "/api/cloud/api-keys") {
    if (req.method === "GET") {
      const r = await orbitAdminFetch(
        env,
        `/v1/auth/keys?tenant_id=${encodeURIComponent(user.tenantId)}`,
        { method: "GET" },
        fetchFn,
      );
      const data = (await r.json().catch(() => ({}))) as { keys?: Array<{ name?: string }> };
      if (r.ok && Array.isArray(data.keys)) {
        data.keys = filterUserOrbitKeys(data.keys);
      }
      return jsonResponse(data, r.status);
    }
    if (req.method === "POST") {
      const profResp = await orbitTenantFetch(
        env,
        user,
        "/v1/tenant/profile",
        { method: "GET" },
        fetchFn,
      );
      const profData = (await profResp.json().catch(() => ({}))) as {
        onboarding_completed?: boolean;
        profile?: { notification_preferences?: { security_key_alerts?: boolean } };
      };
      if (!profResp.ok || !profData.onboarding_completed) {
        return errorResponse(
          "ONBOARDING_REQUIRED",
          "Complete workspace onboarding before creating an API key.",
          403,
        );
      }

      const rawBody = await req.text();
      let parsed: { name?: string; roles?: string[]; project_id?: string | null };
      try {
        parsed = rawBody ? (JSON.parse(rawBody) as typeof parsed) : {};
      } catch {
        return errorResponse("INVALID_JSON", "Malformed JSON request body.", 400);
      }
      const trimmedPid =
        typeof parsed.project_id === "string" ? parsed.project_id.trim() : "";
      if (!trimmedPid) {
        return errorResponse(
          "PROJECT_ID_REQUIRED",
          "API keys must be scoped to a specific project.",
          400,
        );
      }
      const createKeyBody: Record<string, unknown> = {
        tenant_id: user.tenantId,
        name: parsed.name ?? "portal-key",
        roles: parsed.roles ?? ["operator"],
        project_id: trimmedPid,
      };
      const r = await orbitAdminFetch(
        env,
        "/v1/auth/keys",
        {
          method: "POST",
          body: JSON.stringify(createKeyBody),
        },
        fetchFn,
      );
      const created = (await r.json().catch(() => ({}))) as {
        key?: { key_id?: string; key_prefix?: string; name?: string };
        key_id?: string;
        key_prefix?: string;
        name?: string;
      };
      if (r.ok && profData.profile?.notification_preferences?.security_key_alerts !== false) {
        const keyId = created.key?.key_id ?? created.key_id ?? String(Date.now());
        const keyPrefix = created.key?.key_prefix ?? created.key_prefix ?? "orb_";
        const keyName = created.key?.name ?? created.name ?? parsed.name ?? "portal-key";
        scheduleBackground(
          ctx,
          sendSecurityAlertEmail(env, fetchFn, {
            to: user.email,
            tenantId: user.tenantId,
            eventKind: "api_key_created",
            detail: `API key '${keyName}' (${keyPrefix}...) created`,
            idempotencySuffix: keyId,
          }),
        );
      }
      return jsonResponse(created, r.status);
    }
  }

  if (
    path.startsWith("/api/cloud/api-keys/") &&
    path.endsWith("/reveal") &&
    req.method === "POST"
  ) {
    const keyId = decodeURIComponent(
      path.slice("/api/cloud/api-keys/".length, -"/reveal".length).trim(),
    );
    if (await isProtectedInternalKeyId(env, user, keyId, fetchFn)) {
      return errorResponse(
        "INTERNAL_KEY_PROTECTED",
        "Internal portal system keys cannot be revealed.",
        403,
      );
    }
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tenants/${encodeURIComponent(user.tenantId)}/api-keys/${encodeURIComponent(keyId)}/reveal`,
      { method: "POST" },
      fetchFn,
    );
    const resp = jsonResponse(await r.json().catch(() => ({})), r.status);
    resp.headers.set("cache-control", "no-store");
    return resp;
  }

  if (
    path.startsWith("/api/cloud/api-keys/") &&
    path.endsWith("/rotate") &&
    req.method === "POST"
  ) {
    const keyId = decodeURIComponent(
      path.slice("/api/cloud/api-keys/".length, -"/rotate".length).trim(),
    );
    if (await isProtectedInternalKeyId(env, user, keyId, fetchFn)) {
      return errorResponse(
        "INTERNAL_KEY_PROTECTED",
        "Internal portal system keys cannot be rotated.",
        403,
      );
    }
    const bodyText = await req.text();
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tenants/${encodeURIComponent(user.tenantId)}/api-keys/${encodeURIComponent(keyId)}/rotate`,
      { method: "POST", body: bodyText || JSON.stringify({ revoke_old: true }) },
      fetchFn,
    );
    const resp = jsonResponse(await r.json().catch(() => ({})), r.status);
    resp.headers.set("cache-control", "no-store");
    return resp;
  }

  if (
    path.startsWith("/api/cloud/api-keys/") &&
    !path.endsWith("/revoke") &&
    !path.endsWith("/reveal") &&
    !path.endsWith("/rotate") &&
    req.method === "PATCH"
  ) {
    const keyId = decodeURIComponent(path.slice("/api/cloud/api-keys/".length)).trim();
    if (await isProtectedInternalKeyId(env, user, keyId, fetchFn)) {
      return errorResponse(
        "INTERNAL_KEY_PROTECTED",
        "Internal portal system keys cannot be modified.",
        403,
      );
    }
    const bodyText = await req.text();
    try {
      JSON.parse(bodyText);
    } catch {
      return errorResponse("INVALID_JSON", "Malformed JSON request body.", 400);
    }
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tenants/${encodeURIComponent(user.tenantId)}/api-keys/${encodeURIComponent(keyId)}`,
      { method: "PATCH", body: bodyText },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  const sanitizeProjectPayload = (
    raw: Record<string, unknown>,
    isUpdate: boolean,
  ): Record<string, unknown> => {
    const out: Record<string, unknown> = {};
    if (!isUpdate && typeof raw.slug === "string") {
      out.slug = raw.slug;
    }
    if (typeof raw.name === "string") {
      out.name = raw.name;
    }
    if ("description" in raw) {
      out.description = raw.description === null ? null : String(raw.description ?? "");
    }
    if ("daily_budget_nano_usd" in raw) {
      // Preserve explicit null (Unlimited) and exact integer nano_usd — never inject a default cap.
      out.daily_budget_nano_usd =
        raw.daily_budget_nano_usd === null || raw.daily_budget_nano_usd === undefined
          ? null
          : Number(raw.daily_budget_nano_usd);
    } else if (!isUpdate) {
      out.daily_budget_nano_usd = null;
    }
    if (typeof raw.protection_enabled === "boolean") {
      out.protection_enabled = raw.protection_enabled;
    }
    if ("pii_preset_override" in raw) {
      out.pii_preset_override =
        raw.pii_preset_override === null || raw.pii_preset_override === undefined
          ? null
          : String(raw.pii_preset_override);
    }
    if (
      raw.routing_mode === "simple_auto_failover" ||
      raw.routing_mode === "advanced_role_routing"
    ) {
      out.routing_mode = raw.routing_mode;
    }
    const pinnedRaw =
      "pinned_provider_key_ids" in raw
        ? raw.pinned_provider_key_ids
        : "allowed_provider_key_ids" in raw
          ? raw.allowed_provider_key_ids
          : undefined;
    if (pinnedRaw !== undefined) {
      if (pinnedRaw === null) {
        out.pinned_provider_key_ids = null;
      } else if (Array.isArray(pinnedRaw)) {
        out.pinned_provider_key_ids = pinnedRaw.filter((v): v is string => typeof v === "string");
      }
    }
    if ("default_model" in raw) {
      out.default_model =
        raw.default_model === null || raw.default_model === undefined || raw.default_model === ""
          ? null
          : String(raw.default_model);
    }
    if (typeof raw.routing_config_json === "string" || raw.routing_config_json === null) {
      out.routing_config_json = raw.routing_config_json;
    } else if (raw.routing_config === null) {
      out.routing_config_json = null;
    } else if (raw.routing_config && typeof raw.routing_config === "object") {
      out.routing_config_json = JSON.stringify(raw.routing_config);
    } else if ("role_routes" in raw || "allow_model_override" in raw) {
      const cfg: Record<string, unknown> = {
        role_routes:
          raw.role_routes && typeof raw.role_routes === "object" ? raw.role_routes : {},
        allow_model_override: Boolean(raw.allow_model_override),
      };
      out.routing_config_json = JSON.stringify(cfg);
    }
    if (isUpdate && typeof raw.status === "string") {
      out.status = raw.status;
    }
    return out;
  };

  if (path === "/api/cloud/projects") {
    if (req.method === "GET") {
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/projects`,
        { method: "GET" },
        fetchFn,
      );
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
    if (req.method === "POST") {
      const bodyText = await req.text();
      let parsed: Record<string, unknown>;
      try {
        parsed = bodyText ? (JSON.parse(bodyText) as Record<string, unknown>) : {};
      } catch {
        return errorResponse("INVALID_JSON", "Malformed JSON request body.", 400);
      }
      const sanitized = sanitizeProjectPayload(parsed, false);
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/projects`,
        { method: "POST", body: JSON.stringify(sanitized) },
        fetchFn,
      );
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
  }

  if (path.startsWith("/api/cloud/projects/")) {
    if (path.endsWith("/connect-kit") && req.method === "GET") {
      const projectRef = decodeURIComponent(
        path.slice("/api/cloud/projects/".length, -"/connect-kit".length),
      );
      const listRes = await orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/projects`,
        { method: "GET" },
        fetchFn,
      );
      const listData = (await listRes.json().catch(() => ({ projects: [] }))) as {
        projects?: Array<{ project_id: string; slug: string; name: string }>;
      };
      const proj = (listData.projects ?? []).find(
        (p) => p.project_id === projectRef || p.slug === projectRef,
      );
      if (!proj) {
        return errorResponse("PROJECT_NOT_FOUND", `Project '${projectRef}' not found.`, 404);
      }
      const apiBase = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
      const portalOrigin = url.origin.replace(/\/+$/, "");
      const mcpUrl = `${portalOrigin}/api/mcp`;
      return jsonResponse({
        project_id: proj.project_id,
        slug: proj.slug,
        name: proj.name,
        api_base_url: `${apiBase}/v1`,
        mcp_url: mcpUrl,
        prompt: `Connect my app to ORBIT project '${proj.slug}':\n1. Set ORBIT_API_KEY=$ORBIT_API_KEY in .env (never commit raw keys).\n2. Use base_url="${apiBase}/v1" and header "X-Orbit-Project: ${proj.slug}".\n3. MCP server: ${mcpUrl} with Authorization: Bearer $ORBIT_API_KEY.`,
        python_snippet: `from openai import OpenAI\n\nclient = OpenAI(\n    base_url="${apiBase}/v1",\n    api_key=os.environ["ORBIT_API_KEY"],\n    default_headers={"X-Orbit-Project": "${proj.slug}"},\n)`,
        typescript_snippet: `import OpenAI from "openai";\n\nconst client = new OpenAI({\n  baseURL: "${apiBase}/v1",\n  apiKey: process.env.ORBIT_API_KEY,\n  defaultHeaders: { "X-Orbit-Project": "${proj.slug}" },\n});`,
        mcp_json: {
          mcpServers: {
            orbit: {
              url: mcpUrl,
              headers: {
                Authorization: "Bearer $ORBIT_API_KEY",
                "X-Orbit-Project": proj.slug,
              },
            },
          },
        },
      });
    }

    if (path.endsWith("/logs") && req.method === "GET") {
      const projectId = decodeURIComponent(
        path.slice("/api/cloud/projects/".length, -"/logs".length),
      );
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/projects/${encodeURIComponent(projectId)}/logs${url.search}`,
        { method: "GET" },
        fetchFn,
      );
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }

    if (path.endsWith("/memory")) {
      const projectId = decodeURIComponent(
        path.slice("/api/cloud/projects/".length, -"/memory".length),
      );
      if (req.method === "GET") {
        const r = await orbitTenantFetch(
          env,
          user,
          `/v1/tenants/${encodeURIComponent(user.tenantId)}/projects/${encodeURIComponent(projectId)}/memory`,
          { method: "GET" },
          fetchFn,
        );
        return jsonResponse(await r.json().catch(() => ({})), r.status);
      }
      if (req.method === "POST") {
        const bodyText = await req.text();
        let parsed: Record<string, unknown>;
        try {
          parsed = bodyText ? (JSON.parse(bodyText) as Record<string, unknown>) : {};
        } catch {
          return errorResponse("INVALID_JSON", "Malformed JSON request body.", 400);
        }
        const r = await orbitTenantFetch(
          env,
          user,
          `/v1/tenants/${encodeURIComponent(user.tenantId)}/projects/${encodeURIComponent(projectId)}/memory`,
          {
            method: "POST",
            body: JSON.stringify({
              key: parsed.key,
              value: parsed.value,
              pinned: typeof parsed.pinned === "boolean" ? parsed.pinned : undefined,
            }),
          },
          fetchFn,
        );
        return jsonResponse(await r.json().catch(() => ({})), r.status);
      }
      if (req.method === "DELETE") {
        const r = await orbitTenantFetch(
          env,
          user,
          `/v1/tenants/${encodeURIComponent(user.tenantId)}/projects/${encodeURIComponent(projectId)}/memory`,
          { method: "DELETE" },
          fetchFn,
        );
        return jsonResponse(await r.json().catch(() => ({})), r.status);
      }
    }

    const memKeyIdx = path.indexOf("/memory/");
    if (memKeyIdx !== -1 && req.method === "DELETE") {
      const projectId = decodeURIComponent(
        path.slice("/api/cloud/projects/".length, memKeyIdx),
      );
      const memKey = decodeURIComponent(path.slice(memKeyIdx + "/memory/".length));
      if (!memKey || memKey.includes("/") || memKey.includes("..")) {
        return errorResponse("INVALID_INPUT", "Invalid memory key.", 400);
      }
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/projects/${encodeURIComponent(projectId)}/memory/${encodeURIComponent(memKey)}`,
        { method: "DELETE" },
        fetchFn,
      );
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }

    const projectId = decodeURIComponent(path.slice("/api/cloud/projects/".length));
    if (req.method === "PATCH" || req.method === "PUT") {
      const bodyText = await req.text();
      let parsed: Record<string, unknown>;
      try {
        parsed = bodyText ? (JSON.parse(bodyText) as Record<string, unknown>) : {};
      } catch {
        return errorResponse("INVALID_JSON", "Malformed JSON request body.", 400);
      }
      const sanitized = sanitizeProjectPayload(parsed, true);
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/projects/${encodeURIComponent(projectId)}`,
        { method: "PATCH", body: JSON.stringify(sanitized) },
        fetchFn,
      );
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
    if (req.method === "DELETE") {
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenants/${encodeURIComponent(user.tenantId)}/projects/${encodeURIComponent(projectId)}${url.search}`,
        { method: "DELETE" },
        fetchFn,
      );
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
  }

  if (
    path.startsWith("/api/cloud/api-keys/") &&
    path.endsWith("/revoke") &&
    req.method === "POST"
  ) {
    const keyId = decodeURIComponent(
      path.slice("/api/cloud/api-keys/".length, -"/revoke".length).trim(),
    );
    if (await isProtectedInternalKeyId(env, user, keyId, fetchFn)) {
      return errorResponse(
        "INTERNAL_KEY_PROTECTED",
        "Internal portal system keys cannot be revoked.",
        403,
      );
    }
    const r = await orbitAdminFetch(
      env,
      `/v1/auth/keys/${encodeURIComponent(keyId)}?tenant_id=${encodeURIComponent(user.tenantId)}`,
      { method: "DELETE" },
      fetchFn,
    );
    if (r.ok) {
      scheduleBackground(
        ctx,
        shouldSendSecurityKeyAlert(env, user, fetchFn).then((ok) =>
          ok
            ? sendSecurityAlertEmail(env, fetchFn, {
                to: user.email,
                tenantId: user.tenantId,
                eventKind: "api_key_revoked",
                detail: `API key ${keyId} revoked`,
                idempotencySuffix: keyId,
              })
            : undefined,
        ),
      );
    }
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path === "/api/cloud/privacy/export" && req.method === "GET") {
    const r = await orbitTenantFetch(
      env,
      user,
      "/v1/tenant/privacy/export",
      { method: "GET" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path === "/api/cloud/privacy/withdraw-consent" && req.method === "POST") {
    const body = await req.text();
    const r = await orbitTenantFetch(
      env,
      user,
      "/v1/tenant/privacy/withdraw-consent",
      { method: "POST", body },
      fetchFn,
    );
    const data = (await r.json().catch(() => ({}))) as { withdrawn_at?: string };
    if (r.ok) {
      await sendPrivacyActionEmail(env, fetchFn, {
        to: user.email,
        tenantId: user.tenantId,
        action: "consent_withdrawn",
        effectiveAt: data.withdrawn_at ?? new Date().toISOString(),
      });
    }
    return jsonResponse(data, r.status);
  }

  if (path === "/api/cloud/privacy/delete-workspace" && req.method === "POST") {
    const body = await req.text();
    const r = await orbitTenantFetch(
      env,
      user,
      "/v1/tenant/privacy/delete-workspace",
      { method: "POST", body },
      fetchFn,
    );
    const data = (await r.json().catch(() => ({}))) as {
      deletion_requested_at?: string;
      scheduled_purge_at?: string;
    };
    if (r.ok) {
      await sendPrivacyActionEmail(env, fetchFn, {
        to: user.email,
        tenantId: user.tenantId,
        action: "workspace_deletion_scheduled",
        effectiveAt: data.deletion_requested_at ?? new Date().toISOString(),
        scheduledPurgeAt: data.scheduled_purge_at,
      });
    }
    return jsonResponse(data, r.status);
  }

  // ── Approvals (OUTCOME_UNKNOWN, Plans, MCP Tool Pins) ───────────────────
  if (path === "/api/cloud/approvals/pending" && req.method === "GET") {
    const r = await orbitTenantFetch(env, user, "/v1/approvals/pending", { method: "GET" }, fetchFn);
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (
    path.startsWith("/api/cloud/effects/") &&
    path.endsWith("/resolve") &&
    req.method === "POST"
  ) {
    const effectId = decodeURIComponent(
      path.slice("/api/cloud/effects/".length, -"/resolve".length),
    ).trim();
    const bodyText = await req.text();
    try {
      JSON.parse(bodyText);
    } catch {
      return errorResponse("INVALID_JSON", "Malformed JSON request body.", 400);
    }
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/effects/${encodeURIComponent(effectId)}/resolve`,
      { method: "POST", body: bodyText },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (
    path.startsWith("/api/cloud/plans/") &&
    path.endsWith("/approve") &&
    req.method === "POST"
  ) {
    const planId = decodeURIComponent(
      path.slice("/api/cloud/plans/".length, -"/approve".length),
    ).trim();
    const bodyText = await req.text();
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/plans/${encodeURIComponent(planId)}/approve`,
      { method: "POST", body: bodyText || "{}" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (
    path.startsWith("/api/cloud/tools/") &&
    path.endsWith("/approve-pin") &&
    req.method === "POST"
  ) {
    const toolId = decodeURIComponent(
      path.slice("/api/cloud/tools/".length, -"/approve-pin".length),
    ).trim();
    if (!toolId) {
      return jsonResponse({ error: "INVALID_TOOL_ID", message: "tool_id is required" }, 400);
    }
    const bodyText = await req.text();
    let parsed: Record<string, unknown> = {};
    try {
      parsed = bodyText ? (JSON.parse(bodyText) as Record<string, unknown>) : {};
    } catch {
      return jsonResponse({ error: "INVALID_JSON", message: "invalid JSON body" }, 400);
    }
    const digest =
      typeof parsed.pinned_definition_digest === "string"
        ? parsed.pinned_definition_digest.trim()
        : "";
    if (!digest) {
      return jsonResponse(
        {
          error: "MISSING_DEFINITION_DIGEST",
          message: "pinned_definition_digest is required to approve a tool pin",
        },
        400,
      );
    }
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tools/${encodeURIComponent(toolId)}/approve-pin`,
      {
        method: "POST",
        body: JSON.stringify({ pinned_definition_digest: digest }),
      },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  // ── Gateway Run Handoff Lineage (Phase P2/P3) ───────────────────────────
  if (path === "/api/cloud/gateway-runs" && req.method === "GET") {
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/gateway/runs${url.search}`,
      { method: "GET" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path.startsWith("/api/cloud/gateway-runs/") && req.method === "GET") {
    const runId = decodeURIComponent(path.slice("/api/cloud/gateway-runs/".length)).trim();
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/gateway/runs/${encodeURIComponent(runId)}`,
      { method: "GET" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  // ── Live Runs, Execution Trace, Replay & Mid-Flight Steering ────────────
  if (path === "/api/cloud/workflows" && req.method === "GET") {
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/workflows${url.search}`,
      { method: "GET" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path.startsWith("/api/cloud/workflows/") && req.method === "GET") {
    const workflowId = decodeURIComponent(path.slice("/api/cloud/workflows/".length)).trim();
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/workflows/${encodeURIComponent(workflowId)}`,
      { method: "GET" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (
    path.startsWith("/api/cloud/executions/") &&
    path.endsWith("/events") &&
    req.method === "GET"
  ) {
    const executionId = decodeURIComponent(
      path.slice("/api/cloud/executions/".length, -"/events".length),
    ).trim();
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/executions/${encodeURIComponent(executionId)}/events${url.search}`,
      { method: "GET" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (
    path.startsWith("/api/cloud/executions/") &&
    path.endsWith("/replay") &&
    req.method === "POST"
  ) {
    const executionId = decodeURIComponent(
      path.slice("/api/cloud/executions/".length, -"/replay".length),
    ).trim();
    const bodyText = await req.text();
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/executions/${encodeURIComponent(executionId)}/replay`,
      { method: "POST", body: bodyText || "{}" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (
    path.startsWith("/api/cloud/tasks/") &&
    path.endsWith("/steer") &&
    req.method === "POST"
  ) {
    const taskId = decodeURIComponent(
      path.slice("/api/cloud/tasks/".length, -"/steer".length),
    ).trim();
    const bodyText = await req.text();
    try {
      JSON.parse(bodyText);
    } catch {
      return errorResponse("INVALID_JSON", "Malformed JSON request body.", 400);
    }
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tasks/${encodeURIComponent(taskId)}/steer`,
      { method: "POST", body: bodyText },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (
    path.startsWith("/api/cloud/tasks/") &&
    path.endsWith("/cancel") &&
    req.method === "POST"
  ) {
    const taskId = decodeURIComponent(
      path.slice("/api/cloud/tasks/".length, -"/cancel".length),
    ).trim();
    const bodyText = await req.text();
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/tasks/${encodeURIComponent(taskId)}/cancel`,
      { method: "POST", body: bodyText || "{}" },
      fetchFn,
    );
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  // ── Authenticated Tenant SSE Stream ─────────────────────────────────────
  if (path === "/api/cloud/events/stream" && req.method === "GET") {
    const sseHeaders: Record<string, string> = {
      accept: "text/event-stream",
    };
    const lastEventId = req.headers.get("last-event-id");
    if (lastEventId) {
      sseHeaders["last-event-id"] = lastEventId;
    }
    const upstreamRes = await orbitTenantFetch(
      env,
      user,
      `/v1/events/stream${url.search}`,
      { method: "GET", headers: sseHeaders },
      fetchFn,
    );
    if (!upstreamRes.ok || !upstreamRes.body) {
      return jsonResponse(
        await upstreamRes.json().catch(() => ({ error: "SSE_UPSTREAM_ERROR" })),
        upstreamRes.status,
      );
    }
    return new Response(upstreamRes.body, {
      status: 200,
      headers: {
        "content-type": "text/event-stream; charset=utf-8",
        "cache-control": "no-cache, no-store",
        "x-accel-buffering": "no",
        "x-robots-tag": "noindex, nofollow",
      },
    });
  }

  // ── Tamper-Evident Audit Log Export ─────────────────────────────────────
  if (path === "/api/cloud/audit/export" && req.method === "GET") {
    const r = await orbitTenantFetch(
      env,
      user,
      `/v1/audit/export${url.search}`,
      { method: "GET" },
      fetchFn,
    );
    const data = (await r.json().catch(() => ({}))) as {
      tenant_id?: string;
      exported_at?: string;
      event_count?: number;
      bundle_digest?: string;
      sha256_digest?: string;
      events?: unknown[];
      events_jsonl?: string;
    };
    if (!r.ok) {
      return jsonResponse(data, r.status);
    }
    const eventsJsonl =
      typeof data.events_jsonl === "string"
        ? data.events_jsonl
        : Array.isArray(data.events)
          ? data.events.map((ev) => JSON.stringify(ev)).join("\n")
          : "";
    return new Response(
      JSON.stringify({
        tenant_id: data.tenant_id ?? user.tenantId,
        exported_at: data.exported_at ?? new Date().toISOString(),
        event_count: data.event_count ?? (Array.isArray(data.events) ? data.events.length : 0),
        sha256_digest: data.sha256_digest ?? data.bundle_digest ?? "",
        events_jsonl: eventsJsonl,
      }),
      {
        status: 200,
        headers: {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "private, no-store",
          "x-robots-tag": "noindex, nofollow",
        },
      },
    );
  }

  if (path === "/api/cloud/flags" && req.method === "GET") {
    const flags = await resolveFeatureFlags(env);
    return jsonResponse({ env: detectOrbitEnv(env), flags });
  }

  if (path === "/api/cloud/test-call" && req.method === "POST") {
    const started = Date.now();
    const [healthResp, creditsResp] = await Promise.all([
      orbitTenantFetch(env, user, "/v1/health", { method: "GET" }, fetchFn),
      orbitTenantFetch(env, user, "/v1/tenant/credits", { method: "GET" }, fetchFn),
    ]);
    const latencyMs = Date.now() - started;
    const ok = healthResp.ok && creditsResp.ok;
    const status = !healthResp.ok ? healthResp.status : !creditsResp.ok ? creditsResp.status : 200;
    const [health, credits] = await Promise.all([
      healthResp.json().catch(() => ({})),
      creditsResp.json().catch(() => ({})),
    ]);
    return jsonResponse(
      {
        ok,
        latency_ms: latencyMs,
        tenant_id: user.tenantId,
        health,
        credits,
      },
      status,
    );
  }

  return errorResponse("NOT_FOUND", `Unknown route ${req.method} ${path}`, 404);
}

export async function handleCloudScheduled(
  env: CloudEnv,
  fetchFn: typeof fetch = fetch,
): Promise<number> {
  const claimResp = await orbitAdminFetch(
    env,
    "/v1/admin/alerts/low-balance/claim",
    {
      method: "POST",
      body: JSON.stringify({ limit: 50 }),
    },
    fetchFn,
  );
  if (!claimResp.ok) {
    return 0;
  }
  const data = (await claimResp.json().catch(() => ({}))) as {
    alerts?: Array<{
      tenant_id: string;
      alert_kind: string;
      balance_nano_usd: number;
      workspace_name?: string | null;
      recipient_email?: string | null;
    }>;
  };
  let sentCount = 0;
  for (const a of data.alerts ?? []) {
    if (!a.recipient_email) continue;
    const usd = `$${(a.balance_nano_usd / 1_000_000_000).toFixed(2)}`;
    const res = await sendLowBalanceEmail(env, fetchFn, {
      to: a.recipient_email,
      tenantId: a.tenant_id,
      workspaceName: a.workspace_name,
      alertKind: a.alert_kind,
      balanceUsdDisplay: usd,
    });
    if (res.sent) sentCount++;
  }
  return sentCount;
}

export default {
  async fetch(req: Request, env: CloudEnv, ctx?: WorkerWaitUntilCtx): Promise<Response> {
    return handleCloudRequest(req, env, fetch, ctx);
  },
  async scheduled(_event: unknown, env: CloudEnv, _ctx: unknown): Promise<void> {
    await handleCloudScheduled(env);
  },
};
