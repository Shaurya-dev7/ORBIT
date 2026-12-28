import { beforeEach, describe, expect, it } from "vitest";
import { handleCloudRequest, handleCloudScheduled } from "../worker/index";
import { clearRateLimitForTest } from "../worker/security";
import { clearPlatformSettingsCacheForTest } from "../worker/settings";
import type { CloudEnv } from "../worker/types";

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
  DODO_WEBHOOK_SECRET: "dodo_sec_123",
  RAZORPAY_WEBHOOK_SECRET: "rzp_sec_456",
  INR_PER_USD_RATE: "85",
  CLOUD_DEV_AUTH_BYPASS: "1",
};

describe("ORBIT Cloud Worker BFF & Webhooks", () => {
  beforeEach(() => {
    clearPlatformSettingsCacheForTest();
    clearRateLimitForTest();
  });

  it("rejects unauthenticated /api/cloud/* requests with 401", async () => {
    const req = new Request("http://127.0.0.1/api/cloud/credits", {
      method: "GET",
    });
    const res = await handleCloudRequest(req, BASE_ENV);
    expect(res.status).toBe(401);
  });

  it("derives distinct tenant_ids for two users and isolates BYOK requests", async () => {
    const seenTenants: string[] = [];
    const seenKeyToTenant = new Map<string, string>();
    let seq = 0;

    const mockFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      const headers = new Headers(init?.headers);
      if (url.endsWith("/v1/tenants") && init?.method === "POST") {
        const body = JSON.parse(String(init.body)) as { tenant_id: string };
        seenTenants.push(body.tenant_id);
        return new Response(JSON.stringify({ tenant_id: body.tenant_id }), { status: 201 });
      }
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        const body = JSON.parse(String(init.body)) as { tenant_id: string };
        seq += 1;
        const rawKey = `orb_bff_${seq}_${body.tenant_id}`;
        seenKeyToTenant.set(rawKey, body.tenant_id);
        return new Response(JSON.stringify({ raw_key: rawKey }), { status: 201 });
      }
      if (url.includes("/v1/tenant/provider-keys")) {
        const apiKey = headers.get("x-api-key") ?? "";
        const tenant = seenKeyToTenant.get(apiKey) ?? "unknown";
        return new Response(JSON.stringify({ keys: [{ provider: "openai", tenant }] }), {
          status: 200,
        });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const r1 = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/provider-keys", {
        headers: { "x-orbit-dev-user": "alice@startup.io" },
      }),
      BASE_ENV,
      mockFetch,
    );
    const r2 = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/provider-keys", {
        headers: { "x-orbit-dev-user": "bob@other.io" },
      }),
      BASE_ENV,
      mockFetch,
    );

    expect(r1.status).toBe(200);
    expect(r2.status).toBe(200);
    const j1 = (await r1.json()) as { keys: Array<{ tenant: string }> };
    const j2 = (await r2.json()) as { keys: Array<{ tenant: string }> };
    expect(j1.keys[0].tenant).toMatch(/^u_[a-f0-9]{12}$/);
    expect(j2.keys[0].tenant).toMatch(/^u_[a-f0-9]{12}$/);
    expect(j1.keys[0].tenant).not.toBe(j2.keys[0].tenant);
    expect(seenTenants).toContain(j1.keys[0].tenant);
    expect(seenTenants).toContain(j2.keys[0].tenant);
  });

  it("validates Dodo webhook HMAC, enforces $25 minimum, and forwards exact NanoUsd + external_ref", async () => {
    const noopFetch: typeof fetch = async () => new Response("{}", { status: 404 });
    const badReq = new Request("http://127.0.0.1/api/cloud/webhooks/dodo", {
      method: "POST",
      headers: { "webhook-signature": "deadbeef" },
      body: JSON.stringify({ payment_id: "p1", amount_cents: 2500, metadata: { tenant_id: "u_1234" } }),
    });
    expect((await handleCloudRequest(badReq, BASE_ENV, noopFetch)).status).toBe(401);

    // Below-minimum $5 (500 cents) -> 400
    const smallBody = JSON.stringify({
      payment_id: "p_small",
      amount_cents: 500,
      metadata: { tenant_id: "u_1234" },
    });
    const smallSig = await signHmacHex(BASE_ENV.DODO_WEBHOOK_SECRET!, smallBody);
    const smallReq = new Request("http://127.0.0.1/api/cloud/webhooks/dodo", {
      method: "POST",
      headers: { "webhook-signature": `v1=${smallSig}` },
      body: smallBody,
    });
    expect((await handleCloudRequest(smallReq, BASE_ENV, noopFetch)).status).toBe(400);

    // Valid $25 (2500 cents) -> 25_000_000_000 nano-USD with external_ref="dodo:p_ok"
    let forwardedBody: Record<string, unknown> | null = null;
    const okBody = JSON.stringify({
      payment_id: "p_ok",
      amount_cents: 2500,
      metadata: { tenant_id: "u_1234567890ab" },
    });
    const okSig = await signHmacHex(BASE_ENV.DODO_WEBHOOK_SECRET!, okBody);
    const okReq = new Request("http://127.0.0.1/api/cloud/webhooks/dodo", {
      method: "POST",
      headers: { "webhook-signature": okSig },
      body: okBody,
    });
    const okRes = await handleCloudRequest(okReq, BASE_ENV, async (url, init) => {
      if (String(url).includes("/credits/topup")) {
        forwardedBody = JSON.parse(String(init?.body)) as Record<string, unknown>;
        return new Response(JSON.stringify({ balance_nano_usd: 25_000_000_000 }), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    });
    expect(okRes.status).toBe(200);
    expect(forwardedBody).toMatchObject({
      amount_nano_usd: 25_000_000_000,
      external_ref: "dodo:p_ok",
      enforce_credits: true,
    });
  });

  it("validates Razorpay webhook HMAC, enforces ₹2,000 minimum, and converts paise to integer NanoUsd", async () => {
    const noopFetch: typeof fetch = async () => new Response("{}", { status: 404 });
    const badReq = new Request("http://127.0.0.1/api/cloud/webhooks/razorpay", {
      method: "POST",
      headers: { "x-razorpay-signature": "bad" },
      body: JSON.stringify({}),
    });
    expect((await handleCloudRequest(badReq, BASE_ENV, noopFetch)).status).toBe(401);

    // Below minimum ₹500 (50_000 paise) -> 400
    const smallBody = JSON.stringify({
      payload: { payment: { entity: { id: "pay_low", amount: 50_000, notes: { tenant_id: "u_abcd" } } } },
    });
    const smallSig = await signHmacHex(BASE_ENV.RAZORPAY_WEBHOOK_SECRET!, smallBody);
    const smallReq = new Request("http://127.0.0.1/api/cloud/webhooks/razorpay", {
      method: "POST",
      headers: { "x-razorpay-signature": smallSig },
      body: smallBody,
    });
    expect((await handleCloudRequest(smallReq, BASE_ENV, noopFetch)).status).toBe(400);

    // Valid ₹2,000 (200_000 paise) at 85 INR/USD -> floor(200_000 * 10_000_000 / 85) = 23_529_411_764 nano-USD
    let forwardedBody: Record<string, unknown> | null = null;
    const okBody = JSON.stringify({
      payload: { payment: { entity: { id: "pay_2k", amount: 200_000, notes: { tenant_id: "u_abcd" } } } },
    });
    const okSig = await signHmacHex(BASE_ENV.RAZORPAY_WEBHOOK_SECRET!, okBody);
    const okReq = new Request("http://127.0.0.1/api/cloud/webhooks/razorpay", {
      method: "POST",
      headers: { "x-razorpay-signature": okSig },
      body: okBody,
    });
    const okRes = await handleCloudRequest(okReq, BASE_ENV, async (url, init) => {
      if (String(url).includes("/credits/topup")) {
        forwardedBody = JSON.parse(String(init?.body)) as Record<string, unknown>;
        return new Response(JSON.stringify({ balance_nano_usd: 23_529_411_764 }), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    });
    expect(okRes.status).toBe(200);
    expect(forwardedBody).toMatchObject({
      amount_nano_usd: Math.floor((200_000 * 10_000_000) / 85),
      external_ref: "rzp:pay_2k",
      enforce_credits: true,
    });
  });

  it("enforces live signup_mode=waitlist for new users while allowing existing tenants", async () => {
    const mockFetch: typeof fetch = async (input) => {
      const url = String(input);
      if (url.endsWith("/v1/admin/platform-settings")) {
        return new Response(
          JSON.stringify({
            signup_mode: "waitlist",
            starter_grant_nano_usd: 0,
            inr_per_usd_rate_millis: 92_830,
            min_topup_usd_cents: 2500,
            min_topup_inr_paise: 200_000,
            razorpay_enabled: true,
            dodo_enabled: true,
          }),
          { status: 200 },
        );
      }
      if (url.includes("/v1/admin/tenants/u_")) {
        // First call: brand-new user (404), second call: existing user (200)
        if (url.includes("u_existing")) {
          return new Response(JSON.stringify({ tenant: { tenant_id: "u_existing" } }), { status: 200 });
        }
        return new Response(JSON.stringify({ code: "NOT_FOUND" }), { status: 404 });
      }
      if (url.endsWith("/v1/auth/keys")) {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff_mock_waitlist" }), { status: 201 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const blockedRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/bootstrap", {
        method: "POST",
        headers: { "x-orbit-dev-user": "newuser@startup.io" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(blockedRes.status).toBe(403);
    const blockedJson = (await blockedRes.json()) as { code: string };
    expect(blockedJson.code).toBe("SIGNUP_WAITLIST_ONLY");

    // Existing tenant check via explicit sub override
    const existingRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/bootstrap", {
        method: "POST",
        headers: { "x-orbit-dev-user": "existing@startup.io" },
      }),
      BASE_ENV,
      async (input, init) => {
        const url = String(input);
        if (url.endsWith("/v1/admin/platform-settings")) {
          return new Response(
            JSON.stringify({
              signup_mode: "waitlist",
              starter_grant_nano_usd: 0,
              inr_per_usd_rate_millis: 92_830,
              min_topup_usd_cents: 2500,
              min_topup_inr_paise: 200_000,
              razorpay_enabled: true,
              dodo_enabled: true,
            }),
            { status: 200 },
          );
        }
        if (url.includes("/v1/admin/tenants/u_")) {
          return new Response(JSON.stringify({ tenant: { tenant_id: "u_existing" } }), { status: 200 });
        }
        return mockFetch(input, init);
      },
    );
    expect(existingRes.status).toBe(200);
  });

  it("uses live 92830 millis FX rate for Razorpay and logs delivery to /v1/admin/webhooks/deliveries", async () => {
    let topupNanoUsd = 0;
    let loggedDelivery: Record<string, unknown> | null = null;
    const okBody = JSON.stringify({
      payload: { payment: { entity: { id: "pay_live_9283", amount: 200_000, notes: { tenant_id: "u_fx1" } } } },
    });
    const okSig = await signHmacHex(BASE_ENV.RAZORPAY_WEBHOOK_SECRET!, okBody);
    const req = new Request("http://127.0.0.1/api/cloud/webhooks/razorpay", {
      method: "POST",
      headers: { "x-razorpay-signature": okSig },
      body: okBody,
    });

    const res = await handleCloudRequest(req, BASE_ENV, async (url, init) => {
      const s = String(url);
      if (s.endsWith("/v1/admin/platform-settings")) {
        return new Response(
          JSON.stringify({
            signup_mode: "open",
            starter_grant_nano_usd: 0,
            inr_per_usd_rate_millis: 92_830,
            min_topup_usd_cents: 2500,
            min_topup_inr_paise: 200_000,
            razorpay_enabled: true,
            dodo_enabled: true,
          }),
          { status: 200 },
        );
      }
      if (s.includes("/credits/topup")) {
        const b = JSON.parse(String(init?.body)) as { amount_nano_usd: number };
        topupNanoUsd = b.amount_nano_usd;
        return new Response(JSON.stringify({ balance_nano_usd: topupNanoUsd }), { status: 200 });
      }
      if (s.endsWith("/v1/admin/webhooks/deliveries")) {
        loggedDelivery = JSON.parse(String(init?.body)) as Record<string, unknown>;
        return new Response(JSON.stringify({ delivery_id: "whd_1" }), { status: 201 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    });

    expect(res.status).toBe(200);
    expect(topupNanoUsd).toBe(21_544_759_237);
    expect(loggedDelivery).toMatchObject({
      provider: "razorpay",
      external_ref: "rzp:pay_live_9283",
      computed_nano_usd: 21_544_759_237,
      signature_verified: true,
      status: "credited",
    });
  });

  it("proxies public site-config and enterprise-leads with public-only CORS and keeps /api/cloud/* locked down", async () => {
    const preflight = await handleCloudRequest(
      new Request("https://cloud.orbit.dev/api/public/site-config", {
        method: "OPTIONS",
        headers: { origin: "https://orbit-os.example.com" },
      }),
      BASE_ENV,
    );
    expect(preflight.status).toBe(204);
    expect(preflight.headers.get("access-control-allow-origin")).toBe("*");
    expect(preflight.headers.get("access-control-allow-methods")).toContain("POST");

    const cfgRes = await handleCloudRequest(
      new Request("https://cloud.orbit.dev/api/public/site-config", {
        method: "GET",
        headers: { origin: "https://orbit-os.example.com" },
      }),
      BASE_ENV,
      async () => new Response(JSON.stringify({ signup_mode: "open" }), { status: 200 }),
    );
    expect(cfgRes.status).toBe(200);
    expect(cfgRes.headers.get("cache-control")).toBe(
      "public, max-age=30, s-maxage=60, stale-while-revalidate=120",
    );
    expect(cfgRes.headers.get("access-control-allow-origin")).toBe("*");

    const leadRes = await handleCloudRequest(
      new Request("https://cloud.orbit.dev/api/public/enterprise-leads", {
        method: "POST",
        headers: { "content-type": "application/json", origin: "https://orbit-os.example.com" },
        body: JSON.stringify({
          company_name: "Acme",
          contact_name: "Jane",
          email: "jane@acme.io",
          deployment_model: "vpc_self_hosted",
        }),
      }),
      BASE_ENV,
      async () => new Response(JSON.stringify({ accepted: true, lead_id: "lead_1" }), { status: 201 }),
    );
    expect(leadRes.status).toBe(201);
    expect(leadRes.headers.get("access-control-allow-origin")).toBe("*");

    // Authenticated /api/cloud/* MUST NOT return permissive Access-Control-Allow-Origin: *
    const bootRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/bootstrap", {
        method: "POST",
        headers: { "x-orbit-dev-user": "alice@startup.io" },
      }),
      BASE_ENV,
      async () => new Response(JSON.stringify({ ok: true }), { status: 200 }),
    );
    expect(bootRes.headers.get("access-control-allow-origin")).toBeNull();
  });

  it("proxies GET/PUT /api/cloud/profile with X-Orbit-Consent-Ip + email and returns onboarding_completed in bootstrap", async () => {
    let forwardedIp: string | null = null;
    let forwardedEmail: unknown = null;

    const mockFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      const headers = new Headers(init?.headers);
      if (url.endsWith("/v1/tenants")) {
        return new Response(JSON.stringify({ tenant_id: "u_1" }), { status: 201 });
      }
      if (url.endsWith("/v1/auth/keys")) {
        return new Response(JSON.stringify({ raw_key: "orb_key_1" }), { status: 201 });
      }
      if (url.endsWith("/v1/tenant/profile") && init?.method === "GET") {
        return new Response(
          JSON.stringify({ tenant_id: "u_1", onboarding_completed: false, profile: null }),
          { status: 200 },
        );
      }
      if (url.endsWith("/v1/tenant/profile") && init?.method === "PUT") {
        forwardedIp = headers.get("x-orbit-consent-ip");
        const headerEmail = headers.get("x-orbit-actor-email");
        const parsed = JSON.parse(String(init.body)) as Record<string, unknown>;
        forwardedEmail = headerEmail ?? parsed.actor_email;
        return new Response(
          JSON.stringify({
            tenant_id: "u_1",
            onboarding_completed: true,
            profile: { account_type: "individual", workspace_name: "Alice WS" },
          }),
          { status: 200 },
        );
      }
      return new Response(JSON.stringify({}), { status: 200 });
    };

    const boot = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/bootstrap", {
        method: "POST",
        headers: { "x-orbit-dev-user": "alice@acme.io" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(boot.status).toBe(200);
    const bootJson = (await boot.json()) as { onboarding_completed: boolean; profile: unknown };
    expect(bootJson.onboarding_completed).toBe(false);
    expect(bootJson.profile).toBeNull();

    const put = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/profile", {
        method: "PUT",
        headers: {
          "x-orbit-dev-user": "alice@acme.io",
          "cf-connecting-ip": "198.51.100.9",
        },
        body: JSON.stringify({
          account_type: "individual",
          workspace_name: "Alice WS",
          onboarding_completed: true,
          consent_accepted: true,
        }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(put.status).toBe(200);
    expect(forwardedIp).toBe("198.51.100.9");
    expect(forwardedEmail).toBe("alice@acme.io");
  });

  it("creates Razorpay order with fixed server-side amount and verifies HMAC against stored order", async () => {
    const rzpEnv: CloudEnv = {
      ...BASE_ENV,
      RAZORPAY_KEY_ID: "rzp_test_123",
      RAZORPAY_KEY_SECRET: "rzp_secret_789",
    };

    const badPack = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/checkout/razorpay/order", {
        method: "POST",
        headers: { "x-orbit-dev-user": "alice@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ pack_id: "hacked_1_paise" }),
      }),
      rzpEnv,
    );
    expect(badPack.status).toBe(400);

    let persistedAmount = 0;
    let storedTenant = "";
    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/v1/admin/platform-settings")) {
        return new Response(
          JSON.stringify({
            signup_mode: "open",
            inr_per_usd_rate_millis: 85000,
            min_topup_usd_cents: 2500,
            min_topup_inr_paise: 200000,
            razorpay_enabled: true,
            dodo_enabled: true,
          }),
          { status: 200 },
        );
      }
      if (url === "https://api.razorpay.com/v1/orders") {
        const b = JSON.parse(String(init?.body)) as { amount: number };
        persistedAmount = b.amount;
        return new Response(JSON.stringify({ id: "order_rzp_001" }), { status: 200 });
      }
      if (url.endsWith("/v1/admin/billing/orders")) {
        const b = JSON.parse(String(init?.body)) as { tenant_id: string };
        storedTenant = b.tenant_id;
        return new Response(JSON.stringify({ order_id: "order_rzp_001" }), { status: 201 });
      }
      if (url.endsWith("/v1/admin/billing/orders/order_rzp_001") && init?.method === "GET") {
        return new Response(
          JSON.stringify({ order_id: "order_rzp_001", tenant_id: storedTenant }),
          { status: 200 },
        );
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const orderResp = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/checkout/razorpay/order", {
        method: "POST",
        headers: { "x-orbit-dev-user": "alice@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ pack_id: "starter_2k" }),
      }),
      rzpEnv,
      mockFetch,
    );
    expect(orderResp.status).toBe(200);
    expect(persistedAmount).toBe(200_000);

    const forged = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/checkout/razorpay/verify", {
        method: "POST",
        headers: { "x-orbit-dev-user": "alice@acme.io", "content-type": "application/json" },
        body: JSON.stringify({
          razorpay_order_id: "order_rzp_001",
          razorpay_payment_id: "pay_123",
          razorpay_signature: "deadbeef",
        }),
      }),
      rzpEnv,
      mockFetch,
    );
    expect(forged.status).toBe(401);

    const crossTenant = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/checkout/razorpay/verify", {
        method: "POST",
        headers: { "x-orbit-dev-user": "bob@other.io", "content-type": "application/json" },
        body: JSON.stringify({
          razorpay_order_id: "order_rzp_001",
          razorpay_payment_id: "pay_123",
          razorpay_signature: "deadbeef",
        }),
      }),
      rzpEnv,
      mockFetch,
    );
    expect(crossTenant.status).toBe(403);

    const validSig = await signHmacHex("rzp_secret_789", "order_rzp_001|pay_123");
    const verified = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/checkout/razorpay/verify", {
        method: "POST",
        headers: { "x-orbit-dev-user": "alice@acme.io", "content-type": "application/json" },
        body: JSON.stringify({
          razorpay_order_id: "order_rzp_001",
          razorpay_payment_id: "pay_123",
          razorpay_signature: validSig,
        }),
      }),
      rzpEnv,
      mockFetch,
    );
    expect(verified.status).toBe(200);
  });

  it("creates Dodo checkout session and triggers invoice issuance on verified Razorpay webhook", async () => {
    const dodoEnv: CloudEnv = {
      ...BASE_ENV,
      DODO_API_KEY: "dodo_api_key",
      DODO_ENVIRONMENT: "test_mode",
      DODO_PRODUCT_STARTER_25: "pdt_starter_25",
    };

    let dodoUrl = "";
    let issuedRef = "";
    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/v1/admin/platform-settings")) {
        return new Response(
          JSON.stringify({
            signup_mode: "open",
            inr_per_usd_rate_millis: 85000,
            min_topup_usd_cents: 2500,
            min_topup_inr_paise: 200000,
            razorpay_enabled: true,
            dodo_enabled: true,
          }),
          { status: 200 },
        );
      }
      if (url === "https://test.dodopayments.com/checkouts") {
        dodoUrl = url;
        return new Response(
          JSON.stringify({
            session_id: "sess_dodo_1",
            checkout_url: "https://checkout.dodopayments.com/sess_dodo_1",
          }),
          { status: 200 },
        );
      }
      if (url.endsWith("/v1/admin/billing/invoices/issue")) {
        const b = JSON.parse(String(init?.body)) as { external_ref: string };
        issuedRef = b.external_ref;
        return new Response(JSON.stringify({ created_now: true }), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const sessResp = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/checkout/dodo/session", {
        method: "POST",
        headers: { "x-orbit-dev-user": "alice@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ pack_id: "starter_25" }),
      }),
      dodoEnv,
      mockFetch,
    );
    expect(sessResp.status).toBe(200);
    expect(dodoUrl).toBe("https://test.dodopayments.com/checkouts");

    const webhookBody = JSON.stringify({
      event: "payment.captured",
      payload: {
        payment: {
          entity: {
            id: "pay_inv_test_1",
            amount: 200000,
            notes: { tenant_id: "u_alice" },
          },
        },
      },
    });
    const sig = await signHmacHex("rzp_sec_456", webhookBody);
    const whResp = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/webhooks/razorpay", {
        method: "POST",
        headers: { "x-razorpay-signature": sig },
        body: webhookBody,
      }),
      dodoEnv,
      mockFetch,
    );
    expect(whResp.status).toBe(200);
    expect(issuedRef).toBe("rzp:pay_inv_test_1");
  });

  it("sends Resend payment receipt, security alert (zero secrets), founder lead alert, privacy DSAR, and scheduled low-balance emails", async () => {
    const emailEnv: CloudEnv = {
      ...BASE_ENV,
      RESEND_API_KEY: "re_test_123",
      RESEND_API_BASE_URL: "https://resend.mock",
      FOUNDER_ALERT_EMAIL: "founder@orbitkernel.dev",
    };

    const sentEmails: Array<{ to: string[]; subject: string; html: string; text: string; idempotencyKey: string | null }> = [];
    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      const headers = new Headers(init?.headers);
      if (url === "https://resend.mock/emails") {
        const b = JSON.parse(String(init?.body)) as { to: string[]; subject: string; html: string; text: string };
        sentEmails.push({
          ...b,
          idempotencyKey: headers.get("idempotency-key"),
        });
        return new Response(JSON.stringify({ id: "em_1" }), { status: 200 });
      }
      if (url.endsWith("/v1/admin/platform-settings")) {
        return new Response(
          JSON.stringify({
            signup_mode: "open",
            inr_per_usd_rate_millis: 85000,
            min_topup_usd_cents: 2500,
            min_topup_inr_paise: 200000,
            razorpay_enabled: true,
            dodo_enabled: true,
          }),
          { status: 200 },
        );
      }
      if (url.endsWith("/v1/admin/billing/invoices/issue")) {
        return new Response(
          JSON.stringify({
            created_now: true,
            invoice: {
              invoice_number: "ORB/26-27/0009",
              sac_code: "998315",
              buyer_snapshot_json: { billing_email: "buyer@acme.io" },
            },
          }),
          { status: 200 },
        );
      }
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        return new Response(
          JSON.stringify({
            key_id: "key_9",
            key_prefix: "orb_live_",
            name: "ci-key",
            raw_key: "orb_live_SUPER_SECRET_RAW_TOKEN_DO_NOT_LEAK",
          }),
          { status: 201 },
        );
      }
      if (url.endsWith("/v1/public/enterprise-leads") && init?.method === "POST") {
        return new Response(
          JSON.stringify({ lead_id: "lead_42", company_name: "ACME <Script>" }),
          { status: 201 },
        );
      }
      if (url.endsWith("/v1/tenant/privacy/withdraw-consent")) {
        return new Response(
          JSON.stringify({ withdrawn_at: "2026-12-23T00:00:00Z", tenant_status: "suspended" }),
          { status: 200 },
        );
      }
      if (url.endsWith("/v1/tenant/privacy/delete-workspace")) {
        return new Response(
          JSON.stringify({
            deletion_requested_at: "2026-12-23T00:00:00Z",
            scheduled_purge_at: "2027-01-22T00:00:00Z",
          }),
          { status: 200 },
        );
      }
      if (url.endsWith("/v1/admin/alerts/low-balance/claim")) {
        return new Response(
          JSON.stringify({
            alerts: [
              {
                tenant_id: "u_low",
                alert_kind: "low_balance_warning",
                balance_nano_usd: 2_500_000_000,
                workspace_name: "Low WS",
                recipient_email: "ops@low.io",
              },
            ],
          }),
          { status: 200 },
        );
      }
      if (url.endsWith("/v1/tenant/profile")) {
        return new Response(JSON.stringify({ onboarding_completed: true }), { status: 200 });
      }
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        const b = JSON.parse(String(init.body)) as { name?: string };
        if (b.name === "ci-key") {
          return new Response(
            JSON.stringify({
              key: { key_id: "k_em_1", key_prefix: "orb_live_SUP", name: "ci-key" },
              plaintext_key: "orb_live_SUPER_SECRET_RAW_TOKEN_DO_NOT_LEAK",
            }),
            { status: 201 },
          );
        }
        return new Response(JSON.stringify({ plaintext_key: "orb_bff_email_internal" }), { status: 201 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    // (a) Payment receipt email after verified webhook
    const whBody = JSON.stringify({
      payload: { payment: { entity: { id: "pay_em_1", amount: 200000, notes: { tenant_id: "u_buyer" } } } },
    });
    const sig = await signHmacHex("rzp_sec_456", whBody);
    await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/webhooks/razorpay", {
        method: "POST",
        headers: { "x-razorpay-signature": sig },
        body: whBody,
      }),
      emailEnv,
      mockFetch,
    );
    expect(sentEmails.some((e) => e.to[0] === "buyer@acme.io" && e.idempotencyKey === "receipt:rzp:pay_em_1")).toBe(true);

    // (b) Security alert email on API key creation (raw_key NEVER in email)
    await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: { "x-orbit-dev-user": "sec@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ name: "ci-key", project_id: "proj_ci_1" }),
      }),
      emailEnv,
      mockFetch,
    );
    const secEmail = sentEmails.find((e) => e.to[0] === "sec@acme.io");
    expect(secEmail).toBeTruthy();
    expect(secEmail?.html).not.toContain("orb_live_SUPER_SECRET_RAW_TOKEN_DO_NOT_LEAK");
    expect(secEmail?.text).not.toContain("orb_live_SUPER_SECRET_RAW_TOKEN_DO_NOT_LEAK");

    // (c) Founder lead alert with HTML escaping
    await handleCloudRequest(
      new Request("https://cloud.orbit.dev/api/public/enterprise-leads", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          company_name: "ACME <Script>",
          contact_name: "Bob",
          email: "bob@acme.io",
          deployment_model: "vpc",
        }),
      }),
      emailEnv,
      mockFetch,
    );
    const leadEmail = sentEmails.find((e) => e.to[0] === "founder@orbitkernel.dev");
    expect(leadEmail?.html).toContain("ACME &lt;Script&gt;");

    // (d) Privacy withdrawal & deletion proxy + emails
    const wdRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/privacy/withdraw-consent", {
        method: "POST",
        headers: { "x-orbit-dev-user": "dpdp@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ reason: "User request" }),
      }),
      emailEnv,
      mockFetch,
    );
    expect(wdRes.status).toBe(200);

    const delRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/privacy/delete-workspace", {
        method: "POST",
        headers: { "x-orbit-dev-user": "dpdp@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ confirmation: "u_dpdp" }),
      }),
      emailEnv,
      mockFetch,
    );
    expect(delRes.status).toBe(200);
    expect(sentEmails.filter((e) => e.to[0] === "dpdp@acme.io").length).toBe(2);

    // (e) Scheduled low-balance cron claim & send
    const sentCount = await handleCloudScheduled(emailEnv, mockFetch);
    expect(sentCount).toBe(1);
    expect(sentEmails.some((e) => e.to[0] === "ops@low.io" && e.subject.includes("$2.50"))).toBe(true);
  });

  it("serves public status CORS, team invites with copyable link, verified invite acceptance, and 403 workspace spoofing", async () => {
    let acceptedEmail = "";
    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/v1/public/status")) {
        return new Response(JSON.stringify({ status: "operational", storage_healthy: true }), { status: 200 });
      }
      if (url.endsWith("/v1/tenant/team/invites") && init?.method === "POST") {
        return new Response(
          JSON.stringify({
            invite: { invite_id: "inv_1", email: "teammate@acme.io", role: "developer" },
            invite_token: "orb_inv_test123",
          }),
          { status: 201 },
        );
      }
      if (url.endsWith("/v1/admin/team/invites/accept") && init?.method === "POST") {
        const b = JSON.parse(String(init.body)) as { accepting_email: string };
        acceptedEmail = b.accepting_email;
        return new Response(
          JSON.stringify({ tenant_id: "u_org_99", role: "developer" }),
          { status: 200 },
        );
      }
      if (url.includes("/v1/admin/team/memberships")) {
        return new Response(JSON.stringify({ memberships: [] }), { status: 200 });
      }
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff_mock_team" }), { status: 201 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const stRes = await handleCloudRequest(
      new Request("https://cloud.orbit.dev/api/public/status", {
        method: "GET",
        headers: { origin: "https://orbitkernel.dev" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(stRes.status).toBe(200);
    expect(stRes.headers.get("access-control-allow-origin")).toBe("*");

    const invRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/team/invites", {
        method: "POST",
        headers: { "x-orbit-dev-user": "founder@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ email: "teammate@acme.io", role: "developer" }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(invRes.status).toBe(201);
    const invJson = (await invRes.json()) as { invite_url?: string };
    expect(invJson.invite_url).toContain("/app/?invite=orb_inv_test123");

    const accRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/team/invites/accept", {
        method: "POST",
        headers: { "x-orbit-dev-user": "teammate@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ invite_token: "orb_inv_test123", accepting_email: "spoofed@evil.io" }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(accRes.status).toBe(200);
    expect(acceptedEmail).toBe("teammate@acme.io");

    const spoofRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/activation", {
        method: "GET",
        headers: {
          "x-orbit-dev-user": "attacker@evil.io",
          "x-orbit-workspace-tenant": "u_victim_org",
        },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(spoofRes.status).toBe(403);
  });

  it("enforces login + onboarding gate on POST /api/cloud/api-keys and proxies POST /api/mcp", async () => {
    // 1. Unauthenticated POST /api/cloud/api-keys -> 401
    const unauthRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ name: "my-key" }),
      }),
      BASE_ENV,
    );
    expect(unauthRes.status).toBe(401);

    // 2. Authenticated user with onboarding_completed: false -> 403 ONBOARDING_REQUIRED
    const notOnboardedRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: { "x-orbit-dev-user": "new@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ name: "my-key" }),
      }),
      BASE_ENV,
      async (input, init) => {
        const url = String(input);
        if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
          return new Response(JSON.stringify({ plaintext_key: "orb_bff_new" }), { status: 201 });
        }
        if (url.endsWith("/v1/tenant/profile")) {
          return new Response(JSON.stringify({ onboarding_completed: false }), { status: 200 });
        }
        return new Response(JSON.stringify({ ok: true }), { status: 200 });
      },
    );
    expect(notOnboardedRes.status).toBe(403);
    expect(((await notOnboardedRes.json()) as { error: string }).error).toBe("ONBOARDING_REQUIRED");

    // 3. Two distinct users resolve to distinct tenant_ids and cannot mint keys for each other
    const mintedForTenants: string[] = [];
    const multiUserFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      if (url.endsWith("/v1/tenant/profile")) {
        return new Response(JSON.stringify({ onboarding_completed: true }), { status: 200 });
      }
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        const b = JSON.parse(String(init.body)) as { tenant_id: string; name: string };
        if (b.name !== "orbit-cloud-portal-bff") {
          mintedForTenants.push(b.tenant_id);
        }
        return new Response(
          JSON.stringify({
            key: { key_id: "k_1", key_prefix: "orb_1234", name: b.name },
            plaintext_key: `orb_secret_${b.tenant_id}`,
          }),
          { status: 201 },
        );
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const resA = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: { "x-orbit-dev-user": "alice2@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ name: "alice-key", tenant_id: "u_spoofed_victim", project_id: "proj_a" }),
      }),
      BASE_ENV,
      multiUserFetch,
    );
    const resB = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: { "x-orbit-dev-user": "bob2@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ name: "bob-key", tenant_id: "u_spoofed_victim", project_id: "proj_b" }),
      }),
      BASE_ENV,
      multiUserFetch,
    );
    expect(resA.status).toBe(201);
    expect(resB.status).toBe(201);
    expect(mintedForTenants.length).toBe(2);
    expect(mintedForTenants[0]).not.toBe(mintedForTenants[1]);
    expect(mintedForTenants).not.toContain("u_spoofed_victim");

    // 4. POST /api/mcp rejects missing/non-orb_ tokens and proxies valid Bearer orb_... calls
    const mcpNoAuth = await handleCloudRequest(
      new Request("https://cloud.orbit.dev/api/mcp", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize" }),
      }),
      BASE_ENV,
    );
    expect(mcpNoAuth.status).toBe(401);
    expect(((await mcpNoAuth.json()) as { error: string }).error).toBe("ORBIT_API_KEY_REQUIRED");

    const mcpBadTok = await handleCloudRequest(
      new Request("https://cloud.orbit.dev/api/mcp", {
        method: "POST",
        headers: { authorization: "Bearer not_an_orbit_key", "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize" }),
      }),
      BASE_ENV,
    );
    expect(mcpBadTok.status).toBe(401);

    let seenMcpAuth = "";
    const mcpOk = await handleCloudRequest(
      new Request("https://cloud.orbit.dev/api/mcp", {
        method: "POST",
        headers: { authorization: "Bearer orb_valid_mcp_key", "content-type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize" }),
      }),
      BASE_ENV,
      async (input, init) => {
        expect(String(input)).toBe("http://orbitd.local:8080/v1/mcp");
        seenMcpAuth = new Headers(init?.headers).get("authorization") ?? "";
        return new Response(JSON.stringify({ jsonrpc: "2.0", id: 1, result: { ok: true } }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      },
    );
    expect(mcpOk.status).toBe(200);
    expect(seenMcpAuth).toBe("Bearer orb_valid_mcp_key");
  });

  it("blocks CLOUD_DEV_AUTH_BYPASS on non-loopback hosts, enforces rate limits (excluding webhooks), payload limits, and security headers", async () => {
    // 1. Non-loopback host MUST reject x-orbit-dev-user even if CLOUD_DEV_AUTH_BYPASS=1
    const nonLoopback = await handleCloudRequest(
      new Request("https://app.orbitkernel.dev/api/cloud/bootstrap", {
        method: "POST",
        headers: { "x-orbit-dev-user": "victim@acme.io" },
      }),
      BASE_ENV,
    );
    expect(nonLoopback.status).toBe(401);
    expect(nonLoopback.headers.get("cache-control")).toBe("private, no-store");
    expect(nonLoopback.headers.get("x-robots-tag")).toBe("noindex, nofollow");
    expect(nonLoopback.headers.get("x-content-type-options")).toBe("nosniff");
    expect(nonLoopback.headers.get("x-frame-options")).toBe("DENY");

    // 2. Oversized payload on /api/public/enterprise-leads returns 413
    const hugeBody = JSON.stringify({ company_name: "A".repeat(70_000) });
    const tooLarge = await handleCloudRequest(
      new Request("https://app.orbitkernel.dev/api/public/enterprise-leads", {
        method: "POST",
        headers: { "content-type": "application/json", "cf-connecting-ip": "203.0.113.9" },
        body: hugeBody,
      }),
      BASE_ENV,
    );
    expect(tooLarge.status).toBe(413);

    // 3. Rate limit on /api/public/enterprise-leads returns 429 + Retry-After after 10 requests
    for (let i = 0; i < 10; i++) {
      const ok = await handleCloudRequest(
        new Request("https://app.orbitkernel.dev/api/public/enterprise-leads", {
          method: "POST",
          headers: { "content-type": "application/json", "cf-connecting-ip": "198.51.100.42" },
          body: JSON.stringify({ company_name: "Acme", email: "cto@acme.io" }),
        }),
        BASE_ENV,
        async () => new Response(JSON.stringify({ accepted: true, lead_id: `l_${i}` }), { status: 201 }),
      );
      expect(ok.status).toBe(201);
    }
    const throttled = await handleCloudRequest(
      new Request("https://app.orbitkernel.dev/api/public/enterprise-leads", {
        method: "POST",
        headers: { "content-type": "application/json", "cf-connecting-ip": "198.51.100.42" },
        body: JSON.stringify({ company_name: "Acme", email: "cto@acme.io" }),
      }),
      BASE_ENV,
    );
    expect(throttled.status).toBe(429);
    expect(Number(throttled.headers.get("retry-after"))).toBeGreaterThanOrEqual(1);

    // 4. Verified payment webhooks from the same IP are NOT blocked by user rate limits
    const rzpBody = JSON.stringify({
      event: "payment.captured",
      payload: {
        payment: {
          entity: {
            id: "pay_burst_1",
            order_id: "order_burst_1",
            amount: 200000,
            currency: "INR",
            notes: { tenant_id: "u_burst" },
          },
        },
      },
    });
    const sig = await signHmacHex("rzp_sec_456", rzpBody);
    const webhookRes = await handleCloudRequest(
      new Request("https://app.orbitkernel.dev/api/cloud/webhooks/razorpay", {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "cf-connecting-ip": "198.51.100.42",
          "x-razorpay-signature": sig,
        },
        body: rzpBody,
      }),
      BASE_ENV,
      async () => new Response(JSON.stringify({ credited: true, invoice_number: "ORB/26-27/0099" }), { status: 200 }),
    );
    expect(webhookRes.status).toBe(200);
  });

  it("proxies /api/neon-auth/* same-origin, forwards verifier & restored cookies, and rewrites Set-Cookie for localhost HTTP", async () => {
    let seenUrl = "";
    let seenCookie = "";
    let seenOrigin = "";
    let seenForceFetch = "";

    const envWithNeon: CloudEnv = {
      ...BASE_ENV,
      NEON_AUTH_BASE_URL: "https://ep-test.neonauth.us-east-2.aws.neon.tech/neondb/auth",
    };

    const res = await handleCloudRequest(
      new Request(
        "http://localhost:5173/api/neon-auth/get-session?neon_auth_session_verifier=ver_test_123",
        {
          method: "GET",
          headers: {
            cookie: "__orbit_sec_better-auth.session_token=tok_123",
            "x-force-fetch": "true",
          },
        },
      ),
      envWithNeon,
      async (input, init) => {
        seenUrl = String(input);
        const h = new Headers(init?.headers);
        seenCookie = h.get("cookie") ?? "";
        seenOrigin = h.get("origin") ?? "";
        seenForceFetch = h.get("x-force-fetch") ?? "";
        return new Response(JSON.stringify({ user: { email: "ada@acme.io" } }), {
          status: 200,
          headers: {
            "content-type": "application/json",
            "set-auth-jwt": "eyJ.eyJ.sig",
            "set-cookie":
              "__Secure-better-auth.session_token=new_tok; Path=/; Domain=ep-test.neonauth.us-east-2.aws.neon.tech; HttpOnly; Secure; SameSite=None",
          },
        });
      },
    );

    expect(res.status).toBe(200);
    expect(seenUrl).toBe(
      "https://ep-test.neonauth.us-east-2.aws.neon.tech/neondb/auth/get-session?neon_auth_session_verifier=ver_test_123",
    );
    expect(seenCookie).toBe("__Secure-better-auth.session_token=tok_123");
    expect(seenOrigin).toBe("http://localhost:5173");
    expect(seenForceFetch).toBe("true");
    expect(res.headers.get("set-auth-jwt")).toBe("eyJ.eyJ.sig");
    const rewrittenCookie = res.headers.get("set-cookie") ?? "";
    expect(rewrittenCookie).toContain("__orbit_sec_better-auth.session_token=new_tok");
    expect(rewrittenCookie).toContain("SameSite=Lax");
    expect(rewrittenCookie).not.toMatch(/Domain=/i);
    expect(rewrittenCookie).not.toMatch(/;\s*Secure\b/i);

    // Also verify POST /api/neon-auth/sign-in/social strips host & cf-* headers and returns 200
    let seenHeaders: Headers | null = null;
    const socialRes = await handleCloudRequest(
      new Request("http://localhost:5173/api/neon-auth/sign-in/social", {
        method: "POST",
        headers: {
          "content-type": "application/json",
          host: "localhost:5173",
          "cf-connecting-ip": "1.2.3.4",
          "x-forwarded-for": "1.2.3.4",
        },
        body: JSON.stringify({ provider: "google", callbackURL: "http://localhost:5173/auth/callback" }),
      }),
      envWithNeon,
      async (_input, init) => {
        seenHeaders = new Headers(init?.headers);
        return new Response(JSON.stringify({ url: "https://accounts.google.com/o/oauth2/v2/auth?client_id=test" }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      },
    );
    expect(socialRes.status).toBe(200);
    expect(seenHeaders!.get("host")).toBeNull();
    expect(seenHeaders!.get("cf-connecting-ip")).toBeNull();
    expect(seenHeaders!.get("x-forwarded-for")).toBeNull();
    expect(seenHeaders!.get("origin")).toBe("http://localhost:5173");
    const socialBody = (await socialRes.json()) as { url?: string };
    expect(socialBody.url).toContain("https://accounts.google.com/");

    // Verify multiple Set-Cookie headers via getSetCookie() rewrite Path=/neondb/auth -> Path=/ and strip Partitioned
    const multiCookieRes = await handleCloudRequest(
      new Request("http://localhost:5173/api/neon-auth/sign-in/social", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ provider: "google" }),
      }),
      envWithNeon,
      async () => {
        const h = new Headers({ "content-type": "application/json" });
        h.append(
          "set-cookie",
          "__Secure-neon-auth.session_challenge=c1; Path=/neondb/auth; HttpOnly; Secure; SameSite=None; Partitioned",
        );
        h.append(
          "set-cookie",
          "__Secure-neon-auth.session_challange=c2; Path=/neondb/auth; HttpOnly; Secure; SameSite=None; Partitioned",
        );
        return new Response(JSON.stringify({ url: "https://accounts.google.com/o/oauth2/v2/auth" }), {
          status: 200,
          headers: h,
        });
      },
    );
    expect(multiCookieRes.status).toBe(200);
    const outCookies = multiCookieRes.headers.getSetCookie();
    expect(outCookies.length).toBe(2);
    for (const c of outCookies) {
      expect(c).toContain("Path=/");
      expect(c).not.toContain("/neondb/auth");
      expect(c).not.toMatch(/;\s*Partitioned\b/i);
      expect(c).toContain("SameSite=Lax");
    }
  });

  it("proxies approvals, workflows, replay, steering, SSE stream, audit export, and respects security_key_alerts: false", async () => {
    const proxiedCalls: string[] = [];
    let sentResendCount = 0;
    let capturedLastEventId: string | null = null;

    const opsEnv: CloudEnv = {
      ...BASE_ENV,
      RESEND_API_KEY: "re_test_ops",
    };

    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      proxiedCalls.push(`${init?.method ?? "GET"} ${url}`);
      if (url.startsWith("https://api.resend.com")) {
        sentResendCount += 1;
        return new Response(JSON.stringify({ id: "em_skip" }), { status: 200 });
      }
      if (url.endsWith("/v1/tenants")) return new Response("{}", { status: 200 });
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        return new Response(
          JSON.stringify({
            key: { key_id: "k_opt_out", key_prefix: "orb_live_OPT", name: "opt-out" },
            plaintext_key: "orb_live_SECRET_OPT_OUT",
          }),
          { status: 201 },
        );
      }
      if (url.endsWith("/v1/tenant/profile")) {
        return new Response(
          JSON.stringify({
            onboarding_completed: true,
            profile: { notification_preferences: { security_key_alerts: false } },
          }),
          { status: 200 },
        );
      }
      if (url.endsWith("/v1/approvals/pending")) {
        return new Response(
          JSON.stringify({ outcome_unknown_effects: [], pending_plans: [], quarantined_tools: [] }),
          { status: 200 },
        );
      }
      if (url.endsWith("/v1/audit/export")) {
        return new Response(
          JSON.stringify({
            tenant_id: "u_ops",
            exported_at: "2026-12-26T00:00:00Z",
            event_count: 1,
            bundle_digest: "sha256_abc123",
            events: [{ seq_id: 1, kind: "task_completed" }],
          }),
          { status: 200 },
        );
      }
      if (url.includes("/v1/events/stream")) {
        capturedLastEventId = new Headers(init?.headers).get("last-event-id");
        const enc = new TextEncoder();
        return new Response(
          new ReadableStream({
            start(c) {
              c.enqueue(enc.encode('id: 11\nevent: message\ndata: {"seq_id":11}\n\n'));
              c.close();
            },
          }),
          { status: 200, headers: { "content-type": "text/event-stream" } },
        );
      }
      return new Response(JSON.stringify({ ok: true, workflows: [] }), { status: 200 });
    };

    // Unauthenticated SSE rejected
    const unauthSse = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/events/stream"),
      opsEnv,
      mockFetch,
    );
    expect(unauthSse.status).toBe(401);

    // Authenticated SSE forwards Last-Event-ID & sets noindex
    const authSse = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/events/stream?poll_ms=250", {
        headers: { "x-orbit-dev-user": "ops@acme.io", "last-event-id": "10" },
      }),
      opsEnv,
      mockFetch,
    );
    expect(authSse.status).toBe(200);
    expect(authSse.headers.get("content-type")).toContain("text/event-stream");
    expect(authSse.headers.get("x-robots-tag")).toBe("noindex, nofollow");
    expect(capturedLastEventId).toBe("10");

    // Approvals, workflows, events, replay, steer, cancel
    for (const [method, path, body] of [
      ["GET", "/api/cloud/approvals/pending", undefined],
      ["POST", "/api/cloud/effects/eff_1/resolve", '{"source":"human_operator","resolved_status":"succeeded"}'],
      ["POST", "/api/cloud/plans/plan_1/approve", '{"approved":true}'],
      ["GET", "/api/cloud/workflows", undefined],
      ["GET", "/api/cloud/executions/wf_1/events", undefined],
      ["POST", "/api/cloud/executions/wf_1/replay", "{}"],
      ["POST", "/api/cloud/tasks/t_1/steer", '{"message":"use tool B"}'],
      ["POST", "/api/cloud/tasks/t_1/cancel", "{}"],
    ] as const) {
      const r = await handleCloudRequest(
        new Request(`http://127.0.0.1${path}`, {
          method,
          headers: { "x-orbit-dev-user": "ops@acme.io", "content-type": "application/json" },
          body,
        }),
        opsEnv,
        mockFetch,
      );
      expect(r.status).toBe(200);
    }

    // Audit export returns sha256_digest + events_jsonl + private, no-store
    const auditRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/audit/export", {
        headers: { "x-orbit-dev-user": "ops@acme.io" },
      }),
      opsEnv,
      mockFetch,
    );
    expect(auditRes.status).toBe(200);
    expect(auditRes.headers.get("cache-control")).toBe("private, no-store");
    const auditJson = (await auditRes.json()) as { sha256_digest: string; events_jsonl: string };
    expect(auditJson.sha256_digest).toBe("sha256_abc123");
    expect(auditJson.events_jsonl).toContain('"task_completed"');

    // security_key_alerts: false skips email dispatch on API key creation
    const keyRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: { "x-orbit-dev-user": "ops@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ name: "opt-out", project_id: "proj_ops_1" }),
      }),
      opsEnv,
      mockFetch,
    );
    expect(keyRes.status).toBe(201);
    expect(sentResendCount).toBe(0);
    expect(proxiedCalls.some((c) => c.includes("/v1/effects/eff_1/resolve"))).toBe(true);
  });

  it("evicts stale cached BFF key on 401 and retries PUT /api/cloud/profile with a fresh key", async () => {
    let keyMintCount = 0;
    let profilePutCount = 0;
    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/v1/tenants") && init?.method === "POST") {
        return new Response(JSON.stringify({ tenant_id: "u_stale_bff" }), { status: 201 });
      }
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        keyMintCount += 1;
        return new Response(
          JSON.stringify({ plaintext_key: `orb_bff_key_v${keyMintCount}` }),
          { status: 201 },
        );
      }
      if (url.endsWith("/v1/tenant/profile") && init?.method === "PUT") {
        profilePutCount += 1;
        const headers = new Headers(init.headers);
        const usedKey = headers.get("x-api-key");
        if (usedKey === "orb_bff_key_v1") {
          return new Response(
            JSON.stringify({ code: "UNAUTHORIZED", message: "api key invalid: unknown API key" }),
            { status: 401 },
          );
        }
        if (usedKey === "orb_bff_key_v2") {
          return new Response(
            JSON.stringify({ onboarding_completed: true, profile: { workspace_name: "Recovered" } }),
            { status: 200 },
          );
        }
      }
      return new Response("{}", { status: 404 });
    };

    const res = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/profile", {
        method: "PUT",
        headers: { "x-orbit-dev-user": "stale_bff_user@acme.io", "content-type": "application/json" },
        body: JSON.stringify({
          account_type: "individual",
          workspace_name: "Recovered",
          onboarding_completed: true,
        }),
      }),
      BASE_ENV,
      mockFetch,
    );

    expect(res.status).toBe(200);
    expect(keyMintCount).toBe(2);
    expect(profilePutCount).toBe(2);
  });

  it("filters internal BFF/cloud-sdk-key from api-keys and console/summary, blocks 403 revoke on internal keys, and forwards live verify payload", async () => {
    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/v1/tenants") && init?.method === "POST") {
        return new Response(JSON.stringify({ tenant_id: "u_filter_test" }), { status: 201 });
      }
      if (url.includes("/v1/auth/keys?tenant_id=") && init?.method === "GET") {
        return new Response(
          JSON.stringify({
            keys: [
              { key_id: "k_sys_1", name: "orbit-cloud-portal-bff", key_prefix: "orb_sys1", roles: ["admin"] },
              { key_id: "k_sys_2", name: "cloud-sdk-key", key_prefix: "orb_sys2", roles: ["operator"] },
              { key_id: "k_usr_1", name: "Cursor Laptop", key_prefix: "orb_usr1", roles: ["operator"] },
            ],
          }),
          { status: 200 },
        );
      }
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff_filter" }), { status: 201 });
      }
      if (url.endsWith("/v1/tenant/credits")) {
        return new Response(JSON.stringify({ balance_nano_usd: 1000, enforced: true }), { status: 200 });
      }
      if (url.endsWith("/provider-keys") && init?.method === "GET") {
        return new Response(JSON.stringify({ keys: [] }), { status: 200 });
      }
      if (url.endsWith("/projects") && init?.method === "GET") {
        return new Response(JSON.stringify({ projects: [] }), { status: 200 });
      }
      if (url.endsWith("/v1/tenant/activation")) {
        return new Response(JSON.stringify({ onboarding_completed: true }), { status: 200 });
      }
      if (url.endsWith("/provider-keys/pvk_bad/verify") && init?.method === "POST") {
        return new Response(
          JSON.stringify({
            key_id: "pvk_bad",
            provider: "openai",
            ok: false,
            status: "invalid_key",
            http_status: 401,
            latency_ms: 84,
            message: "Invalid or unauthorized key (HTTP 401)",
            checked_at: "2026-12-26T00:00:00Z",
          }),
          { status: 200 },
        );
      }
      return new Response("{}", { status: 404 });
    };

    const keysRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        headers: { "x-orbit-dev-user": "filter@acme.io" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(keysRes.status).toBe(200);
    const keysJson = (await keysRes.json()) as { keys: Array<{ name: string }> };
    expect(keysJson.keys.map((k) => k.name)).toEqual(["Cursor Laptop"]);

    const summaryRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/console/summary", {
        headers: { "x-orbit-dev-user": "filter@acme.io" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(summaryRes.status).toBe(200);
    const summaryJson = (await summaryRes.json()) as { api_keys: Array<{ name: string }> };
    expect(summaryJson.api_keys.map((k) => k.name)).toEqual(["Cursor Laptop"]);

    const revokeSysRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys/k_sys_2/revoke", {
        method: "POST",
        headers: { "x-orbit-dev-user": "filter@acme.io" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(revokeSysRes.status).toBe(403);

    const verifyRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/provider-keys/pvk_bad/verify", {
        method: "POST",
        headers: { "x-orbit-dev-user": "filter@acme.io" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(verifyRes.status).toBe(200);
    const verifyJson = (await verifyRes.json()) as {
      ok: boolean;
      status: string;
      http_status: number;
      latency_ms: number;
      message: string;
    };
    expect(verifyJson.ok).toBe(false);
    expect(verifyJson.status).toBe("invalid_key");
    expect(verifyJson.http_status).toBe(401);
    expect(verifyJson.latency_ms).toBe(84);
  });

  it("rejects tampered, wrong-secret, expired, and future-skewed webhooks, and deduplicates exact replays", async () => {
    const bodyObj = {
      type: "payment.succeeded",
      data: {
        payment_id: "pay_replay_900",
        amount_cents: 2500,
        metadata: { tenant_id: "u_tenant_a" },
      },
    };
    const rawBody = JSON.stringify(bodyObj);
    const validSig = await signHmacHex(BASE_ENV.DODO_WEBHOOK_SECRET!, rawBody);
    const nowSecs = Math.floor(Date.now() / 1000);

    let topupCalls = 0;
    const mockFetch: typeof fetch = async (input) => {
      const url = String(input);
      if (url.endsWith("/v1/admin/settings")) {
        return new Response(
          JSON.stringify({
            razorpay_enabled: true,
            dodo_enabled: true,
            min_topup_inr_paise: 10000,
            min_topup_usd_cents: 500,
            inr_per_usd_rate_millis: 92830,
          }),
          { status: 200 },
        );
      }
      if (url.includes("/credits/topup")) {
        topupCalls += 1;
        return new Response(JSON.stringify({ ok: true, idempotent_replay: false }), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    // 1. Wrong secret -> 401
    const wrongSig = await signHmacHex("wrong_secret", rawBody);
    const wrongRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/webhooks/dodo", {
        method: "POST",
        headers: { "webhook-signature": wrongSig, "webhook-timestamp": String(nowSecs) },
        body: rawBody,
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(wrongRes.status).toBe(401);

    // 2. 1-bit tampered body -> 401
    const tamperedRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/webhooks/dodo", {
        method: "POST",
        headers: { "webhook-signature": validSig, "webhook-timestamp": String(nowSecs) },
        body: rawBody.replace("2500", "2501"),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(tamperedRes.status).toBe(401);

    // 3. Expired timestamp (> 5 min ago) -> 401 WEBHOOK_TIMESTAMP_EXPIRED
    const expiredRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/webhooks/dodo", {
        method: "POST",
        headers: { "webhook-signature": validSig, "webhook-timestamp": String(nowSecs - 600) },
        body: rawBody,
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(expiredRes.status).toBe(401);
    const expiredJson = (await expiredRes.json()) as { error: string };
    expect(expiredJson.error).toBe("WEBHOOK_TIMESTAMP_EXPIRED");

    // 4. Future-skewed timestamp (> 5 min ahead) -> 401 WEBHOOK_TIMESTAMP_EXPIRED
    const futureRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/webhooks/dodo", {
        method: "POST",
        headers: { "webhook-signature": validSig, "webhook-timestamp": String(nowSecs + 600) },
        body: rawBody,
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(futureRes.status).toBe(401);

    // 5. Valid fresh webhook -> 200 (credits once)
    const okRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/webhooks/dodo", {
        method: "POST",
        headers: {
          "webhook-signature": validSig,
          "webhook-timestamp": String(nowSecs),
          "webhook-id": "evt_replay_900",
        },
        body: rawBody,
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(okRes.status).toBe(200);
    expect(topupCalls).toBe(1);

    // 6. Exact replayed webhook -> 200 { duplicate: true }, 0 additional topup calls!
    const replayRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/webhooks/dodo", {
        method: "POST",
        headers: {
          "webhook-signature": validSig,
          "webhook-timestamp": String(nowSecs),
          "webhook-id": "evt_replay_900",
        },
        body: rawBody,
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(replayRes.status).toBe(200);
    const replayJson = (await replayRes.json()) as { duplicate?: boolean };
    expect(replayJson.duplicate).toBe(true);
    expect(topupCalls).toBe(1);
  });

  it("blocks cross-tenant spoofing via X-Orbit-Workspace-Tenant with 403 WORKSPACE_ACCESS_DENIED", async () => {
    const mockFetch: typeof fetch = async (input) => {
      const url = String(input);
      if (url.includes("/v1/tenant/workspaces")) {
        return new Response(
          JSON.stringify({
            workspaces: [{ tenant_id: "u_tenant_a", name: "Tenant A", role: "owner" }],
          }),
          { status: 200 },
        );
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const res = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "GET",
        headers: {
          "x-orbit-dev-user": "tenant_a@acme.io",
          "x-orbit-workspace-tenant": "u_tenant_b_victim",
        },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(res.status).toBe(403);
    const json = (await res.json()) as { error: string };
    expect(json.error).toBe("WORKSPACE_ACCESS_DENIED");
  });

  it("serves split /api/health/live (zero I/O) and /api/health/ready (200 healthy / 503 down), attaches X-Request-Id, and scrubs telemetry errors", async () => {
    const liveRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/health/live", { method: "GET" }),
      BASE_ENV,
      async () => {
        throw new Error("live probe must not perform upstream I/O");
      },
    );
    expect(liveRes.status).toBe(200);
    expect(liveRes.headers.get("x-request-id")).toBeTruthy();

    const readyOk = await handleCloudRequest(
      new Request("http://127.0.0.1/api/health/ready", { method: "GET" }),
      BASE_ENV,
      async (input) => {
        expect(String(input)).toContain("/v1/health/ready");
        return new Response(JSON.stringify({ status: "ready" }), { status: 200 });
      },
    );
    expect(readyOk.status).toBe(200);

    const readyDown = await handleCloudRequest(
      new Request("http://127.0.0.1/api/health/ready", { method: "GET" }),
      BASE_ENV,
      async () => new Response("down", { status: 503 }),
    );
    expect(readyDown.status).toBe(503);

    const telLogs: string[] = [];
    const origErr = console.error;
    console.error = (...args: unknown[]) => {
      telLogs.push(args.map(String).join(" "));
    };
    try {
      const telRes = await handleCloudRequest(
        new Request("http://127.0.0.1/api/cloud/telemetry/errors", {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({
            route: "/app/console",
            component: "ConsoleView",
            message: "Crash with orb_live_secret123 and sk-proj-secret123 and ada@acme.io",
            appVersion: "1.0.0",
          }),
        }),
        BASE_ENV,
      );
      expect(telRes.status).toBe(202);
      const joined = telLogs.join("\n");
      expect(joined).not.toContain("orb_live_secret123");
      expect(joined).not.toContain("sk-proj-secret123");
      expect(joined).not.toContain("ada@acme.io");
    } finally {
      console.error = origErr;
    }
  });

  it("enforces HTTPS production Set-Cookie attributes (HttpOnly; Secure; SameSite=Lax; Path=/) and burst 429 + Retry-After", async () => {
    const envProd: CloudEnv = {
      ...BASE_ENV,
      APP_ENV: "production",
      NEON_AUTH_BASE_URL: "https://ep-test.neonauth.us-east-2.aws.neon.tech/neondb/auth",
    };

    const cookieRes = await handleCloudRequest(
      new Request("https://app.orbit-ai.dev/api/neon-auth/get-session", { method: "GET" }),
      envProd,
      async () =>
        new Response(JSON.stringify({ user: { email: "ada@acme.io" } }), {
          status: 200,
          headers: {
            "content-type": "application/json",
            "set-cookie":
              "__Secure-better-auth.session_token=prod_tok; Path=/neondb/auth; Domain=ep-test.neonauth.us-east-2.aws.neon.tech; HttpOnly; Secure; SameSite=None",
          },
        }),
    );
    expect(cookieRes.status).toBe(200);
    const sc = cookieRes.headers.get("set-cookie") ?? "";
    expect(sc).toContain("HttpOnly");
    expect(sc).toContain("Secure");
    expect(sc).toContain("SameSite=Lax");
    expect(sc).toContain("Path=/");
    expect(sc).not.toMatch(/Domain=/i);

    // Burst rate limit (>10 req/min on /api/public/enterprise-leads) -> 429 + Retry-After
    let got429 = false;
    let retryAfter = "";
    for (let i = 0; i < 15; i++) {
      const r = await handleCloudRequest(
        new Request("https://app.orbit-ai.dev/api/public/enterprise-leads", {
          method: "POST",
          headers: { "content-type": "application/json", "cf-connecting-ip": "203.0.113.77" },
          body: JSON.stringify({ email: `lead${i}@acme.io`, company: "Acme" }),
        }),
        envProd,
        async () => new Response(JSON.stringify({ ok: true }), { status: 201 }),
      );
      if (r.status === 429) {
        got429 = true;
        retryAfter = r.headers.get("retry-after") ?? "";
        break;
      }
    }
    expect(got429).toBe(true);
    expect(Number(retryAfter)).toBeGreaterThan(0);
  });

  it("blocks cross-site CSRF on /api/neon-auth/* with 403 and enforces HTTPS redirect + HSTS on non-loopback hosts", async () => {
    const envWithAuth: CloudEnv = {
      ...BASE_ENV,
      NEON_AUTH_BASE_URL: "https://ep-test.neonauth.us-east-2.aws.neon.tech/neondb/auth",
    };

    // 1. Cross-site Origin on /api/neon-auth POST -> 403 CSRF_ORIGIN_MISMATCH
    const csrfOriginRes = await handleCloudRequest(
      new Request("https://app.orbit-ai.dev/api/neon-auth/sign-out", {
        method: "POST",
        headers: { origin: "https://evil.attacker.example" },
      }),
      envWithAuth,
    );
    expect(csrfOriginRes.status).toBe(403);
    expect(((await csrfOriginRes.json()) as { error: string }).error).toBe("CSRF_ORIGIN_MISMATCH");

    // 2. Sec-Fetch-Site: cross-site on /api/neon-auth POST -> 403 CSRF_ORIGIN_MISMATCH
    const csrfFetchSiteRes = await handleCloudRequest(
      new Request("https://app.orbit-ai.dev/api/neon-auth/sign-in/email", {
        method: "POST",
        headers: { "sec-fetch-site": "cross-site", "content-type": "application/json" },
        body: JSON.stringify({ email: "ada@acme.io", password: "password123" }),
      }),
      envWithAuth,
    );
    expect(csrfFetchSiteRes.status).toBe(403);

    // 3. Non-loopback HTTP -> 301 HTTPS redirect
    const httpRedirect = await handleCloudRequest(
      new Request("http://app.orbit-ai.dev/api/health/live", { method: "GET" }),
      envWithAuth,
    );
    expect(httpRedirect.status).toBe(301);
    expect(httpRedirect.headers.get("location")).toBe("https://app.orbit-ai.dev/api/health/live");

    // 4. Non-loopback HTTPS -> Strict-Transport-Security header
    const httpsRes = await handleCloudRequest(
      new Request("https://app.orbit-ai.dev/api/health/live", { method: "GET" }),
      envWithAuth,
    );
    expect(httpsRes.status).toBe(200);
    expect(httpsRes.headers.get("strict-transport-security")).toContain("max-age=31536000");
  });

  it("rejects JWTs missing iss when NEON_AUTH_BASE_URL is set and skips redundant POST /v1/tenants on cached BFF key", async () => {
    const keyPair = await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"]);
    const pubJwk = (await crypto.subtle.exportKey("jwk", keyPair.publicKey)) as Record<string, unknown>;
    pubJwk.kid = "kid-missing-iss";
    const toB64Url = (bytes: Uint8Array) => {
      let bin = "";
      for (const b of bytes) bin += String.fromCharCode(b);
      return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
    };
    const enc = (obj: unknown) => toB64Url(new TextEncoder().encode(JSON.stringify(obj)));
    const header = enc({ alg: "EdDSA", typ: "JWT", kid: "kid-missing-iss" });
    const payload = enc({
      sub: "user_no_iss",
      email: "noiss@acme.io",
      exp: Math.floor(Date.now() / 1000) + 3600,
    });
    const sigBuf = await crypto.subtle.sign(
      "Ed25519",
      keyPair.privateKey,
      new TextEncoder().encode(`${header}.${payload}`),
    );
    const sig = toB64Url(new Uint8Array(sigBuf));
    const jwtWithoutIss = `${header}.${payload}.${sig}`;

    const envStrictIss: CloudEnv = {
      ...BASE_ENV,
      NEON_AUTH_BASE_URL: "https://ep-test.neonauth.us-east-2.aws.neon.tech/neondb/auth",
      NEON_AUTH_JWKS_URL: "https://ep-test.neonauth.us-east-2.aws.neon.tech/neondb/auth/.well-known/jwks.json",
    };

    const missingIssRes = await handleCloudRequest(
      new Request("https://app.orbit-ai.dev/api/cloud/activation", {
        method: "GET",
        headers: { authorization: `Bearer ${jwtWithoutIss}` },
      }),
      envStrictIss,
      async (input) => {
        if (String(input).includes("jwks.json")) {
          return new Response(JSON.stringify({ keys: [pubJwk] }), { status: 200 });
        }
        return new Response("{}", { status: 200 });
      },
    );
    expect(missingIssRes.status).toBe(401);

    let tenantCreateCalls = 0;
    const cacheFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      if (url.endsWith("/v1/tenants") && init?.method === "POST") {
        tenantCreateCalls += 1;
        return new Response("{}", { status: 201 });
      }
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff_cached_once" }), { status: 201 });
      }
      return new Response(JSON.stringify({ onboarding_completed: true }), { status: 200 });
    };

    const first = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/activation", {
        headers: { "x-orbit-dev-user": "cache_once@acme.io" },
      }),
      BASE_ENV,
      cacheFetch,
    );
    const second = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/activation", {
        headers: { "x-orbit-dev-user": "cache_once@acme.io" },
      }),
      BASE_ENV,
      cacheFetch,
    );
    expect(first.status).toBe(200);
    expect(second.status).toBe(200);
    expect(tenantCreateCalls).toBe(1);
  });

  it("proxies GET and DELETE /api/cloud/projects/:id/memory to tenant-scoped orbitd endpoints", async () => {
    const calls: Array<{ url: string; method: string }> = [];
    const memFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      calls.push({ url, method });
      if (url.endsWith("/v1/tenant/profile")) {
        return new Response(JSON.stringify({ onboarding_completed: true }), { status: 200 });
      }
      if (url.endsWith("/v1/auth/keys") && method === "POST") {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff_mem" }), { status: 201 });
      }
      if (url.endsWith("/projects/prj_123/memory") && method === "GET") {
        return new Response(
          JSON.stringify({
            project_id: "prj_123",
            slug: "alpha",
            entries: [{ scope: "shared", scope_id: "mem", key: "greeting", tags: [], updated_at: "2026-12-26T00:00:00Z" }],
            total_count: 1,
          }),
          { status: 200 },
        );
      }
      if (url.endsWith("/projects/prj_123/memory") && method === "DELETE") {
        return new Response(
          JSON.stringify({ project_id: "prj_123", slug: "alpha", deleted_count: 1 }),
          { status: 200 },
        );
      }
      return new Response("{}", { status: 200 });
    };

    const listRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/projects/prj_123/memory", {
        method: "GET",
        headers: { "x-orbit-dev-user": "mem@acme.io" },
      }),
      BASE_ENV,
      memFetch,
    );
    expect(listRes.status).toBe(200);
    const listBody = (await listRes.json()) as { total_count: number; entries: Array<{ key: string }> };
    expect(listBody.total_count).toBe(1);
    expect(listBody.entries[0].key).toBe("greeting");

    const delRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/projects/prj_123/memory", {
        method: "DELETE",
        headers: { "x-orbit-dev-user": "mem@acme.io" },
      }),
      BASE_ENV,
      memFetch,
    );
    expect(delRes.status).toBe(200);
    const delBody = (await delRes.json()) as { deleted_count: number };
    expect(delBody.deleted_count).toBe(1);
    expect(calls.some((c) => c.url.endsWith("/projects/prj_123/memory") && c.method === "GET")).toBe(true);
    expect(calls.some((c) => c.url.endsWith("/projects/prj_123/memory") && c.method === "DELETE")).toBe(true);
  });

  it("Phase P3: preserves optional null budgets, maps allowed_provider_key_ids, forwards role_routes, API key scope, gateway-runs, and structured gateway errors", async () => {
    const captured: Array<{ url: string; method: string; body?: Record<string, unknown> }> = [];
    const p3Fetch: typeof fetch = async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body
          ? (JSON.parse(init.body) as Record<string, unknown>)
          : undefined;
      captured.push({ url, method, body: parsedBody });

      if (url.endsWith("/v1/auth/keys") && method === "POST") {
        return new Response(
          JSON.stringify({
            key: { key_id: "k_p3", name: parsedBody?.name ?? "k", project_id: parsedBody?.project_id ?? null },
            plaintext_key: "orb_p3_test",
          }),
          { status: 201 },
        );
      }
      if (url.endsWith("/v1/tenant/profile")) {
        return new Response(
          JSON.stringify({ onboarding_completed: true, profile: { notification_preferences: { security_key_alerts: false } } }),
          { status: 200 },
        );
      }
      if (url.includes("/v1/gateway/runs/run_2")) {
        return new Response(
          JSON.stringify({ run_id: "run_2", role: "coder", parent_run_ids: ["run_1"] }),
          { status: 200 },
        );
      }
      if (url.includes("/v1/gateway/runs")) {
        return new Response(
          JSON.stringify({ runs: [{ run_id: "run_2", role: "coder", parent_run_ids: ["run_1"] }] }),
          { status: 200 },
        );
      }
      if (url.includes("/projects/proj_err")) {
        return new Response(
          JSON.stringify({
            error: {
              type: "orbit_configuration_error",
              code: "PROVIDER_KEY_MISSING",
              param: "model",
              message: "No active key for gemini.",
              retryable: false,
              details: {
                requested_model: "gemini-4-neon",
                resolved_provider: "gemini",
                project: "alpha",
                available_providers: ["openai"],
                available_key_names: ["OpenAI Main"],
                pinned_key_names: ["OpenAI Main"],
                configured_roles: ["researcher"],
                suggested_fixes: ["Add a Gemini provider key"],
                docs_url: "/docs/errors/#PROVIDER_KEY_MISSING",
              },
            },
          }),
          { status: 400 },
        );
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    // 1. POST /api/cloud/projects without budget forwards explicit null
    const createRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/projects", {
        method: "POST",
        headers: { "x-orbit-dev-user": "p3@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ slug: "alpha", name: "Alpha" }),
      }),
      BASE_ENV,
      p3Fetch,
    );
    expect(createRes.status).toBe(200);
    const createCall = captured.find((c) => c.url.endsWith("/projects") && c.method === "POST");
    expect(createCall?.body?.daily_budget_nano_usd).toBeNull();

    // 2. PATCH /api/cloud/projects/:id maps allowed_provider_key_ids -> pinned_provider_key_ids,
    // preserves explicit null budget, and serializes role_routes + allow_model_override
    const patchRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/projects/proj_1", {
        method: "PATCH",
        headers: { "x-orbit-dev-user": "p3@acme.io", "content-type": "application/json" },
        body: JSON.stringify({
          daily_budget_nano_usd: null,
          routing_mode: "advanced_role_routing",
          allowed_provider_key_ids: ["k1", "k2", "k3"],
          allow_model_override: false,
          role_routes: {
            researcher: { provider_key_id: "k1", default_model: "gemini-4-neon" },
            coder: { provider_key_id: "k2", default_model: "gpt-6.2-sol" },
          },
        }),
      }),
      BASE_ENV,
      p3Fetch,
    );
    expect(patchRes.status).toBe(200);
    const patchCall = captured.find((c) => c.url.endsWith("/projects/proj_1") && c.method === "PATCH");
    expect(patchCall?.body?.daily_budget_nano_usd).toBeNull();
    expect(patchCall?.body?.pinned_provider_key_ids).toEqual(["k1", "k2", "k3"]);
    expect(patchCall?.body?.routing_mode).toBe("advanced_role_routing");
    const cfg = JSON.parse(String(patchCall?.body?.routing_config_json)) as {
      allow_model_override: boolean;
      role_routes: Record<string, { provider_key_id: string }>;
    };
    expect(cfg.allow_model_override).toBe(false);
    expect(cfg.role_routes.researcher.provider_key_id).toBe("k1");
    expect(cfg.role_routes.coder.provider_key_id).toBe("k2");

    // 3. POST /api/cloud/api-keys strictly rejects null project_id (400) and forwards locked project_id
    const sharedRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: { "x-orbit-dev-user": "p3@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ name: "shared-key", project_id: null }),
      }),
      BASE_ENV,
      p3Fetch,
    );
    expect(sharedRes.status).toBe(400);
    expect(((await sharedRes.json()) as { error?: string }).error).toBe("PROJECT_ID_REQUIRED");
    await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: { "x-orbit-dev-user": "p3@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ name: "locked-key", project_id: "proj_1" }),
      }),
      BASE_ENV,
      p3Fetch,
    );
    const userKeyCalls = captured.filter(
      (c) => c.url.endsWith("/v1/auth/keys") && c.method === "POST" && c.body?.name !== "orbit-cloud-portal-bff",
    );
    expect(userKeyCalls.find((c) => c.body?.name === "shared-key")).toBeUndefined();
    expect(userKeyCalls.find((c) => c.body?.name === "locked-key")?.body?.project_id).toBe("proj_1");

    // 4. GET /api/cloud/gateway-runs and /:runId forward query params cleanly
    const runsRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/gateway-runs?project_id=proj_1&limit=25", {
        method: "GET",
        headers: { "x-orbit-dev-user": "p3@acme.io" },
      }),
      BASE_ENV,
      p3Fetch,
    );
    expect(runsRes.status).toBe(200);
    expect(
      captured.some((c) => c.url.endsWith("/v1/gateway/runs?project_id=proj_1&limit=25")),
    ).toBe(true);

    const runRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/gateway-runs/run_2", {
        method: "GET",
        headers: { "x-orbit-dev-user": "p3@acme.io" },
      }),
      BASE_ENV,
      p3Fetch,
    );
    expect(runRes.status).toBe(200);
    expect(captured.some((c) => c.url.endsWith("/v1/gateway/runs/run_2"))).toBe(true);

    // 5. Structured GatewayErrorResponse passes through unmodified
    const errRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/projects/proj_err", {
        method: "PATCH",
        headers: { "x-orbit-dev-user": "p3@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ name: "Bad" }),
      }),
      BASE_ENV,
      p3Fetch,
    );
    expect(errRes.status).toBe(400);
    const errBody = (await errRes.json()) as { error?: { code?: string; details?: { resolved_provider?: string } } };
    expect(errBody.error?.code).toBe("PROVIDER_KEY_MISSING");
    expect(errBody.error?.details?.resolved_provider).toBe("gemini");
  });

  it("proxies /api/cloud/api-keys/:id/reveal, /rotate (blocking internal keys), and /projects/:id/logs", async () => {
    const captured: Array<{ url: string; method: string; body?: Record<string, unknown> }> = [];
    const mockFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const body =
        typeof init?.body === "string" && init.body.length > 0
          ? (JSON.parse(init.body) as Record<string, unknown>)
          : undefined;
      captured.push({ url, method, body });

      if (url.endsWith("/v1/tenants") && method === "POST") {
        return new Response(JSON.stringify({ tenant_id: body?.tenant_id }), { status: 201 });
      }
      if (url.endsWith("/v1/auth/keys") && method === "POST") {
        return new Response(JSON.stringify({ raw_key: "orb_bff_mock_secret" }), { status: 201 });
      }
      if (url.includes("/v1/auth/keys") && method === "GET") {
        return new Response(
          JSON.stringify({
            keys: [
              {
                key_id: "k_internal",
                name: "orbit-cloud-portal-bff",
                key_prefix: "orb_ws_0000",
                masked_key: "orb_ws_0000••••••••1111",
                retrievable: true,
              },
              {
                key_id: "k_user_proj",
                name: "Cursor Prod",
                key_prefix: "orb_proj_8f2a",
                masked_key: "orb_proj_8f2a••••••••4c91",
                retrievable: true,
                project_id: "proj_alpha",
              },
            ],
          }),
          { status: 200 },
        );
      }
      if (url.includes("/api-keys/k_user_proj/reveal") && method === "POST") {
        return new Response(
          JSON.stringify({
            key_id: "k_user_proj",
            masked_key: "orb_proj_8f2a••••••••4c91",
            api_key: "orb_proj_8f2a_REAL_SECRET_4c91",
          }),
          { status: 200, headers: { "cache-control": "no-store" } },
        );
      }
      if (url.includes("/api-keys/k_user_proj/rotate") && method === "POST") {
        return new Response(
          JSON.stringify({
            revoked_key_id: "k_user_proj",
            api_key: {
              key_id: "k_user_proj_v2",
              name: "Cursor Prod",
              masked_key: "orb_proj_99bb••••••••77cc",
              retrievable: true,
              project_id: "proj_alpha",
            },
            raw_key: "orb_proj_99bb_NEW_SECRET_77cc",
          }),
          { status: 201, headers: { "cache-control": "no-store" } },
        );
      }
      if (url.includes("/projects/proj_alpha/logs") && method === "GET") {
        return new Response(
          JSON.stringify({
            logs: [
              {
                id: "log_1",
                timestamp: "2026-12-27T01:00:00Z",
                severity: "critical",
                api_key_id: "k_user_proj",
                api_key_name: "Cursor Prod",
                event_type: "PROVIDER_KEY_MISSING",
                http_status: 403,
                model: "gpt-6.2-sol",
                latency_ms: 3,
                cost_nano_usd: 0,
                message: "No enabled provider key found",
              },
            ],
            critical_count: 1,
            warning_count: 0,
          }),
          { status: 200 },
        );
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    // 1. Reveal user project key -> 200 + no-store
    const revOk = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys/k_user_proj/reveal", {
        method: "POST",
        headers: { "x-orbit-dev-user": "keys@acme.io" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(revOk.status).toBe(200);
    expect(revOk.headers.get("cache-control")).toContain("no-store");
    const revBody = (await revOk.json()) as { api_key?: string };
    expect(revBody.api_key).toBe("orb_proj_8f2a_REAL_SECRET_4c91");

    // 2. Reveal internal portal key -> 403 INTERNAL_KEY_PROTECTED
    const revBlocked = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys/k_internal/reveal", {
        method: "POST",
        headers: { "x-orbit-dev-user": "keys@acme.io" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(revBlocked.status).toBe(403);
    const revBlockedBody = (await revBlocked.json()) as { error?: string };
    expect(revBlockedBody.error).toBe("INTERNAL_KEY_PROTECTED");

    // 3. Rotate internal portal key -> 403 INTERNAL_KEY_PROTECTED
    const rotBlocked = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys/k_internal/rotate", {
        method: "POST",
        headers: { "x-orbit-dev-user": "keys@acme.io" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(rotBlocked.status).toBe(403);

    // 4. Rotate user project key -> 201 + no-store
    const rotOk = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys/k_user_proj/rotate", {
        method: "POST",
        headers: { "x-orbit-dev-user": "keys@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ name: "Cursor Prod" }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(rotOk.status).toBe(201);
    expect(rotOk.headers.get("cache-control")).toContain("no-store");

    // 5. Project logs proxy forwards severity & api_key_id filters cleanly
    const logsRes = await handleCloudRequest(
      new Request(
        "http://127.0.0.1/api/cloud/projects/proj_alpha/logs?severity=critical&api_key_id=k_user_proj",
        {
          method: "GET",
          headers: { "x-orbit-dev-user": "keys@acme.io" },
        },
      ),
      BASE_ENV,
      mockFetch,
    );
    expect(logsRes.status).toBe(200);
    const logsBody = (await logsRes.json()) as { critical_count: number; logs: Array<{ severity: string }> };
    expect(logsBody.critical_count).toBe(1);
    expect(logsBody.logs[0].severity).toBe("critical");
    expect(
      captured.some((c) =>
        c.url.includes("/projects/proj_alpha/logs?severity=critical&api_key_id=k_user_proj"),
      ),
    ).toBe(true);

    // 6. GET /api/cloud/console/summary preserves project_id, masked_key, and retrievable
    const sumRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/console/summary", {
        method: "GET",
        headers: { "x-orbit-dev-user": "keys@acme.io" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(sumRes.status).toBe(200);
    const sumBody = (await sumRes.json()) as {
      api_keys: Array<{ key_id: string; project_id?: string | null; masked_key?: string; retrievable?: boolean }>;
    };
    const projKey = sumBody.api_keys.find((k) => k.key_id === "k_user_proj");
    expect(projKey?.project_id).toBe("proj_alpha");
    expect(projKey?.masked_key).toBe("orb_proj_8f2a••••••••4c91");
    expect(projKey?.retrievable).toBe(true);
  });

  it("passes /api/v1/* through with orb_ keys (bypassing JWT), allows /api/v1/health, and blocks /api/v1/admin/*", async () => {
    const captured: Array<{ url: string; method: string; headers: Headers; body?: string }> = [];
    const mockFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      const headers = new Headers(init?.headers);
      let body: string | undefined;
      if (init?.body instanceof ArrayBuffer) {
        body = new TextDecoder().decode(init.body);
      } else if (typeof init?.body === "string") {
        body = init.body;
      }
      captured.push({ url, method, headers, body });

      if (url.endsWith("/v1/health")) {
        return new Response(JSON.stringify({ status: "ok" }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      if (url.endsWith("/v1/auth/keys")) {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff_mock_routing" }), {
          status: 201,
          headers: { "content-type": "application/json" },
        });
      }
      if (url.endsWith("/v1/chat/completions")) {
        return new Response(JSON.stringify({ id: "chatcmpl_test" }), {
          status: 200,
          headers: {
            "content-type": "application/json",
            "x-orbit-run-id": "run_abc123",
            "x-orbit-context-applied": "true",
          },
        });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    // 1. GET /api/v1/health succeeds without Neon JWT or orb_ key
    const healthRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/v1/health", { method: "GET" }),
      BASE_ENV,
      mockFetch,
    );
    expect(healthRes.status).toBe(200);
    expect(captured[0].url).toBe("http://orbitd.local:8080/v1/health");

    // 2. Missing token on /api/v1/chat/completions -> 401 ORBIT_API_KEY_REQUIRED
    const missingRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/v1/chat/completions", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ model: "gpt-6.2-sol", messages: [] }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(missingRes.status).toBe(401);
    const missingBody = (await missingRes.json()) as { error?: string };
    expect(missingBody.error).toBe("ORBIT_API_KEY_REQUIRED");

    // 3. Non-orb_ JWT on /api/v1/chat/completions -> 401 ORBIT_API_KEY_REQUIRED
    const badRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/v1/chat/completions", {
        method: "POST",
        headers: {
          "content-type": "application/json",
          authorization: "Bearer eyJhbGciOiJFZERTQSJ9.not_an_orbit_key.sig",
        },
        body: JSON.stringify({ model: "gpt-6.2-sol", messages: [] }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(badRes.status).toBe(401);

    // 4. Valid orb_proj_ key forwards cleanly and preserves X-Orbit-* request & response headers
    const chatRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/v1/chat/completions", {
        method: "POST",
        headers: {
          "content-type": "application/json",
          authorization: "Bearer orb_proj_test1234567890",
          "x-orbit-context-from": "run_prev",
          "x-orbit-project": "researching",
          "x-orbit-role": "researcher",
          "x-orbit-task-id": "11111111-1111-1111-1111-111111111111",
          "x-orbit-attempt-epoch": "2",
          "x-orbit-step-key": "chaos_step_1_llm",
          "x-orbit-priority": "high",
          "x-orbit-provider-key": "sk-ephemeral-local-only-test",
          "x-orbit-provider": "openai",
          "x-orbit-provider-keys": '{"openai":"sk-ephemeral-map-1","openrouter":"sk-or-map-2"}',
        },
        body: JSON.stringify({ model: "nvidia/llama-3.3-70b-instruct", messages: [] }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(chatRes.status).toBe(200);
    expect(chatRes.headers.get("x-orbit-run-id")).toBe("run_abc123");
    expect(chatRes.headers.get("x-orbit-context-applied")).toBe("true");
    const last = captured[captured.length - 1];
    expect(last.url).toBe("http://orbitd.local:8080/v1/chat/completions");
    expect(last.headers.get("authorization")).toBe("Bearer orb_proj_test1234567890");
    expect(last.headers.get("x-orbit-context-from")).toBe("run_prev");
    expect(last.headers.get("x-orbit-project")).toBe("researching");
    expect(last.headers.get("x-orbit-role")).toBe("researcher");
    expect(last.headers.get("x-orbit-task-id")).toBe("11111111-1111-1111-1111-111111111111");
    expect(last.headers.get("x-orbit-attempt-epoch")).toBe("2");
    expect(last.headers.get("x-orbit-step-key")).toBe("chaos_step_1_llm");
    expect(last.headers.get("x-orbit-priority")).toBe("high");
    expect(last.headers.get("x-orbit-provider-key")).toBe("sk-ephemeral-local-only-test");
    expect(last.headers.get("x-orbit-provider")).toBe("openai");
    expect(last.headers.get("x-orbit-provider-keys")).toBe(
      '{"openai":"sk-ephemeral-map-1","openrouter":"sk-or-map-2"}',
    );

    // 5. Anthropic SDK POST /api/v1/messages with x-api-key: orb_proj_... forwards cleanly
    const msgRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/v1/messages", {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "x-api-key": "orb_proj_anthropic123456",
          "anthropic-version": "2023-06-01",
          "anthropic-beta": "prompt-caching-2024-07-31",
        },
        body: JSON.stringify({ model: "claude-sonnet-4", max_tokens: 64, messages: [] }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(msgRes.status).toBe(200);
    const msgLast = captured[captured.length - 1];
    expect(msgLast.url).toBe("http://orbitd.local:8080/v1/messages");
    expect(msgLast.headers.get("x-api-key")).toBe("orb_proj_anthropic123456");
    expect(msgLast.headers.get("anthropic-version")).toBe("2023-06-01");
    expect(msgLast.headers.get("anthropic-beta")).toBe("prompt-caching-2024-07-31");

    // 6. POST /api/cloud/projects forwards routing_mode and routing_config intact to orbitd
    const createProjRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/projects", {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "x-orbit-dev-user": "routing@example.com",
        },
        body: JSON.stringify({
          name: "Dual Role",
          slug: "dual-role",
          routing_mode: "advanced_role_routing",
          routing_config: {
            allow_model_override: true,
            role_routes: {
              triage: { key_id: "pvk_123", default_model: "openrouter/free" },
            },
          },
        }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(createProjRes.status).toBe(200);
    const projCall = captured.find((c) => c.url.endsWith("/projects"));
    expect(projCall).toBeDefined();
    const sentProjBody = JSON.parse(String(projCall?.body ?? "{}")) as {
      routing_mode?: string;
      routing_config_json?: string;
    };
    expect(sentProjBody.routing_mode).toBe("advanced_role_routing");
    expect(JSON.parse(sentProjBody.routing_config_json ?? "{}")).toEqual({
      allow_model_override: true,
      role_routes: {
        triage: { key_id: "pvk_123", default_model: "openrouter/free" },
      },
    });

    // 7. /api/v1/admin/* strictly blocked with 403
    const adminRes = await handleCloudRequest(
      new Request("http://127.0.0.1/api/v1/admin/tenants", {
        method: "GET",
        headers: { authorization: "Bearer orb_proj_test1234567890" },
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(adminRes.status).toBe(403);
  });

  it("HI-03: internal key guard fails closed when key listing returns 500 or throws", async () => {
    const failingFetch: typeof fetch = async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url.includes("/v1/auth/keys?tenant_id=")) {
        return new Response("boom", { status: 500 });
      }
      return new Response(JSON.stringify({}), { status: 200 });
    };
    const res = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys/00000000-0000-0000-0000-000000000001/reveal", {
        method: "POST",
        headers: { authorization: "Bearer test-dev-jwt" },
      }),
      BASE_ENV,
      failingFetch,
    );
    expect([401, 403, 503]).toContain(res.status);
  });

  it("MD-09: checkout handlers return 502 when upstream order persistence fails", async () => {
    const { handleCreateDodoSession } = await import("../worker/checkout");
    const envWithDodo = {
      ...BASE_ENV,
      DODO_API_KEY: "test-dodo-key",
      DODO_PRODUCT_STARTER_25: "prod_test_25",
    };
    const failOrderFetch: typeof fetch = async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url.includes("/v1/admin/platform-settings")) {
        return new Response(JSON.stringify({ dodo_enabled: true }), { status: 200 });
      }
      if (url.includes("/checkouts")) {
        return new Response(
          JSON.stringify({ session_id: "sess_123", checkout_url: "https://test.dodopayments.com/c/123" }),
          { status: 200 },
        );
      }
      if (url.includes("/v1/admin/billing/orders")) {
        return new Response(JSON.stringify({ error: "db down" }), { status: 500 });
      }
      return new Response("ok", { status: 200 });
    };
    const res = await handleCreateDodoSession(
      new Request("http://127.0.0.1/api/cloud/checkout/dodo", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ pack_id: "starter_25" }),
      }),
      envWithDodo,
      { tenantId: "u_test", email: "test@orbit.local", sub: "sub_1" },
      failOrderFetch,
    );
    expect(res.status).toBe(502);
    const body = (await res.json()) as { code?: string };
    expect(body.code).toBe("ORDER_PERSIST_FAILED");
  });

  it("MD-08: webhook rejects missing timestamp in deployed env even without APP_ENV", async () => {
    const prodLikeEnv = {
      ...BASE_ENV,
      APP_ENV: undefined,
      ORBIT_API_BASE_URL: "https://api.orbitkernel.dev",
      DODO_WEBHOOK_SECRET: "whsec_test_123",
    };
    const res = await handleCloudRequest(
      new Request("http://127.0.0.1/api/webhooks/dodo", {
        method: "POST",
        headers: {
          "content-type": "application/json",
          "webhook-signature": "v1=deadbeef",
        },
        body: JSON.stringify({ type: "payment.succeeded", data: {} }),
      }),
      prodLikeEnv,
      async () => new Response("ok", { status: 200 }),
    );
    expect([400, 401]).toContain(res.status);
  });

  it("allows localhost:3000 Origin for /api/neon-auth/* in local dev and blocks evil origins with 403", async () => {
    const devEnv: CloudEnv = {
      ...BASE_ENV,
      APP_ENV: "local",
      NEON_AUTH_BASE_URL: "https://neon-auth.example.com",
    };
    const mockFetch: typeof fetch = async () =>
      new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });

    const allowed = await handleCloudRequest(
      new Request("http://127.0.0.1:8787/api/neon-auth/sign-in/email", {
        method: "POST",
        headers: {
          origin: "http://localhost:3000",
          "content-type": "application/json",
        },
        body: JSON.stringify({ email: "dev@orbitkernel.dev", password: "password123" }),
      }),
      devEnv,
      mockFetch,
    );
    expect(allowed.status).toBe(200);

    const blocked = await handleCloudRequest(
      new Request("http://127.0.0.1:8787/api/neon-auth/sign-in/email", {
        method: "POST",
        headers: {
          origin: "https://evil.example",
          "content-type": "application/json",
        },
        body: JSON.stringify({ email: "dev@orbitkernel.dev", password: "password123" }),
      }),
      devEnv,
      mockFetch,
    );
    expect(blocked.status).toBe(403);
    expect(((await blocked.json()) as { error?: string }).error).toBe("CSRF_ORIGIN_MISMATCH");
  });

  it("rejects POST /api/cloud/api-keys without project_id with 400 PROJECT_ID_REQUIRED", async () => {
    const mockFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff_test" }), { status: 201 });
      }
      if (url.endsWith("/v1/tenant/profile")) {
        return new Response(JSON.stringify({ onboarding_completed: true }), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const res = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: { "x-orbit-dev-user": "projreq@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ name: "global-attempt" }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(res.status).toBe(400);
    const body = (await res.json()) as { error?: string };
    expect(body.error).toBe("PROJECT_ID_REQUIRED");
  });

  it("allows multi-tab burst on POST /api/cloud/bootstrap while still rate-limiting floods with 429", async () => {
    const mockFetch: typeof fetch = async (input, init) => {
      const url = String(input);
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff_boot" }), { status: 201 });
      }
      if (url.includes("/v1/admin/tenants")) {
        return new Response(
          JSON.stringify({ tenants: [{ tenant_id: "u_boot_test", status: "active" }] }),
          { status: 200 },
        );
      }
      if (url.endsWith("/v1/tenant/credits")) {
        return new Response(JSON.stringify({ balance_nano_usd: 1_000_000_000 }), { status: 200 });
      }
      if (url.endsWith("/v1/tenant/guardrails")) {
        return new Response(JSON.stringify({}), { status: 200 });
      }
      if (url.endsWith("/v1/tenant/profile")) {
        return new Response(JSON.stringify({ onboarding_completed: true }), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    // First 35 burst bootstrap calls succeed (previously 429'd after 30 in shared strict bucket)
    for (let i = 0; i < 35; i++) {
      const res = await handleCloudRequest(
        new Request("http://127.0.0.1/api/cloud/bootstrap", {
          method: "POST",
          headers: { "x-orbit-dev-user": "burst@acme.io", "content-type": "application/json" },
        }),
        BASE_ENV,
        mockFetch,
      );
      expect(res.status, `bootstrap call #${i + 1} should succeed`).toBe(200);
    }

    // Excessive flood beyond 90/60s still triggers 429 Too Many Requests
    let saw429 = false;
    for (let i = 35; i < 95; i++) {
      const res = await handleCloudRequest(
        new Request("http://127.0.0.1/api/cloud/bootstrap", {
          method: "POST",
          headers: { "x-orbit-dev-user": "burst@acme.io", "content-type": "application/json" },
        }),
        BASE_ENV,
        mockFetch,
      );
      if (res.status === 429) {
        saw429 = true;
        break;
      }
    }
    expect(saw429).toBe(true);
  });
});
