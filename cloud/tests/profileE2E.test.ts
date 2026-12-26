import { describe, expect, it } from "vitest";
import { createCloudApi } from "../src/lib/cloudApi";
import { handleCloudRequest } from "../worker/index";
import type { CloudEnv } from "../worker/types";

const BASE_ENV: CloudEnv = {
  ORBIT_API_BASE_URL: "http://orbitd.local:8080",
  ORBIT_ADMIN_API_KEY: "orb_admin_test",
  CLOUD_DEV_AUTH_BYPASS: "1",
};

describe("Cloud Profile BFF + cloudApi E2E", () => {
  it("forwards display_name, avatar_url, notification_preferences, actor email, consent IP, and rejects >256KB", async () => {
    let capturedBody: Record<string, unknown> = {};
    let capturedActorEmail: string | null = null;
    let capturedConsentIp: string | null = null;

    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/v1/tenants")) return new Response("{}", { status: 200 });
      if (url.endsWith("/v1/auth/keys")) {
        return new Response(JSON.stringify({ plaintext_key: "orb_bff_key" }), { status: 201 });
      }
      if (url.endsWith("/v1/tenant/profile") && init?.method === "PUT") {
        const hdrs = new Headers(init.headers);
        capturedActorEmail = hdrs.get("x-orbit-actor-email");
        capturedConsentIp = hdrs.get("x-orbit-consent-ip");
        capturedBody = JSON.parse(String(init.body ?? "{}")) as Record<string, unknown>;
        return new Response(
          JSON.stringify({
            tenant_id: "u_test",
            onboarding_completed: true,
            profile: capturedBody,
          }),
          { status: 200 },
        );
      }
      return new Response("{}", { status: 200 });
    };

    const res = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/profile", {
        method: "PUT",
        headers: {
          "content-type": "application/json",
          "x-orbit-dev-user": "shaurya@example.com",
          "cf-connecting-ip": "203.0.113.42",
        },
        body: JSON.stringify({
          display_name: "Shaurya Verma",
          avatar_url: "data:image/webp;base64,UklGRh4AAABXRUJQVlA4",
          notification_preferences: {
            low_balance_alerts: true,
            billing_receipts: false,
            security_key_alerts: true,
            weekly_usage_digest: true,
          },
        }),
      }),
      BASE_ENV,
      mockFetch,
    );

    expect(res.status).toBe(200);
    expect(capturedActorEmail).toBe("shaurya@example.com");
    expect(capturedConsentIp).toBe("203.0.113.42");
    expect(capturedBody?.display_name).toBe("Shaurya Verma");
    expect(capturedBody?.avatar_url).toBe("data:image/webp;base64,UklGRh4AAABXRUJQVlA4");

    const huge = await handleCloudRequest(
      new Request("http://127.0.0.1/api/cloud/profile", {
        method: "PUT",
        headers: {
          "content-type": "application/json",
          "x-orbit-dev-user": "shaurya@example.com",
        },
        body: JSON.stringify({ avatar_url: "x".repeat(270 * 1024) }),
      }),
      BASE_ENV,
      mockFetch,
    );
    expect(huge.status).toBe(413);
  });

  it("cloudApi transparently refreshes JWT once on 401 without losing PUT payload", async () => {
    let jwt = "expired_jwt";
    const seenPayloads: string[] = [];
    const seenAuths: string[] = [];

    const mockFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/api/neon-auth/token")) {
        return new Response(JSON.stringify({ token: "fresh_jwt" }), { status: 200 });
      }
      if (url === "/api/cloud/profile") {
        const hdrs = new Headers(init?.headers);
        seenAuths.push(hdrs.get("authorization") ?? "");
        seenPayloads.push(String(init?.body ?? ""));
        if (hdrs.get("authorization") === "Bearer expired_jwt") {
          return new Response(JSON.stringify({ error: "UNAUTHORIZED" }), { status: 401 });
        }
        return new Response(JSON.stringify({ onboarding_completed: true }), { status: 200 });
      }
      return new Response("{}", { status: 200 });
    };

    const api = createCloudApi({
      getJwt: () => jwt,
      setJwt: (next) => {
        jwt = next;
      },
      fetchImpl: mockFetch,
    });

    const out = await api.upsertProfile({ display_name: "Shaurya Verma" });
    expect(out.onboarding_completed).toBe(true);
    expect(jwt).toBe("fresh_jwt");
    expect(seenAuths).toEqual(["Bearer expired_jwt", "Bearer fresh_jwt"]);
    expect(seenPayloads).toEqual([
      JSON.stringify({ display_name: "Shaurya Verma" }),
      JSON.stringify({ display_name: "Shaurya Verma" }),
    ]);
  });
});
