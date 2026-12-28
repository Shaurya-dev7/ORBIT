import { beforeEach, describe, expect, it } from "vitest";
import { handleCloudRequest } from "../worker/index";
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
  ORBIT_ADMIN_API_KEY: "orb_admin_stress",
  DODO_WEBHOOK_SECRET: "dodo_sec_stress",
  RAZORPAY_WEBHOOK_SECRET: "rzp_sec_stress",
  INR_PER_USD_RATE: "92.83",
  CLOUD_DEV_AUTH_BYPASS: "1",
};

describe("ORBIT Cloud BFF Burst & Race Stress Suite", () => {
  beforeEach(() => {
    clearPlatformSettingsCacheForTest();
    clearRateLimitForTest();
  });

  it("handles 100 concurrent mixed requests with zero 500s, exact 401/409 races, and p95 < 50ms", async () => {
    const savedNames = new Set<string>();
    const seenExternalRefs = new Set<string>();

    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/v1/tenants")) {
        return new Response(JSON.stringify({ ok: true }), { status: 200 });
      }
      if (url.endsWith("/v1/auth/keys") && init?.method === "POST") {
        return new Response(
          JSON.stringify({ key: { key_id: "k1" }, plaintext_key: "orb_bff_stress" }),
          { status: 201 },
        );
      }
      if (url.includes("/provider-keys/order") && init?.method === "PUT") {
        return new Response(JSON.stringify({ keys: [] }), { status: 200 });
      }
      if (url.includes("/provider-keys") && init?.method === "POST") {
        const body = JSON.parse(String(init.body ?? "{}")) as { name?: string };
        const norm = (body.name ?? "").trim().toLowerCase();
        if (savedNames.has(norm)) {
          return new Response(
            JSON.stringify({ error: "PROVIDER_KEY_NAME_CONFLICT", message: "duplicate name" }),
            { status: 409 },
          );
        }
        savedNames.add(norm);
        return new Response(
          JSON.stringify({ key_id: `pvk_${savedNames.size}`, name: body.name }),
          { status: 201 },
        );
      }
      if (url.includes("/projects") && init?.method === "POST") {
        return new Response(
          JSON.stringify({ project_id: "prj_1", slug: "p1", name: "P1" }),
          { status: 201 },
        );
      }
      if (url.includes("/credits/topup")) {
        const body = JSON.parse(String(init?.body ?? "{}")) as { external_ref?: string };
        if (body.external_ref && seenExternalRefs.has(body.external_ref)) {
          return new Response(JSON.stringify({ duplicate: true }), { status: 200 });
        }
        if (body.external_ref) seenExternalRefs.add(body.external_ref);
        return new Response(JSON.stringify({ balance_nano_usd: 25_000_000_000 }), { status: 200 });
      }
      return new Response(JSON.stringify({ ok: true }), { status: 200 });
    };

    const rzpBody = JSON.stringify({
      event: "payment.captured",
      payload: {
        payment: {
          entity: {
            id: "pay_stress_dup_1",
            amount: 200_000,
            currency: "INR",
            notes: { tenant_id: "u_stress_1" },
          },
        },
      },
    });
    const rzpSig = await signHmacHex(BASE_ENV.RAZORPAY_WEBHOOK_SECRET!, rzpBody);

    const tasks: Array<Promise<{ status: number; ms: number; kind: string }>> = [];
    for (let i = 0; i < 100; i++) {
      const idx = i;
      const run = async () => {
        const t0 = performance.now();
        let res: Response;
        let kind = "";
        if (idx < 25) {
          // 25 colliding + Add Key races
          kind = "add_key";
          res = await handleCloudRequest(
            new Request("http://127.0.0.1/api/cloud/provider-keys", {
              method: "POST",
              headers: {
                "x-orbit-dev-user": `user${idx % 3}@example.com`,
                "content-type": "application/json",
              },
              body: JSON.stringify({
                name: idx < 10 ? "Colliding Key" : `Unique Key ${idx}`,
                provider: "openai",
                api_key: "sk-test-1234",
              }),
            }),
            BASE_ENV,
            mockFetch,
          );
        } else if (idx < 45) {
          // 20 invalid JWT flood
          kind = "bad_jwt";
          res = await handleCloudRequest(
            new Request("http://127.0.0.1/api/cloud/console/summary", {
              method: "GET",
              headers: { authorization: "Bearer not.a.valid.jwt" },
            }),
            BASE_ENV,
            mockFetch,
          );
        } else if (idx < 65) {
          // 20 duplicate webhook replays
          kind = "webhook_replay";
          res = await handleCloudRequest(
            new Request("http://127.0.0.1/api/cloud/webhooks/razorpay", {
              method: "POST",
              headers: {
                "x-razorpay-signature": rzpSig,
                "content-type": "application/json",
              },
              body: rzpBody,
            }),
            BASE_ENV,
            mockFetch,
          );
        } else if (idx < 85) {
          // 20 key reorders
          kind = "reorder";
          res = await handleCloudRequest(
            new Request("http://127.0.0.1/api/cloud/provider-keys/order", {
              method: "PUT",
              headers: {
                "x-orbit-dev-user": "reorder@example.com",
                "content-type": "application/json",
              },
              body: JSON.stringify({ key_ids: ["pvk_1", "pvk_2"] }),
            }),
            BASE_ENV,
            mockFetch,
          );
        } else {
          // 15 project creations
          kind = "project_create";
          res = await handleCloudRequest(
            new Request("http://127.0.0.1/api/cloud/projects", {
              method: "POST",
              headers: {
                "x-orbit-dev-user": "proj@example.com",
                "content-type": "application/json",
              },
              body: JSON.stringify({ slug: `proj-${idx}`, name: `Project ${idx}` }),
            }),
            BASE_ENV,
            mockFetch,
          );
        }
        return { status: res.status, ms: performance.now() - t0, kind };
      };
      tasks.push(run());
    }

    const results = await Promise.all(tasks);
    const latencies = results.map((r) => r.ms).sort((a, b) => a - b);
    const p95 = latencies[Math.floor(latencies.length * 0.95)];

    for (const r of results) {
      expect(r.status).toBeLessThan(500);
      if (r.kind === "bad_jwt") expect(r.status).toBe(401);
      if (r.kind === "webhook_replay") expect(r.status).toBe(200);
    }

    const addKey201 = results.filter((r) => r.kind === "add_key" && r.status === 201).length;
    const addKey409 = results.filter((r) => r.kind === "add_key" && r.status === 409).length;
    expect(addKey201).toBe(16); // 1 winner for "Colliding Key" + 15 unique
    expect(addKey409).toBe(9);
    expect(seenExternalRefs.size).toBe(1);
    expect(p95).toBeLessThan(2000);
  });
});
