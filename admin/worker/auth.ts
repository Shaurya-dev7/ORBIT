import { createLocalJWKSet, jwtVerify, type JSONWebKeySet } from "jose";
import { AdminEnv, AdminPrincipal, adminErrorResponse } from "./types";

const jwksCache = new Map<string, { jwks: JSONWebKeySet; fetchedAt: number }>();

export function clearJwksCacheForTest(): void {
  jwksCache.clear();
}

export function parseAdminAllowlist(raw?: string): Set<string> {
  if (!raw) return new Set();
  return new Set(
    raw
      .split(",")
      .map((s) => s.trim().toLowerCase())
      .filter((s) => s.length > 0 && s.includes("@")),
  );
}

export function resolveNeonJwksUrl(env: AdminEnv): string | undefined {
  if (env.NEON_AUTH_JWKS_URL && env.NEON_AUTH_JWKS_URL.trim().length > 0) {
    return env.NEON_AUTH_JWKS_URL.trim();
  }
  if (env.NEON_AUTH_BASE_URL && env.NEON_AUTH_BASE_URL.trim().length > 0) {
    return `${env.NEON_AUTH_BASE_URL.trim().replace(/\/+$/, "")}/.well-known/jwks.json`;
  }
  return undefined;
}

async function fetchJwksWithCache(
  jwksUrl: string,
  fetchFn: typeof fetch,
  forceRefresh = false,
): Promise<{ jwks: JSONWebKeySet; fetchedAt: number; fromCache: boolean }> {
  const now = Date.now();
  const cached = jwksCache.get(jwksUrl);
  if (!forceRefresh && cached && now - cached.fetchedAt < 300_000) {
    return { jwks: cached.jwks, fetchedAt: cached.fetchedAt, fromCache: true };
  }
  const resp = await fetchFn(jwksUrl);
  if (!resp.ok) {
    throw new Error(`JWKS fetch failed with status ${resp.status}`);
  }
  const body = (await resp.json()) as JSONWebKeySet;
  if (!body || !Array.isArray(body.keys)) {
    throw new Error("Malformed JWKS response");
  }
  jwksCache.set(jwksUrl, { jwks: body, fetchedAt: now });
  return { jwks: body, fetchedAt: now, fromCache: false };
}

function isRotatableJwksError(err: unknown): boolean {
  const code = (err as { code?: string } | null)?.code;
  return (
    code === "ERR_JWKS_NO_MATCHING_KEY" ||
    code === "ERR_JWS_SIGNATURE_VERIFICATION_FAILED"
  );
}

async function verifyJwtWithJwksRetry(
  token: string,
  jwksUrl: string,
  fetchFn: typeof fetch,
  verifyOpts: Parameters<typeof jwtVerify>[2],
) {
  const first = await fetchJwksWithCache(jwksUrl, fetchFn, false);
  try {
    return await jwtVerify(token, createLocalJWKSet(first.jwks), verifyOpts);
  } catch (err) {
    const canRefresh =
      first.fromCache &&
      isRotatableJwksError(err) &&
      Date.now() - first.fetchedAt >= 10_000;
    if (!canRefresh) {
      throw err;
    }
    // Preserve existing cached JWKS until forced refresh actually succeeds.
    const refreshed = await fetchJwksWithCache(jwksUrl, fetchFn, true);
    return await jwtVerify(token, createLocalJWKSet(refreshed.jwks), verifyOpts);
  }
}

function isLoopbackRequest(req: Request): boolean {
  try {
    const url = new URL(req.url);
    return (
      url.hostname === "127.0.0.1" ||
      url.hostname === "localhost" ||
      url.hostname === "::1"
    );
  } catch {
    return false;
  }
}

export async function authenticateAdminRequest(
  req: Request,
  env: AdminEnv,
  fetchFn: typeof fetch = fetch,
): Promise<AdminPrincipal | Response> {
  const allowlist = parseAdminAllowlist(env.ADMIN_EMAILS);

  // Explicit loopback-only dev bypass (never active in production)
  if (
    env.ADMIN_DEV_AUTH_BYPASS === "1" &&
    isLoopbackRequest(req) &&
    !req.headers.get("authorization")
  ) {
    const devEmail = req.headers.get("x-orbit-admin-dev-user")?.trim().toLowerCase();
    if (devEmail && (allowlist.size === 0 || allowlist.has(devEmail))) {
      return {
        email: devEmail,
        sub: devEmail,
        cfAccessVerified: false,
        authMode: "dev_bypass",
      };
    }
  }

  // Lock 1: Mandatory ADMIN_EMAILS allowlist (fail closed)
  if (allowlist.size === 0) {
    return adminErrorResponse(
      "ADMIN_ALLOWLIST_UNCONFIGURED",
      "ADMIN_EMAILS allowlist is not configured",
      403,
    );
  }

  const authHeader = req.headers.get("authorization") ?? "";
  if (!authHeader.toLowerCase().startsWith("bearer ")) {
    return adminErrorResponse("UNAUTHORIZED", "Bearer JWT is required", 401);
  }
  const token = authHeader.slice(7).trim();
  const jwksUrl = resolveNeonJwksUrl(env);
  if (!token || !jwksUrl) {
    return adminErrorResponse(
      "UNAUTHORIZED",
      "Neon Auth JWT verification is not configured",
      401,
    );
  }

  let neonSub = "";
  let neonEmail = "";
  try {
    const verifyOpts: { issuer?: string | string[] } = {};
    if (env.NEON_AUTH_BASE_URL) {
      const normalized = env.NEON_AUTH_BASE_URL.trim().replace(/\/+$/, "");
      try {
        const origin = new URL(normalized).origin;
        // Neon Managed Better Auth sets `iss` to the endpoint origin (without
        // path suffixes like `/neondb/auth`). Strictly allow only the exact
        // configured URL or its exact origin (with or without trailing slash).
        const allowed = new Set<string>([normalized, origin, `${origin}/`]);
        verifyOpts.issuer = Array.from(allowed);
      } catch {
        verifyOpts.issuer = normalized;
      }
    }
    const { payload } = await verifyJwtWithJwksRetry(
      token,
      jwksUrl,
      fetchFn,
      verifyOpts,
    );
    if (typeof payload.sub !== "string" || !payload.sub) {
      return adminErrorResponse("UNAUTHORIZED", "JWT missing sub claim", 401);
    }
    if (typeof payload.email !== "string" || !payload.email.trim()) {
      return adminErrorResponse("UNAUTHORIZED", "JWT missing email claim", 401);
    }
    neonSub = payload.sub;
    neonEmail = payload.email.trim().toLowerCase();
  } catch (err) {
    return adminErrorResponse(
      "UNAUTHORIZED",
      err instanceof Error ? err.message : "Invalid Neon Auth JWT",
      401,
    );
  }

  if (!allowlist.has(neonEmail)) {
    return adminErrorResponse(
      "ADMIN_EMAIL_FORBIDDEN",
      "Authenticated email is not in ADMIN_EMAILS",
      403,
    );
  }

  // Lock 2: Cloudflare Access Zero Trust Defense-in-Depth
  const cfTeam = env.CF_ACCESS_TEAM_DOMAIN?.trim();
  const cfAud = env.CF_ACCESS_AUD?.trim();
  const requireCf = env.REQUIRE_CF_ACCESS === "1" || Boolean(cfTeam && cfAud);

  if (env.REQUIRE_CF_ACCESS === "1" && (!cfTeam || !cfAud)) {
    return adminErrorResponse(
      "CF_ACCESS_MISCONFIGURED",
      "REQUIRE_CF_ACCESS=1 requires CF_ACCESS_TEAM_DOMAIN and CF_ACCESS_AUD",
      500,
    );
  }

  if (requireCf && cfTeam && cfAud) {
    const cfJwt = req.headers.get("cf-access-jwt-assertion")?.trim() ?? "";
    if (!cfJwt) {
      return adminErrorResponse(
        "CF_ACCESS_TOKEN_REQUIRED",
        "Cf-Access-Jwt-Assertion header is required",
        401,
      );
    }

    const cleanDomain = cfTeam.replace(/^https?:\/\//, "").replace(/\/+$/, "");
    const cfIssuer = `https://${cleanDomain}`;
    const cfCertsUrl = `${cfIssuer}/cdn-cgi/access/certs`;

    try {
      const { payload } = await verifyJwtWithJwksRetry(
        cfJwt,
        cfCertsUrl,
        fetchFn,
        {
          algorithms: ["RS256"],
          audience: cfAud,
          issuer: cfIssuer,
        },
      );
      const cfEmail =
        typeof payload.email === "string" ? payload.email.trim().toLowerCase() : "";
      if (!cfEmail || !allowlist.has(cfEmail) || cfEmail !== neonEmail) {
        return adminErrorResponse(
          "CF_ACCESS_IDENTITY_MISMATCH",
          "Cloudflare Access email does not match Neon Auth admin identity",
          403,
        );
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : "Invalid CF Access JWT";
      const code = (err as { code?: string } | null)?.code;
      const isIdentityMismatch =
        code === "ERR_JWT_CLAIM_VALIDATION_FAILED" ||
        msg.includes('"aud"') ||
        msg.includes('"iss"') ||
        msg.includes("audience") ||
        msg.includes("issuer");
      return adminErrorResponse(
        isIdentityMismatch ? "CF_ACCESS_IDENTITY_MISMATCH" : "UNAUTHORIZED",
        msg,
        isIdentityMismatch ? 403 : 401,
      );
    }

    return {
      email: neonEmail,
      sub: neonSub,
      cfAccessVerified: true,
      authMode: "neon_jwt_plus_cf_access",
    };
  }

  return {
    email: neonEmail,
    sub: neonSub,
    cfAccessVerified: false,
    authMode: "neon_jwt",
  };
}
