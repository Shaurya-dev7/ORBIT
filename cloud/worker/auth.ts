import { AuthenticatedUser, CloudEnv, errorResponse } from "./types";

interface JwkKey {
  kid?: string;
  kty: string;
  alg?: string;
  crv?: string;
  n?: string;
  e?: string;
  x?: string;
  y?: string;
}

const jwksCache = new Map<string, { keys: JwkKey[]; fetchedAt: number }>();

function base64UrlToBytes(input: string): Uint8Array {
  const pad = input.length % 4 === 0 ? "" : "=".repeat(4 - (input.length % 4));
  const b64 = input.replace(/-/g, "+").replace(/_/g, "/") + pad;
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    out[i] = bin.charCodeAt(i);
  }
  return out;
}

function toHex(bytes: ArrayBuffer): string {
  return Array.from(new Uint8Array(bytes))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

export async function deriveTenantId(sub: string): Promise<string> {
  const encoded = new TextEncoder().encode(`orbit:cloud:tenant:${sub.trim().toLowerCase()}`);
  const digest = await crypto.subtle.digest("SHA-256", encoded);
  return `u_${toHex(digest).slice(0, 12)}`;
}

async function fetchJwks(
  jwksUrl: string,
  fetchFn: typeof fetch,
  forceRefresh = false,
): Promise<JwkKey[]> {
  const now = Date.now();
  const cached = jwksCache.get(jwksUrl);
  if (!forceRefresh && cached && now - cached.fetchedAt < 300_000) {
    return cached.keys;
  }
  const resp = await fetchFn(jwksUrl);
  if (!resp.ok) {
    throw new Error(`JWKS fetch failed with status ${resp.status}`);
  }
  const body = (await resp.json()) as { keys?: JwkKey[] };
  const keys = Array.isArray(body.keys) ? body.keys : [];
  jwksCache.set(jwksUrl, { keys, fetchedAt: now });
  return keys;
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

async function verifyJwtWithJwks(
  token: string,
  jwksUrl: string,
  expectedIssuer: string | undefined,
  fetchFn: typeof fetch,
): Promise<{ sub: string; email: string }> {
  const parts = token.split(".");
  if (parts.length !== 3) {
    throw new Error("Malformed JWT");
  }
  const [headerB64, payloadB64, sigB64] = parts;
  const header = JSON.parse(new TextDecoder().decode(base64UrlToBytes(headerB64))) as {
    alg?: string;
    kid?: string;
  };
  const payload = JSON.parse(new TextDecoder().decode(base64UrlToBytes(payloadB64))) as {
    sub?: string;
    email?: string;
    exp?: number;
    iss?: string;
  };

  if (!payload.sub || typeof payload.sub !== "string") {
    throw new Error("JWT missing sub");
  }
  if (typeof payload.exp === "number" && Date.now() / 1000 >= payload.exp) {
    throw new Error("JWT expired");
  }
  if (expectedIssuer) {
    if (!payload.iss) {
      throw new Error("JWT missing issuer claim");
    }
    let gotOrigin: string | null = null;
    let expOrigin: string | null = null;
    try {
      gotOrigin = new URL(payload.iss).origin;
      expOrigin = new URL(expectedIssuer).origin;
    } catch {
      // Fall back to normalized string comparison for non-URL issuers
    }
    if (gotOrigin && expOrigin) {
      if (gotOrigin !== expOrigin) {
        throw new Error("JWT issuer origin mismatch");
      }
    } else if (payload.iss.replace(/\/+$/, "") !== expectedIssuer) {
      throw new Error("JWT issuer mismatch");
    }
  }

  let keys = await fetchJwks(jwksUrl, fetchFn);
  let jwk = header.kid ? keys.find((k) => k.kid === header.kid) : keys[0];
  if (header.kid && !jwk) {
    // Force-refresh JWKS once on key rotation miss; never fall back to keys[0].
    keys = await fetchJwks(jwksUrl, fetchFn, true);
    jwk = keys.find((k) => k.kid === header.kid);
  }
  if (!jwk) {
    throw new Error("No matching JWK found");
  }

  const alg = header.alg ?? jwk.alg ?? "RS256";
  let importAlg: AlgorithmIdentifier | RsaHashedImportParams | EcKeyImportParams;
  let verifyAlg: AlgorithmIdentifier | EcdsaParams;

  if (alg === "RS256") {
    importAlg = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" };
    verifyAlg = "RSASSA-PKCS1-v1_5";
  } else if (alg === "ES256") {
    importAlg = { name: "ECDSA", namedCurve: "P-256" };
    verifyAlg = { name: "ECDSA", hash: "SHA-256" };
  } else if (alg === "EdDSA") {
    importAlg = { name: "Ed25519" };
    verifyAlg = { name: "Ed25519" };
  } else {
    throw new Error(`Unsupported JWT alg: ${alg}`);
  }

  const cryptoKey = await crypto.subtle.importKey(
    "jwk",
    jwk as JsonWebKey,
    importAlg,
    false,
    ["verify"],
  );
  const signingInput = new TextEncoder().encode(`${headerB64}.${payloadB64}`);
  const sigBytes = base64UrlToBytes(sigB64);
  const ok = await crypto.subtle.verify(
    verifyAlg,
    cryptoKey,
    sigBytes as unknown as BufferSource,
    signingInput,
  );
  if (!ok) {
    throw new Error("JWT signature verification failed");
  }

  return {
    sub: payload.sub,
    email: typeof payload.email === "string" ? payload.email : `${payload.sub}@orbit.cloud`,
  };
}

export function resolveJwksUrl(env: CloudEnv): string | undefined {
  if (env.NEON_AUTH_JWKS_URL) {
    return env.NEON_AUTH_JWKS_URL;
  }
  if (env.NEON_AUTH_BASE_URL) {
    return `${env.NEON_AUTH_BASE_URL.replace(/\/+$/, "")}/.well-known/jwks.json`;
  }
  return undefined;
}

export async function authenticateRequest(
  req: Request,
  env: CloudEnv,
  fetchFn: typeof fetch = fetch,
): Promise<AuthenticatedUser | Response> {
  const authHeader = req.headers.get("authorization") ?? "";
  if (authHeader.toLowerCase().startsWith("bearer ")) {
    const token = authHeader.slice(7).trim();
    const jwksUrl = resolveJwksUrl(env);
    if (!token || !jwksUrl) {
      return errorResponse(
        "UNAUTHORIZED",
        "Bearer token verification is not configured",
        401,
      );
    }
    try {
      const expectedIssuer = env.NEON_AUTH_BASE_URL?.trim().replace(/\/+$/, "");
      const claims = await verifyJwtWithJwks(token, jwksUrl, expectedIssuer, fetchFn);
      const tenantId = await deriveTenantId(claims.sub);
      return { sub: claims.sub, email: claims.email, tenantId };
    } catch (err) {
      return errorResponse(
        "UNAUTHORIZED",
        err instanceof Error ? err.message : "Invalid JWT",
        401,
      );
    }
  }

  if (env.CLOUD_DEV_AUTH_BYPASS === "1" && isLoopbackRequest(req)) {
    const devUser = req.headers.get("x-orbit-dev-user")?.trim();
    if (devUser) {
      const tenantId = await deriveTenantId(devUser);
      return { sub: devUser, email: devUser, tenantId };
    }
  }

  return errorResponse("UNAUTHORIZED", "Authentication required", 401);
}
