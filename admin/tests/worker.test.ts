import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { exportJWK, generateKeyPair, SignJWT, type JWK, type KeyLike } from "jose";
import { clearJwksCacheForTest } from "../worker/auth";
import { clearAdminRateLimitForTest, handleAdminRequest } from "../worker/index";
import type { AdminEnv } from "../worker/types";

let neonPrivKey: KeyLike;
let neonJwks: { keys: JWK[] };
let cfPrivKey: KeyLike;
let cfJwks: { keys: JWK[] };

const NEON_ISS = "https://auth.orbit.example.com";
const NEON_JWKS_URL = `${NEON_ISS}/.well-known/jwks.json`;
const CF_DOMAIN = "orbit-admin.cloudflareaccess.com";
const CF_ISS = `https://${CF_DOMAIN}`;
const CF_AUD = "cf-access-aud-12345";
const CF_JWKS_URL = `${CF_ISS}/cdn-cgi/access/certs`;

function baseEnv(overrides: Partial<AdminEnv> = {}): AdminEnv {
  return {
    ORBIT_API_BASE_URL: "http://orbitd.internal:8080",
    ORBIT_ADMIN_API_KEY: "orb_super_secret_admin_key",
    NEON_AUTH_BASE_URL: NEON_JWKS_URL.replace("/.well-known/jwks.json", ""),
    NEON_AUTH_JWKS_URL: NEON_JWKS_URL,
    ADMIN_EMAILS: "founder@orbit.dev,ops@orbit.dev",
    ...overrides,
  };
}

async function signNeonJwt(email: string, sub = "user_1"): Promise<string> {
  return new SignJWT({ email })
    .setProtectedHeader({ alg: "EdDSA", kid: "neon-k1" })
    .setIssuer(NEON_ISS)
    .setSubject(sub)
    .setIssuedAt()
    .setExpirationTime("10m")
    .sign(neonPrivKey);
}

async function signCfJwt(
  email: string,
  aud: string = CF_AUD,
  iss: string = CF_ISS,
): Promise<string> {
  return new SignJWT({ email })
    .setProtectedHeader({ alg: "RS256", kid: "cf-k1" })
    .setIssuer(iss)
    .setAudience(aud)
    .setSubject("cf_1")
    .setIssuedAt()
    .setExpirationTime("10m")
    .sign(cfPrivKey);
}

describe("ORBIT Super-Admin Double-Lock Worker BFF", () => {
  beforeAll(async () => {
    const neonPair = await generateKeyPair("EdDSA", { crv: "Ed25519" });
    neonPrivKey = neonPair.privateKey;
    const neonPubJwk = await exportJWK(neonPair.publicKey);
    neonPubJwk.kid = "neon-k1";
    neonPubJwk.alg = "EdDSA";
    neonJwks = { keys: [neonPubJwk] };

    const cfPair = await generateKeyPair("RS256");
    cfPrivKey = cfPair.privateKey;
    const cfPubJwk = await exportJWK(cfPair.publicKey);
    cfPubJwk.kid = "cf-k1";
    cfPubJwk.alg = "RS256";
    cfJwks = { keys: [cfPubJwk] };
  });

  beforeEach(() => {
    clearJwksCacheForTest();
    clearAdminRateLimitForTest();
  });

  it("1. fails closed (403 ADMIN_ALLOWLIST_UNCONFIGURED) when ADMIN_EMAILS is empty/unset", async () => {
    const token = await signNeonJwt("founder@orbit.dev");
    const res = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: { authorization: `Bearer ${token}` },
      }),
      baseEnv({ ADMIN_EMAILS: "" }),
    );
    expect(res.status).toBe(403);
    const body = (await res.json()) as { error: string };
    expect(body.error).toBe("ADMIN_ALLOWLIST_UNCONFIGURED");
  });

  it("2. rejects missing or invalid Neon Auth JWT with 401", async () => {
    const noAuth = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session"),
      baseEnv(),
    );
    expect(noAuth.status).toBe(401);

    const badJwt = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: { authorization: "Bearer not.a.valid.jwt" },
      }),
      baseEnv(),
      async (url) => {
        if (String(url) === NEON_JWKS_URL) {
          return new Response(JSON.stringify(neonJwks), { status: 200 });
        }
        return new Response("{}", { status: 404 });
      },
    );
    expect(badJwt.status).toBe(401);
  });

  it("3. rejects valid Neon Auth JWT when email is NOT in ADMIN_EMAILS (403 ADMIN_EMAIL_FORBIDDEN)", async () => {
    const token = await signNeonJwt("intruder@other.io");
    const res = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: { authorization: `Bearer ${token}` },
      }),
      baseEnv(),
      async (url) => {
        if (String(url) === NEON_JWKS_URL) {
          return new Response(JSON.stringify(neonJwks), { status: 200 });
        }
        return new Response("{}", { status: 404 });
      },
    );
    expect(res.status).toBe(403);
    const body = (await res.json()) as { error: string };
    expect(body.error).toBe("ADMIN_EMAIL_FORBIDDEN");
  });

  it("4. enforces Cloudflare Access Lock 2 (401 missing, 403 mismatch/wrong aud, 200 when both match)", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    const envWithCf = baseEnv({
      CF_ACCESS_TEAM_DOMAIN: CF_DOMAIN,
      CF_ACCESS_AUD: CF_AUD,
      REQUIRE_CF_ACCESS: "1",
    });
    const jwksFetch: typeof fetch = async (url) => {
      const s = String(url);
      if (s === NEON_JWKS_URL) return new Response(JSON.stringify(neonJwks), { status: 200 });
      if (s === CF_JWKS_URL) return new Response(JSON.stringify(cfJwks), { status: 200 });
      return new Response("{}", { status: 404 });
    };

    // Missing Cf-Access-Jwt-Assertion -> 401
    const missingCf = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      envWithCf,
      jwksFetch,
    );
    expect(missingCf.status).toBe(401);

    // Wrong aud -> 403
    const wrongAudCf = await signCfJwt("founder@orbit.dev", "wrong-aud");
    const badAudRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "cf-access-jwt-assertion": wrongAudCf,
        },
      }),
      envWithCf,
      jwksFetch,
    );
    expect(badAudRes.status).toBe(403);

    // Mismatched email (valid allowlisted ops@orbit.dev in CF vs founder@orbit.dev in Neon) -> 403
    const mismatchCf = await signCfJwt("ops@orbit.dev");
    const mismatchRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "cf-access-jwt-assertion": mismatchCf,
        },
      }),
      envWithCf,
      jwksFetch,
    );
    expect(mismatchRes.status).toBe(403);

    // Both valid and matching -> 200
    const goodCf = await signCfJwt("founder@orbit.dev");
    const okRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "cf-access-jwt-assertion": goodCf,
        },
      }),
      envWithCf,
      jwksFetch,
    );
    expect(okRes.status).toBe(200);
    const session = (await okRes.json()) as {
      actor_email: string;
      cf_access_verified: boolean;
      auth_mode: string;
    };
    expect(session.actor_email).toBe("founder@orbit.dev");
    expect(session.cf_access_verified).toBe(true);
    expect(session.auth_mode).toBe("neon_jwt_plus_cf_access");
  });

  it("5. rejects mutating /api/admin/* missing X-Admin-Reason with 400 before hitting orbitd", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    let hitUpstream = false;
    const res = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/status", {
        method: "POST",
        headers: { authorization: `Bearer ${neonJwt}` },
        body: JSON.stringify({ status: "suspended" }),
      }),
      baseEnv(),
      async (url) => {
        if (String(url) === NEON_JWKS_URL) {
          return new Response(JSON.stringify(neonJwks), { status: 200 });
        }
        hitUpstream = true;
        return new Response("{}", { status: 200 });
      },
    );
    expect(res.status).toBe(400);
    expect(hitUpstream).toBe(false);
    const body = (await res.json()) as { error: string };
    expect(body.error).toBe("ADMIN_REASON_REQUIRED");
  });

  it("6. blocks path traversal / non-allowlisted paths and never leaks ORBIT_ADMIN_API_KEY", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    const jwksOnly: typeof fetch = async (url) => {
      if (String(url) === NEON_JWKS_URL) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      throw new Error("Should not hit upstream for non-allowlisted path");
    };

    const traversal = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/tenants/../secrets", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      baseEnv(),
      jwksOnly,
    );
    expect(traversal.status).toBe(404);

    for (const encoded of [
      "https://admin.orbit.dev/api/admin/tenants/%2e%2e",
      "https://admin.orbit.dev/api/admin/tenants/t1%2f..%2f..%2fsecrets/status",
    ]) {
      const res = await handleAdminRequest(
        new Request(encoded, { headers: { authorization: `Bearer ${neonJwt}` } }),
        baseEnv(),
        jwksOnly,
      );
      expect(res.status).toBe(404);
    }

    const sessionRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      baseEnv(),
      jwksOnly,
    );
    const sessionText = await sessionRes.text();
    expect(sessionText).not.toContain("orb_super_secret_admin_key");
  });

  it("7. proxies GET /api/admin/overview and POST /api/admin/tenants/t1/status with no-store & headers", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    const captured: Array<{ url: string; headers: Headers; body?: string }> = [];

    const mockFetch: typeof fetch = async (url, init) => {
      const s = String(url);
      if (s === NEON_JWKS_URL) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      captured.push({
        url: s,
        headers: new Headers(init?.headers),
        body: typeof init?.body === "string" ? init.body : undefined,
      });
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const ovRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/overview", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      baseEnv(),
      mockFetch,
    );
    expect(ovRes.status).toBe(200);
    expect(ovRes.headers.get("cache-control")).toBe("private, no-store");
    expect(ovRes.headers.get("x-robots-tag")).toBe("noindex, nofollow");
    expect(captured[0].url).toBe("http://orbitd.internal:8080/v1/admin/overview");
    expect(captured[0].headers.get("authorization")).toBe("Bearer orb_super_secret_admin_key");

    const mutRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/status", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Abuse ticket #99",
        },
        body: JSON.stringify({ status: "suspended" }),
      }),
      baseEnv(),
      mockFetch,
    );
    expect(mutRes.status).toBe(200);
    expect(captured[1].url).toBe("http://orbitd.internal:8080/v1/admin/tenants/t1/status");
    expect(captured[1].headers.get("x-admin-reason")).toBe("Abuse ticket #99");
    expect(captured[1].headers.get("x-orbit-admin-actor")).toBe("founder@orbit.dev");
  });

  it("8. allows POST /api/admin/enterprise/licenses/command-preview without X-Admin-Reason", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    const res = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/enterprise/licenses/command-preview", {
        method: "POST",
        headers: { authorization: `Bearer ${neonJwt}` },
        body: JSON.stringify({
          kid: "k1",
          subject: "Acme Pilot",
          tier: "startup",
          days: 14,
        }),
      }),
      baseEnv(),
      async (url) => {
        if (String(url) === NEON_JWKS_URL) {
          return new Response(JSON.stringify(neonJwks), { status: 200 });
        }
        return new Response(
          JSON.stringify({ powershell: "orbit-keygen.exe issue ...", bash: "./orbit-keygen issue ..." }),
          { status: 200 },
        );
      },
    );
    expect(res.status).toBe(200);
    const body = (await res.json()) as { powershell: string };
    expect(body.powershell).toContain("orbit-keygen.exe");
  });

  it("9. enforces 413 payload limit and 429 rate limit on admin mutations", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    const jwksFetch: typeof fetch = async (url) => {
      if (String(url) === NEON_JWKS_URL) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const bigRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/status", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Oversized test",
        },
        body: "x".repeat(270_000),
      }),
      baseEnv(),
      jwksFetch,
    );
    expect(bigRes.status).toBe(413);

    for (let i = 0; i < 59; i++) {
      const ok = await handleAdminRequest(
        new Request("https://admin.orbit.dev/api/admin/overview", {
          headers: { authorization: `Bearer ${neonJwt}` },
        }),
        baseEnv(),
        jwksFetch,
      );
      expect(ok.status).toBe(200);
    }
    const throttled = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/overview", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      baseEnv(),
      jwksFetch,
    );
    expect(throttled.status).toBe(429);
    expect(Number(throttled.headers.get("retry-after"))).toBeGreaterThanOrEqual(1);
  });

  it("10. force-refreshes Cloudflare Access JWKS once on key rotation (kid-1 -> kid-2) inside 5m TTL", async () => {
    vi.useFakeTimers();
    try {
      const baseTime = Date.now();
      vi.setSystemTime(baseTime);

      const neonJwt = await signNeonJwt("founder@orbit.dev");
      const envWithCf = baseEnv({
        CF_ACCESS_TEAM_DOMAIN: CF_DOMAIN,
        CF_ACCESS_AUD: CF_AUD,
        REQUIRE_CF_ACCESS: "1",
      });

      const rotatedPair = await generateKeyPair("RS256");
      const rotatedJwk = await exportJWK(rotatedPair.publicKey);
      rotatedJwk.kid = "cf-k2";
      rotatedJwk.alg = "RS256";
      const rotatedJwks = { keys: [rotatedJwk] };
      let cfFetchCount = 0;

      const mockFetch: typeof fetch = async (url) => {
        const s = String(url);
        if (s === NEON_JWKS_URL) {
          return new Response(JSON.stringify(neonJwks), { status: 200 });
        }
        if (s === CF_JWKS_URL) {
          cfFetchCount += 1;
          return new Response(
            JSON.stringify(cfFetchCount === 1 ? cfJwks : rotatedJwks),
            { status: 200 },
          );
        }
        return new Response("{}", { status: 404 });
      };

      // Warm cache with kid-1
      const cfJwt1 = await signCfJwt("founder@orbit.dev");
      const firstRes = await handleAdminRequest(
        new Request("https://admin.orbit.dev/api/admin/session", {
          headers: {
            authorization: `Bearer ${neonJwt}`,
            "cf-access-jwt-assertion": cfJwt1,
          },
        }),
        envWithCf,
        mockFetch,
      );
      expect(firstRes.status).toBe(200);
      expect(cfFetchCount).toBe(1);

      // Advance 15s (still inside 5-minute TTL, past 10s refresh cooldown)
      vi.setSystemTime(baseTime + 15_000);
      const cfJwt2 = await new SignJWT({ email: "founder@orbit.dev" })
        .setProtectedHeader({ alg: "RS256", kid: "cf-k2" })
        .setIssuer(CF_ISS)
        .setAudience(CF_AUD)
        .setSubject("cf_1")
        .setIssuedAt()
        .setExpirationTime("10m")
        .sign(rotatedPair.privateKey);

      const rotatedRes = await handleAdminRequest(
        new Request("https://admin.orbit.dev/api/admin/session", {
          headers: {
            authorization: `Bearer ${neonJwt}`,
            "cf-access-jwt-assertion": cfJwt2,
          },
        }),
        envWithCf,
        mockFetch,
      );
      expect(rotatedRes.status).toBe(200);
      expect(cfFetchCount).toBe(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("11. enforces X-Orbit-Break-Glass-Readonly: 1 on mutations while allowing GET and break-glass end", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    let upstreamHits = 0;
    const mockFetch: typeof fetch = async (url) => {
      if (String(url) === NEON_JWKS_URL) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      upstreamHits += 1;
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const blockedMut = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/status", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Attempt during break glass",
          "x-orbit-break-glass-readonly": "1",
        },
        body: JSON.stringify({ status: "suspended" }),
      }),
      baseEnv(),
      mockFetch,
    );
    expect(blockedMut.status).toBe(403);
    expect(((await blockedMut.json()) as { error: string }).error).toBe(
      "BREAK_GLASS_READONLY_ACTIVE",
    );
    expect(upstreamHits).toBe(0);

    // break-glass start is also blocked when readonly header is active
    const blockedStart = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/break-glass", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Re-start attempt",
          "x-orbit-break-glass-readonly": "1",
        },
        body: JSON.stringify({ action: "start" }),
      }),
      baseEnv(),
      mockFetch,
    );
    expect(blockedStart.status).toBe(403);
    expect(upstreamHits).toBe(0);

    // GET remains allowed
    const getOk = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/tenants/t1", {
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-orbit-break-glass-readonly": "1",
        },
      }),
      baseEnv(),
      mockFetch,
    );
    expect(getOk.status).toBe(200);
    expect(upstreamHits).toBe(1);

    // break-glass end is allowed
    const endOk = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/break-glass", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Finished read-only investigation",
          "x-orbit-break-glass-readonly": "1",
        },
        body: JSON.stringify({ action: "end" }),
      }),
      baseEnv(),
      mockFetch,
    );
    expect(endOk.status).toBe(200);
    expect(upstreamHits).toBe(2);
  });

  it("12. emits Strict-Transport-Security header on /api/admin/* JSON responses", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    const res = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      baseEnv(),
      async (url) => {
        if (String(url) === NEON_JWKS_URL) {
          return new Response(JSON.stringify(neonJwks), { status: 200 });
        }
        return new Response("{}", { status: 404 });
      },
    );
    expect(res.status).toBe(200);
    expect(res.headers.get("strict-transport-security")).toBe(
      "max-age=63072000; includeSubDomains; preload",
    );
  });

  it("13. allowlists break-glass and worker-card emergency routes and enforces X-Admin-Reason", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    const cardId = "11111111-1111-4111-8111-111111111111";
    const mockFetch: typeof fetch = async (url) => {
      if (String(url) === NEON_JWKS_URL) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const cardsRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/worker-cards?trust_tier=scheduled", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      baseEnv(),
      mockFetch,
    );
    expect(cardsRes.status).toBe(200);

    const noReasonQuarantine = await handleAdminRequest(
      new Request(`https://admin.orbit.dev/api/admin/worker-cards/${cardId}/quarantine`, {
        method: "POST",
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      baseEnv(),
      mockFetch,
    );
    expect(noReasonQuarantine.status).toBe(400);
    expect(((await noReasonQuarantine.json()) as { error: string }).error).toBe(
      "ADMIN_REASON_REQUIRED",
    );

    const okQuarantine = await handleAdminRequest(
      new Request(`https://admin.orbit.dev/api/admin/worker-cards/${cardId}/quarantine`, {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Emergency containment ticket #42",
        },
      }),
      baseEnv(),
      mockFetch,
    );
    expect(okQuarantine.status).toBe(200);

    const noReasonBg = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/break-glass", {
        method: "POST",
        headers: { authorization: `Bearer ${neonJwt}` },
        body: JSON.stringify({ action: "start" }),
      }),
      baseEnv(),
      mockFetch,
    );
    expect(noReasonBg.status).toBe(400);
  });

  it("14. /api/neon-auth/* strips host/cf-*/x-forwarded-*/content-length and rewrites cookies for loopback HTTP", async () => {
    let seenUrl = "";
    let seenHeaders = new Headers();
    const res = await handleAdminRequest(
      new Request("http://127.0.0.1:8788/api/neon-auth/get-session?neon_auth_session_verifier=v123", {
        method: "GET",
        headers: {
          host: "evil.example.com",
          "cf-connecting-ip": "1.2.3.4",
          "cf-access-jwt-assertion": "should-not-forward",
          "x-forwarded-for": "9.9.9.9",
          "content-length": "999",
          accept: "application/json",
          "x-force-fetch": "true",
          cookie: "__orbit_sec_better-auth.session_token=tok123; __orbit_host_state=st1",
        },
      }),
      baseEnv(),
      async (url, init) => {
        seenUrl = String(url);
        seenHeaders = new Headers(init?.headers);
        const h = new Headers({
          "content-type": "application/json",
          "set-auth-jwt": "jwt.header.value",
        });
        h.append(
          "set-cookie",
          "__Secure-better-auth.session_token=fresh; Domain=.neon.tech; Path=/neondb/auth; Secure; HttpOnly; SameSite=None; Partitioned",
        );
        return new Response(JSON.stringify({ user: { email: "founder.admin@gmail.com" } }), {
          status: 200,
          headers: h,
        });
      },
    );

    expect(res.status).toBe(200);
    expect(seenUrl).toBe(
      `${NEON_ISS}/get-session?neon_auth_session_verifier=v123`,
    );
    expect(seenHeaders.get("host")).toBeNull();
    expect(seenHeaders.get("cf-connecting-ip")).toBeNull();
    expect(seenHeaders.get("cf-access-jwt-assertion")).toBeNull();
    expect(seenHeaders.get("x-forwarded-for")).toBeNull();
    expect(seenHeaders.get("content-length")).toBeNull();
    expect(seenHeaders.get("x-force-fetch")).toBe("true");
    expect(seenHeaders.get("accept")).toBe("application/json");
    expect(seenHeaders.get("origin")).toBe("http://127.0.0.1:8788");
    expect(seenHeaders.get("cookie")).toBe(
      "__Secure-better-auth.session_token=tok123; __Host-state=st1",
    );

    expect(res.headers.get("set-auth-jwt")).toBe("jwt.header.value");
    expect(res.headers.get("cache-control")).toBe("private, no-store");
    expect(res.headers.get("x-robots-tag")).toBe("noindex, nofollow");
    const rewrittenCookie = res.headers.get("set-cookie") ?? "";
    expect(rewrittenCookie).toContain("__orbit_sec_better-auth.session_token=fresh");
    expect(rewrittenCookie).not.toMatch(/domain=/i);
    expect(rewrittenCookie).not.toMatch(/;\s*secure\b/i);
    expect(rewrittenCookie).not.toMatch(/;\s*partitioned\b/i);
    expect(rewrittenCookie).toContain("SameSite=Lax");
    expect(rewrittenCookie).toContain("Path=/");
  });

  it("15. /api/neon-auth/* returns 503 when unconfigured, 502 on upstream failure, and 403 on cross-site mutation", async () => {
    const unconfigured = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/neon-auth/get-session"),
      baseEnv({ NEON_AUTH_BASE_URL: "" }),
    );
    expect(unconfigured.status).toBe(503);
    expect(((await unconfigured.json()) as { error: string }).error).toBe(
      "NEON_AUTH_NOT_CONFIGURED",
    );

    const upstreamFail = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/neon-auth/get-session"),
      baseEnv(),
      async () => {
        throw new Error("connection reset");
      },
    );
    expect(upstreamFail.status).toBe(502);
    expect(((await upstreamFail.json()) as { error: string }).error).toBe(
      "NEON_AUTH_UPSTREAM_FAILED",
    );

    const crossSite = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/neon-auth/sign-in/email", {
        method: "POST",
        headers: {
          "sec-fetch-site": "cross-site",
          origin: "https://evil.example.com",
          "content-type": "application/json",
        },
        body: JSON.stringify({ email: "a@b.com", password: "secret" }),
      }),
      baseEnv(),
    );
    expect(crossSite.status).toBe(403);
    expect(((await crossSite.json()) as { error: string }).error).toBe(
      "CSRF_ORIGIN_MISMATCH",
    );
  });

  it("16. allows allowlisted founder gmail through Lock 1 and blocks non-allowlisted email with 403 ADMIN_EMAIL_FORBIDDEN", async () => {
    const env = baseEnv({ ADMIN_EMAILS: "founder.admin@gmail.com" });
    const jwksFetch: typeof fetch = async (url) => {
      if (String(url) === NEON_JWKS_URL) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      return new Response("{}", { status: 404 });
    };

    const allowedJwt = await signNeonJwt("Founder.Admin@gmail.com", "founder_sub");
    const allowedRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: { authorization: `Bearer ${allowedJwt}` },
      }),
      env,
      jwksFetch,
    );
    expect(allowedRes.status).toBe(200);
    const body = (await allowedRes.json()) as { actor_email: string; auth_mode: string };
    expect(body.actor_email).toBe("founder.admin@gmail.com");
    expect(body.auth_mode).toBe("neon_jwt");

    const blockedJwt = await signNeonJwt("other.person@gmail.com", "other_sub");
    const blockedRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: { authorization: `Bearer ${blockedJwt}` },
      }),
      env,
      jwksFetch,
    );
    expect(blockedRes.status).toBe(403);
    expect(((await blockedRes.json()) as { error: string }).error).toBe(
      "ADMIN_EMAIL_FORBIDDEN",
    );
  });

  it("17. accepts Neon Auth JWT when iss is the endpoint origin (without /neondb/auth path) and rejects wrong origin or wrong path", async () => {
    const pathBase = `${NEON_ISS}/neondb/auth`;
    const env = baseEnv({
      NEON_AUTH_BASE_URL: pathBase,
      NEON_AUTH_JWKS_URL: `${pathBase}/.well-known/jwks.json`,
      ADMIN_EMAILS: "founder.admin@gmail.com",
    });
    const jwksFetch: typeof fetch = async (url) => {
      if (String(url) === `${pathBase}/.well-known/jwks.json`) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      return new Response("{}", { status: 404 });
    };

    const signWithIss = async (iss: string) =>
      new SignJWT({ email: "founder.admin@gmail.com" })
        .setProtectedHeader({ alg: "EdDSA", kid: "neon-k1" })
        .setIssuer(iss)
        .setSubject("founder_sub")
        .setIssuedAt()
        .setExpirationTime("10m")
        .sign(neonPrivKey);

    // Exact origin (what Neon Managed Better Auth emits) -> 200
    const originRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: { authorization: `Bearer ${await signWithIss(NEON_ISS)}` },
      }),
      env,
      jwksFetch,
    );
    expect(originRes.status).toBe(200);

    // Full configured URL with path -> 200
    const fullRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: { authorization: `Bearer ${await signWithIss(pathBase)}` },
      }),
      env,
      jwksFetch,
    );
    expect(fullRes.status).toBe(200);

    // Different origin -> 401
    const evilOriginRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: {
          authorization: `Bearer ${await signWithIss("https://evil.example.com")}`,
        },
      }),
      env,
      jwksFetch,
    );
    expect(evilOriginRes.status).toBe(401);

    // Same origin, different path suffix -> 401
    const wrongPathRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: {
          authorization: `Bearer ${await signWithIss(`${NEON_ISS}/other/auth`)}`,
        },
      }),
      env,
      jwksFetch,
    );
    expect(wrongPathRes.status).toBe(401);
  });

  it("18. allowlists new 8-tab God Mode routes and blocks mutations during break-glass readonly", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    const calls: string[] = [];
    const mockFetch: typeof fetch = async (url, init) => {
      const s = String(url);
      if (s === NEON_JWKS_URL) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      calls.push(`${init?.method ?? "GET"} ${s}`);
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const sessionRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/session", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      baseEnv(),
      mockFetch,
    );
    expect(sessionRes.status).toBe(200);
    const sessionJson = (await sessionRes.json()) as {
      admin_allowlist_count: number;
      admin_allowlist_emails: string[];
    };
    expect(sessionJson.admin_allowlist_count).toBe(2);
    expect(sessionJson.admin_allowlist_emails).toEqual(["founder@orbit.dev", "ops@orbit.dev"]);

    for (const req of [
      new Request("https://admin.orbit.dev/api/admin/members?limit=25&offset=0", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/tenants", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Pilot onboarding",
        },
        body: JSON.stringify({ tenant_id: "pilot_1", display_name: "Pilot 1" }),
      }),
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/members/m1", {
        method: "PATCH",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Promote member",
        },
        body: JSON.stringify({ role: "admin" }),
      }),
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/members/m1", {
        method: "DELETE",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Offboard member",
        },
      }),
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/invites/inv1", {
        method: "DELETE",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Cancel invite",
        },
      }),
      new Request("https://admin.orbit.dev/api/admin/signer/keys", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/signer/keys/rotate", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Scheduled key rotation",
        },
      }),
      new Request("https://admin.orbit.dev/api/admin/signer/keys/kid_1/revoke", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Revoke retired key",
        },
      }),
    ]) {
      const res = await handleAdminRequest(req, baseEnv(), mockFetch);
      expect(res.status).toBe(200);
    }

    // Break-glass readonly blocks member DELETE and deploy trigger
    for (const req of [
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/members/m1", {
        method: "DELETE",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Should be blocked",
          "x-orbit-break-glass-readonly": "1",
        },
      }),
      new Request("https://admin.orbit.dev/api/admin/site/deploy", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Should be blocked",
          "x-orbit-break-glass-readonly": "1",
        },
        body: JSON.stringify({ target: "site" }),
      }),
    ]) {
      const res = await handleAdminRequest(req, baseEnv(), mockFetch);
      expect(res.status).toBe(403);
      expect(((await res.json()) as { error: string }).error).toBe(
        "BREAK_GLASS_READONLY_ACTIVE",
      );
    }
  });

  it("19. /api/admin/site/deploy returns 503 when unset and triggers hook without leaking URL when set", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    const secretSiteHook = "https://api.cloudflare.com/client/v4/pages/webhooks/deploy_hooks/SECRET_SITE_TOKEN";
    const secretCloudHook = "https://api.cloudflare.com/client/v4/pages/webhooks/deploy_hooks/SECRET_CLOUD_TOKEN";
    const jwksFetch: typeof fetch = async (url) => {
      if (String(url) === NEON_JWKS_URL) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      if (String(url) === secretSiteHook || String(url) === secretCloudHook) {
        return new Response(JSON.stringify({ success: true }), { status: 200 });
      }
      return new Response("{}", { status: 404 });
    };

    const statusUnset = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/site/deploy/status", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      baseEnv(),
      jwksFetch,
    );
    expect(statusUnset.status).toBe(200);
    expect(await statusUnset.json()).toEqual({
      site_hook_configured: false,
      cloud_hook_configured: false,
    });

    const deployUnset = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/site/deploy", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Try deploy without hook",
        },
        body: JSON.stringify({ target: "site" }),
      }),
      baseEnv(),
      jwksFetch,
    );
    expect(deployUnset.status).toBe(503);
    expect(((await deployUnset.json()) as { error: string }).error).toBe(
      "DEPLOY_HOOK_NOT_CONFIGURED",
    );

    const envSet = baseEnv({
      SITE_DEPLOY_HOOK_URL: secretSiteHook,
      CLOUD_DEPLOY_HOOK_URL: secretCloudHook,
    });
    const statusSet = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/site/deploy/status", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      envSet,
      jwksFetch,
    );
    const statusSetText = await statusSet.text();
    expect(statusSet.status).toBe(200);
    expect(statusSetText).not.toContain("SECRET_SITE_TOKEN");
    expect(statusSetText).not.toContain("SECRET_CLOUD_TOKEN");
    expect(JSON.parse(statusSetText)).toEqual({
      site_hook_configured: true,
      cloud_hook_configured: true,
    });

    const deployOk = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/site/deploy", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Publish banner update",
        },
        body: JSON.stringify({ target: "both" }),
      }),
      envSet,
      jwksFetch,
    );
    const deployOkText = await deployOk.text();
    expect(deployOk.status).toBe(202);
    expect(deployOkText).not.toContain("SECRET_SITE_TOKEN");
    expect(deployOkText).not.toContain("SECRET_CLOUD_TOKEN");
    const deployJson = JSON.parse(deployOkText) as {
      target: string;
      results: Array<{ target: string; ok: boolean; status: number }>;
    };
    expect(deployJson.target).toBe("both");
    expect(deployJson.results).toHaveLength(2);
    expect(deployJson.results.every((r) => r.ok)).toBe(true);
  });

  it("20. allowlists all God-Mode v2 routes and blocks mutations during break-glass readonly", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    const mockFetch: typeof fetch = async (url) => {
      if (String(url) === NEON_JWKS_URL) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    for (const req of [
      new Request("https://admin.orbit.dev/api/admin/support-tickets?status=open&limit=25&offset=0", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/support-tickets/tkt_1", {
        method: "PATCH",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Resolved ticket with goodwill credit",
        },
        body: JSON.stringify({ status: "resolved", goodwill_credit_nano_usd: 5_000_000_000 }),
      }),
      new Request("https://admin.orbit.dev/api/admin/errors?status=regression", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/errors/abc123", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/errors/abc123", {
        method: "PATCH",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Mark error resolved after hotfix",
        },
        body: JSON.stringify({ status: "resolved" }),
      }),
      new Request("https://admin.orbit.dev/api/admin/rate-limits/events?limit=25&offset=0", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/rate-limits/reset", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Clear burst throttle for pilot demo",
        },
        body: JSON.stringify({ tenant_id: "t1" }),
      }),
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/rate-limit-override", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/rate-limit-override", {
        method: "PUT",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "2-hour surge boost",
        },
        body: JSON.stringify({ rpm_limit: 600, ttl_minutes: 120 }),
      }),
      new Request("https://admin.orbit.dev/api/admin/ip-rules", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/ip-rules", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Block abusive scanner IP",
        },
        body: JSON.stringify({ ip_or_cidr: "203.0.113.5", action: "block" }),
      }),
      new Request("https://admin.orbit.dev/api/admin/ip-rules/ipr_1", {
        method: "DELETE",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Remove expired block rule",
        },
      }),
      new Request("https://admin.orbit.dev/api/admin/anomalies?window_hours=24", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/diagnostic-bundle", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/feature-flags", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/feature-flags/beta_rag", {
        method: "PUT",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Enable beta RAG for pilot",
        },
        body: JSON.stringify({ enabled: true }),
      }),
      new Request("https://admin.orbit.dev/api/admin/notices", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      new Request("https://admin.orbit.dev/api/admin/notices", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Send maintenance notice",
        },
        body: JSON.stringify({ target_scope: "all", level: "info", title: "Hi", message: "Msg" }),
      }),
      new Request("https://admin.orbit.dev/api/admin/notices/ntc_1", {
        method: "PATCH",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Deactivate notice",
        },
        body: JSON.stringify({ active: false }),
      }),
      new Request("https://admin.orbit.dev/api/admin/fleet/tasks/bulk-cancel", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Cancel runaway batch",
        },
        body: JSON.stringify({ task_ids: ["00000000-0000-0000-0000-000000000001"] }),
      }),
    ]) {
      const res = await handleAdminRequest(req, baseEnv(), mockFetch);
      expect(res.status).toBe(200);
    }

    // Break-glass readonly blocks mutations across ip-rules, bulk-cancel, feature-flags, tickets
    for (const req of [
      new Request("https://admin.orbit.dev/api/admin/ip-rules", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Should fail in readonly",
          "x-orbit-break-glass-readonly": "1",
        },
        body: JSON.stringify({ ip_or_cidr: "198.51.100.1", action: "block" }),
      }),
      new Request("https://admin.orbit.dev/api/admin/fleet/tasks/bulk-cancel", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Should fail in readonly",
          "x-orbit-break-glass-readonly": "1",
        },
        body: JSON.stringify({ task_ids: ["t1"] }),
      }),
      new Request("https://admin.orbit.dev/api/admin/tenants/t1/feature-flags/beta_x", {
        method: "PUT",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Should fail in readonly",
          "x-orbit-break-glass-readonly": "1",
        },
        body: JSON.stringify({ enabled: true }),
      }),
      new Request("https://admin.orbit.dev/api/admin/support-tickets/tkt_1", {
        method: "PATCH",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Should fail in readonly",
          "x-orbit-break-glass-readonly": "1",
        },
        body: JSON.stringify({ status: "resolved" }),
      }),
    ]) {
      const res = await handleAdminRequest(req, baseEnv(), mockFetch);
      expect(res.status).toBe(403);
      expect(((await res.json()) as { error: string }).error).toBe(
        "BREAK_GLASS_READONLY_ACTIVE",
      );
    }
  });

  it("31. allows Part 1B routes, blocks mutations in break-glass readonly, and enforces 3 MiB media upload limit", async () => {
    const neonJwt = await signNeonJwt("founder@orbit.dev");
    const mockFetch: typeof fetch = async (url) => {
      if (String(url) === NEON_JWKS_URL) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    // Allowlisted GETs succeed
    for (const path of [
      "/api/admin/coupons",
      "/api/admin/cms/revisions",
      "/api/admin/cms/media",
      "/api/admin/status-incidents",
      "/api/admin/changelog",
      "/api/admin/credit-packs",
      "/api/admin/exports/tenants",
    ]) {
      const res = await handleAdminRequest(
        new Request(`https://admin.orbit.dev${path}`, {
          headers: { authorization: `Bearer ${neonJwt}` },
        }),
        baseEnv(),
        mockFetch,
      );
      expect(res.status, path).toBe(200);
    }

    // Break-glass read-only blocks Part 1B mutations
    for (const req of [
      new Request("https://admin.orbit.dev/api/admin/coupons", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Blocked in readonly",
          "x-orbit-break-glass-readonly": "1",
        },
        body: JSON.stringify({ code: "TEST", kind: "fixed_credit" }),
      }),
      new Request("https://admin.orbit.dev/api/admin/cms/publish", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Blocked in readonly",
          "x-orbit-break-glass-readonly": "1",
        },
      }),
      new Request("https://admin.orbit.dev/api/admin/cms/media/upload", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Blocked in readonly",
          "x-orbit-break-glass-readonly": "1",
        },
        body: JSON.stringify({ data_base64: "AAAA" }),
      }),
    ]) {
      const res = await handleAdminRequest(req, baseEnv(), mockFetch);
      expect(res.status).toBe(403);
    }

    // Media upload allows > 256 KiB (e.g. 400 KiB) up to 3 MiB, rejects > 3 MiB
    const okUpload = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/cms/media/upload", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Large PNG upload",
        },
        body: JSON.stringify({ data_base64: "A".repeat(400_000) }),
      }),
      baseEnv(),
      mockFetch,
    );
    expect(okUpload.status).toBe(200);

    const tooBigUpload = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/cms/media/upload", {
        method: "POST",
        headers: {
          authorization: `Bearer ${neonJwt}`,
          "x-admin-reason": "Oversized upload",
        },
        body: "x".repeat(3_200_000),
      }),
      baseEnv(),
      mockFetch,
    );
    expect(tooBigUpload.status).toBe(413);

    // CSV export passes text/csv through intact with nosniff + no-store
    const csvFetch: typeof fetch = async (url) => {
      if (String(url) === NEON_JWKS_URL) {
        return new Response(JSON.stringify(neonJwks), { status: 200 });
      }
      return new Response("tenant_id,status\nt1,active\n", {
        status: 200,
        headers: {
          "content-type": "text/csv; charset=utf-8",
          "content-disposition": 'attachment; filename="orbit-tenants.csv"',
        },
      });
    };
    const csvRes = await handleAdminRequest(
      new Request("https://admin.orbit.dev/api/admin/exports/tenants", {
        headers: { authorization: `Bearer ${neonJwt}` },
      }),
      baseEnv(),
      csvFetch,
    );
    expect(csvRes.status).toBe(200);
    expect(csvRes.headers.get("content-type")).toContain("text/csv");
    expect(csvRes.headers.get("x-content-type-options")).toBe("nosniff");
    expect(await csvRes.text()).toBe("tenant_id,status\nt1,active\n");
  });
});
