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
  return fetchFn(`${base}${path}`, { ...init, headers });
}

async function ensureTenantAndBffKey(
  env: CloudEnv,
  user: AuthenticatedUser,
  fetchFn: typeof fetch,
): Promise<string> {
  // 1. Ensure tenant exists idempotently
  await orbitAdminFetch(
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

  // 2. Ensure a cached tenant-scoped API key exists so all /v1/tenant/* calls are strictly tenant-bound
  const cached = tenantBffKeyCache.get(user.tenantId);
  if (cached) {
    return cached;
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
      if (tenantBffKeyCache.size >= 500) {
        const oldest = tenantBffKeyCache.keys().next().value;
        if (oldest) tenantBffKeyCache.delete(oldest);
      }
      tenantBffKeyCache.set(user.tenantId, tenantKey);
      return tenantKey;
    }
  }
  throw new Error(`Failed to mint tenant BFF key for ${user.tenantId} (status ${keyResp.status})`);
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
  return fetchFn(`${base}${path}`, { ...init, headers });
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

export async function handleCloudRequest(
  req: Request,
  env: CloudEnv,
  fetchFn: typeof fetch = fetch,
): Promise<Response> {
  const url = new URL(req.url);
  const path = url.pathname;

  if (!path.startsWith("/api/")) {
    if (env.ASSETS) {
      return env.ASSETS.fetch(req);
    }
    return errorResponse("NOT_FOUND", "Static assets binding unavailable", 404);
  }

  if (
    (path === "/api/public/site-config" ||
      path === "/api/public/status" ||
      path === "/api/public/enterprise-leads") &&
    req.method === "OPTIONS"
  ) {
    return new Response(null, {
      status: 204,
      headers: withPublicCorsHeaders({}, req, env),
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
          "cache-control": "public, max-age=15",
        },
        req,
        env,
      ),
    });
  }
  if (path === "/api/public/site-config" && req.method === "GET") {
    const r = await orbitAdminFetch(env, "/v1/public/site-config", { method: "GET" }, fetchFn);
    const body = await r.json().catch(() => ({}));
    return new Response(JSON.stringify(body), {
      status: r.status,
      headers: withPublicCorsHeaders(
        {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "public, max-age=30",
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
        await sendFounderLeadAlertEmail(env, fetchFn, {
          companyName: parsedLead.company_name ?? respBody.company_name ?? "Unknown",
          contactName: parsedLead.contact_name ?? "Unknown",
          email: parsedLead.email ?? "",
          deploymentModel: parsedLead.deployment_model ?? "vpc",
          leadId: respBody.lead_id ?? String(Date.now()),
        });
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
    });
    const respText = await upstream.text();
    return new Response(respText, {
      status: upstream.status,
      headers: {
        "content-type": upstream.headers.get("content-type") || "application/json; charset=utf-8",
      },
    });
  }

  const authResult = await authenticateRequest(req, env, fetchFn);
  if (authResult instanceof Response) {
    return authResult;
  }
  let user = authResult;
  const isStrictCloudRoute =
    path.startsWith("/api/cloud/checkout/") ||
    path === "/api/cloud/api-keys" ||
    path === "/api/cloud/bootstrap";
  const cloudRate = checkRateLimit(
    `cloud:${isStrictCloudRoute ? "strict" : "std"}:${user.tenantId}`,
    isStrictCloudRoute ? 30 : 120,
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
      await orbitAdminFetch(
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
      const r = await orbitTenantFetch(env, user, "/v1/tenant/profile", { method: "GET" }, fetchFn);
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
    if (req.method === "PUT") {
      const raw = (await req.json().catch(() => ({}))) as Record<string, unknown>;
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
        await sendWelcomeEmail(env, fetchFn, {
          to: user.email,
          tenantId: user.tenantId,
          workspaceName: profResp.profile?.workspace_name ?? "My Workspace",
          accountType: profResp.profile?.account_type ?? "individual",
        });
      }
      return jsonResponse(profResp, r.status);
    }
  }

  if (path === "/api/cloud/provider-keys" && req.method === "GET") {
    const r = await orbitTenantFetch(env, user, "/v1/tenant/provider-keys", { method: "GET" }, fetchFn);
    return jsonResponse(await r.json().catch(() => ({})), r.status);
  }

  if (path.startsWith("/api/cloud/provider-keys/")) {
    const provider = decodeURIComponent(path.slice("/api/cloud/provider-keys/".length));
    if (req.method === "PUT") {
      const body = await req.text();
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenant/provider-keys/${encodeURIComponent(provider)}`,
        { method: "PUT", body },
        fetchFn,
      );
      if (r.ok) {
        await sendSecurityAlertEmail(env, fetchFn, {
          to: user.email,
          tenantId: user.tenantId,
          eventKind: "byok_saved",
          detail: `Encrypted BYOK credential saved for provider '${provider}'`,
          idempotencySuffix: `${provider}:${Date.now()}`,
        });
      }
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
    if (req.method === "DELETE") {
      const r = await orbitTenantFetch(
        env,
        user,
        `/v1/tenant/provider-keys/${encodeURIComponent(provider)}`,
        { method: "DELETE" },
        fetchFn,
      );
      if (r.ok) {
        await sendSecurityAlertEmail(env, fetchFn, {
          to: user.email,
          tenantId: user.tenantId,
          eventKind: "byok_deleted",
          detail: `Encrypted BYOK credential deleted for provider '${provider}'`,
          idempotencySuffix: `${provider}:${Date.now()}`,
        });
      }
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
  }

  if (path === "/api/cloud/guardrails") {
    if (req.method === "GET") {
      const r = await orbitTenantFetch(env, user, "/v1/tenant/guardrails", { method: "GET" }, fetchFn);
      return jsonResponse(await r.json().catch(() => ({})), r.status);
    }
    if (req.method === "PUT") {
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
      const inviteUrl = `${basePortal}/?invite=${encodeURIComponent(data.invite_token)}`;
      await sendTeamInviteEmail(env, fetchFn, {
        to: data.invite?.email ?? raw.email ?? "",
        tenantId: user.tenantId,
        invitedByEmail: user.email,
        role: data.invite?.role ?? raw.role ?? "developer",
        inviteUrl,
        inviteId: data.invite?.invite_id ?? String(Date.now()),
      });
      return jsonResponse({ ...data, invite_url: inviteUrl }, r.status);
    }
    return jsonResponse(data, r.status);
  }

  if (
    path.startsWith("/api/cloud/team/invites/") &&
    path.endsWith("/revoke") &&
    req.method === "POST"
  ) {
    const inviteId = decodeURIComponent(
      path.slice("/api/cloud/team/invites/".length, -"/revoke".length),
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
      return jsonResponse(await r.json().catch(() => ({})), r.status);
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
      };
      if (!profResp.ok || !profData.onboarding_completed) {
        return errorResponse(
          "ONBOARDING_REQUIRED",
          "Complete workspace onboarding before creating an API key.",
          403,
        );
      }

      const parsed = (await req.json().catch(() => ({}))) as {
        name?: string;
        roles?: string[];
      };
      const r = await orbitAdminFetch(
        env,
        "/v1/auth/keys",
        {
          method: "POST",
          body: JSON.stringify({
            tenant_id: user.tenantId,
            name: parsed.name ?? "portal-key",
            roles: parsed.roles ?? ["operator"],
          }),
        },
        fetchFn,
      );
      const created = (await r.json().catch(() => ({}))) as {
        key?: { key_id?: string; key_prefix?: string; name?: string };
        key_id?: string;
        key_prefix?: string;
        name?: string;
      };
      if (r.ok) {
        const keyId = created.key?.key_id ?? created.key_id ?? String(Date.now());
        const keyPrefix = created.key?.key_prefix ?? created.key_prefix ?? "orb_";
        const keyName = created.key?.name ?? created.name ?? parsed.name ?? "portal-key";
        await sendSecurityAlertEmail(env, fetchFn, {
          to: user.email,
          tenantId: user.tenantId,
          eventKind: "api_key_created",
          detail: `API key '${keyName}' (${keyPrefix}...) created`,
          idempotencySuffix: keyId,
        });
      }
      return jsonResponse(created, r.status);
    }
  }

  if (
    path.startsWith("/api/cloud/api-keys/") &&
    path.endsWith("/revoke") &&
    req.method === "POST"
  ) {
    const keyId = path
      .slice("/api/cloud/api-keys/".length, -"/revoke".length)
      .trim();
    const r = await orbitAdminFetch(
      env,
      `/v1/auth/keys/${encodeURIComponent(keyId)}`,
      { method: "DELETE" },
      fetchFn,
    );
    if (r.ok) {
      await sendSecurityAlertEmail(env, fetchFn, {
        to: user.email,
        tenantId: user.tenantId,
        eventKind: "api_key_revoked",
        detail: `API key ${keyId} revoked`,
        idempotencySuffix: keyId,
      });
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

  if (path === "/api/cloud/test-call" && req.method === "POST") {
    const started = Date.now();
    const healthResp = await orbitTenantFetch(env, user, "/v1/health", { method: "GET" }, fetchFn);
    const creditsResp = await orbitTenantFetch(env, user, "/v1/tenant/credits", { method: "GET" }, fetchFn);
    const latencyMs = Date.now() - started;
    return jsonResponse(
      {
        ok: healthResp.ok,
        latency_ms: latencyMs,
        tenant_id: user.tenantId,
        health: await healthResp.json().catch(() => ({})),
        credits: await creditsResp.json().catch(() => ({})),
      },
      healthResp.ok ? 200 : healthResp.status,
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
  async fetch(req: Request, env: CloudEnv): Promise<Response> {
    return handleCloudRequest(req, env);
  },
  async scheduled(_event: unknown, env: CloudEnv, _ctx: unknown): Promise<void> {
    await handleCloudScheduled(env);
  },
};
