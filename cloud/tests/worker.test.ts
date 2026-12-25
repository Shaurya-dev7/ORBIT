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
    expect(cfgRes.headers.get("cache-control")).toBe("public, max-age=30");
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
        body: JSON.stringify({ name: "ci-key" }),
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
    expect(invJson.invite_url).toContain("?invite=orb_inv_test123");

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
        body: JSON.stringify({ name: "alice-key", tenant_id: "u_spoofed_victim" }),
      }),
      BASE_ENV,
      multiUserFetch,
    );
    const resB = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/api-keys", {
        method: "POST",
        headers: { "x-orbit-dev-user": "bob2@acme.io", "content-type": "application/json" },
        body: JSON.stringify({ name: "bob-key", tenant_id: "u_spoofed_victim" }),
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
});
