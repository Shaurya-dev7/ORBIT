import { beforeEach, describe, expect, it } from "vitest";
import { handleCloudRequest } from "../worker/index";
import { clearRateLimitForTest } from "../worker/security";
import { clearPlatformSettingsCacheForTest } from "../worker/settings";
import type { CloudEnv } from "../worker/types";
import { translateKernelError } from "../src/lib/plainEnglish";

async function signHmacHex(secret: string, body: string): Promise<string> {
  const enc = new TextEncoder();
  const key = await crypto.subtle.importKey(
    "raw",
    enc.encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const sig = await crypto.subtle.sign("HMAC", key, enc.encode(body));
  return Array.from(new Uint8Array(sig))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

const BASE_ENV: CloudEnv = {
  APP_ENV: "local",
  ORBIT_API_BASE_URL: "http://orbitd.local:8080",
  ORBIT_ADMIN_API_KEY: "orb_admin_test",
  DODO_WEBHOOK_SECRET: "dodo_sec_edge",
  RAZORPAY_WEBHOOK_SECRET: "rzp_sec_edge",
  INR_PER_USD_RATE: "92.83",
  CLOUD_DEV_AUTH_BYPASS: "1",
};

describe("ORBIT Cloud Console BFF Edge Cases", () => {
  beforeEach(() => {
    clearPlatformSettingsCacheForTest();
    clearRateLimitForTest();
  });

  it("rejects unauthenticated requests to console routes with 401", async () => {
    for (const [method, path] of [
      ["GET", "/api/cloud/console/summary"],
      ["POST", "/api/cloud/provider-keys"],
      ["GET", "/api/cloud/projects"],
      ["POST", "/api/cloud/projects"],
      ["PATCH", "/api/cloud/api-keys/key-1"],
    ] as const) {
      const res = await handleCloudRequest(
        new Request(`http://127.0.0.1${path}`, { method }),
        BASE_ENV,
      );
      expect(res.status).toBe(401);
    }
  });

  it("blocks POST /api/cloud/api-keys before onboarding with 403 ONBOARDING_REQUIRED", async () => {
    const mockFetch: typeof fetch = async (input) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/v1/tenants")) {
        return new Response(JSON.stringify({ ok: true }), { status: 200 });
      }
      if (url.endsWith("/v1/auth/keys")) {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff_mock" }), { status: 201 });
      }
      if (url.endsWith("/v1/tenant/profile")) {
        return new Response(JSON.stringify({ onboarding_completed: false }), { status: 200 });
      }
      return new Response("{}", { status: 200 });
    };

    const res = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: {
          "x-orbit-dev-user": "newuser@example.com",
          "content-type": "application/json",
        },
        body: JSON.stringify({ name: "My Key" }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(res.status).toBe(403);
    const body = (await res.json()) as { error: string };
    expect(body.error).toBe("ONBOARDING_REQUIRED");
  });

  it("ignores forged tenant_id in body and scopes strictly to JWT-derived tenant", async () => {
    const seenUrls: string[] = [];
    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      seenUrls.push(url);
      if (url.endsWith("/v1/tenants")) {
        return new Response(JSON.stringify({ ok: true }), { status: 200 });
      }
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        const body = JSON.parse(String(init.body ?? "{}")) as { tenant_id?: string };
        expect(body.tenant_id).not.toBe("victim_tenant");
        return new Response(
          JSON.stringify({
            key: { key_id: "k1", name: "Safe Key", key_prefix: "orb_1" },
            plaintext_key: "orb_live_safe_1",
          }),
          { status: 201 },
        );
      }
      if (url.endsWith("/v1/tenant/profile")) {
        return new Response(JSON.stringify({ onboarding_completed: true }), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const res = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: {
          "x-orbit-dev-user": "attacker@example.com",
          "content-type": "application/json",
        },
        body: JSON.stringify({ tenant_id: "victim_tenant", name: "Safe Key", project_id: "proj_edge_1" }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(res.status).toBe(201);
    expect(seenUrls.every((u) => !u.includes("victim_tenant"))).toBe(true);
  });

  it("returns 400 INVALID_JSON on malformed JSON bodies (never 500)", async () => {
    const mockFetch: typeof fetch = async (input) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/v1/tenants")) return new Response("{}", { status: 200 });
      if (url.endsWith("/v1/auth/keys")) {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff" }), { status: 201 });
      }
      if (url.endsWith("/v1/tenant/profile")) {
        return new Response(JSON.stringify({ onboarding_completed: true }), { status: 200 });
      }
      return new Response("{}", { status: 200 });
    };

    for (const [method, path] of [
      ["POST", "/api/cloud/provider-keys"],
      ["POST", "/api/cloud/projects"],
      ["POST", "/api/cloud/api-keys"],
      ["PUT", "/api/cloud/provider-keys/order"],
    ] as const) {
      const res = await handleCloudRequest(
        new Request(`http://127.0.0.1${path}`, {
          method,
          headers: {
            "x-orbit-dev-user": "alice@example.com",
            "content-type": "application/json",
          },
          body: "{not-valid-json",
        }),
        BASE_ENV,
        mockFetch,
      );
      expect(res.status).toBe(400);
      const data = (await res.json()) as { error: string };
      expect(data.error).toBe("INVALID_JSON");
    }
  });

  it("rejects invalid webhook HMAC (401) and below-minimum Dodo/Razorpay amounts (400)", async () => {
    const mockFetch: typeof fetch = async () => new Response(JSON.stringify({ ok: true }), { status: 200 });
    const badDodo = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/webhooks/dodo", {
        method: "POST",
        headers: {
          "webhook-id": "wh_1",
          "webhook-timestamp": "1700000000",
          "webhook-signature": "v1,deadbeef",
          "content-type": "application/json",
        },
        body: JSON.stringify({ type: "payment.succeeded" }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(badDodo.status).toBe(401);

    const lowRzpBody = JSON.stringify({
      event: "payment.captured",
      payload: {
        payment: {
          entity: {
            id: "pay_low",
            amount: 50_000, // ₹500 < ₹2,000 minimum
            currency: "INR",
            notes: { tenant_id: "u_1234567890ab" },
          },
        },
      },
    });
    const rzpSig = await signHmacHex(BASE_ENV.RAZORPAY_WEBHOOK_SECRET!, lowRzpBody);
    const lowRzp = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/webhooks/razorpay", {
        method: "POST",
        headers: {
          "x-razorpay-signature": rzpSig,
          "content-type": "application/json",
        },
        body: lowRzpBody,
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(lowRzp.status).toBe(400);
  });

  it("translates kernel error codes to plain-English guidance while preserving code", () => {
    for (const code of [
      "OUTCOME_UNKNOWN",
      "PROJECT_BUDGET_EXHAUSTED",
      "TENANT_CREDITS_EXHAUSTED",
      "VELOCITY_WATCHDOG_TRIPPED",
      "ALL_PROVIDERS_EXHAUSTED",
      "PROJECT_SCOPE_MISMATCH",
      "PROVIDER_KEY_NAME_CONFLICT",
    ]) {
      const t = translateKernelError(code);
      expect(t.code).toBe(code);
      expect(t.title.length).toBeGreaterThan(5);
      expect(t.action.length).toBeGreaterThan(5);
    }
  });

  it("streams properly escaped CSV from GET /api/cloud/dashboard/ledger.csv", async () => {
    const mockFetch: typeof fetch = async (input) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/v1/tenants")) return new Response("{}", { status: 200 });
      if (url.endsWith("/v1/auth/keys")) {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff" }), { status: 201 });
      }
      if (url.endsWith("/v1/tenant/profile")) {
        return new Response(JSON.stringify({ onboarding_completed: true }), { status: 200 });
      }
      if (url.includes("/dashboard")) {
        return new Response(
          JSON.stringify({
            ledger: [
              {
                entry_id: "led_1",
                ts: "2026-12-25T10:00:00Z",
                entry_type: "recharge",
                operation: "top_up",
                project_name: "Research, 1",
                task_or_ref: "rzp_123",
                quantity: 1,
                unit_rate_label: "Prepaid top-up",
                delta_nano_usd: 25_000_000_000,
                balance_after_nano_usd: 25_000_000_000,
              },
            ],
          }),
          { status: 200 },
        );
      }
      return new Response("{}", { status: 200 });
    };

    const res = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/dashboard/ledger.csv?range=7d", {
        method: "GET",
        headers: { "x-orbit-dev-user": "csv@example.com" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(res.status).toBe(200);
    expect(res.headers.get("content-type")).toContain("text/csv");
    expect(res.headers.get("content-disposition")).toContain("orbit-ledger.csv");
    const csv = await res.text();
    expect(csv).toContain("entry_id,timestamp,type,operation");
    expect(csv).toContain('"Research, 1"');
    expect(csv).toContain("25.000000,25000.00");
  });

  it("handles unified /app/* SPA routing, convenience redirects, X-Robots-Tag, and /api/* auth", async () => {
    const envWithAssets = {
      ...BASE_ENV,
      ASSETS: {
        fetch: async (req: Request) => {
          const url = new URL(req.url);
          if (url.pathname === "/app/index.html") {
            return new Response("<html><body>ORBIT Cloud App</body></html>", {
              status: 200,
              headers: { "content-type": "text/html; charset=utf-8" },
            });
          }
          if (url.pathname === "/404.html") {
            return new Response("<html><body>Not Found</body></html>", {
              status: 200,
              headers: { "content-type": "text/html; charset=utf-8" },
            });
          }
          return new Response("<html><body>Static Site</body></html>", {
            status: 200,
            headers: { "content-type": "text/html; charset=utf-8" },
          });
        },
      },
    };

    const appNoSlash = await handleCloudRequest(new Request("http://127.0.0.1/app"), envWithAssets);
    expect(appNoSlash.status).toBe(301);
    expect(appNoSlash.headers.get("location")).toBe("http://127.0.0.1/app/");

    const consoleRedirect = await handleCloudRequest(new Request("http://127.0.0.1/console"), envWithAssets);
    expect(consoleRedirect.status).toBe(302);
    expect(consoleRedirect.headers.get("location")).toBe("http://127.0.0.1/app/console");

    const dashboardRedirect = await handleCloudRequest(new Request("http://127.0.0.1/dashboard"), envWithAssets);
    expect(dashboardRedirect.status).toBe(302);
    expect(dashboardRedirect.headers.get("location")).toBe("http://127.0.0.1/app/dashboard");

    const appDashboard = await handleCloudRequest(new Request("http://127.0.0.1/app/dashboard"), envWithAssets);
    expect(appDashboard.status).toBe(200);
    expect(appDashboard.headers.get("x-robots-tag")).toBe("noindex, nofollow");
    expect(await appDashboard.text()).toContain("ORBIT Cloud App");

    const unauthApi = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/console/summary"),
      envWithAssets,
    );
    expect(unauthApi.status).toBe(401);
  });
});
