import { getPlatformSettings } from "./settings";
import { AuthenticatedUser, CloudEnv, errorResponse, jsonResponse } from "./types";
import { inrPaiseToNanoUsd, verifyHmacSha256Hex } from "./webhooks";

export const RAZORPAY_INR_PACKS = {
  starter_2k: { label: "Starter ₹2,000", amount_paise: 200_000 },
  growth_8k: { label: "Growth ₹8,000", amount_paise: 800_000 },
  scale_40k: { label: "Scale ₹40,000", amount_paise: 4_000_000 },
} as const;

export const DODO_USD_PACKS = {
  starter_25: { label: "Starter $25", amount_cents: 2_500 },
  growth_100: { label: "Growth $100", amount_cents: 10_000 },
  scale_500: { label: "Scale $500", amount_cents: 50_000 },
} as const;

function adminHeaders(env: CloudEnv): Record<string, string> {
  const headers: Record<string, string> = { "content-type": "application/json" };
  if (env.ORBIT_ADMIN_API_KEY) {
    headers["x-api-key"] = env.ORBIT_ADMIN_API_KEY;
  }
  return headers;
}

export async function handleCreateRazorpayOrder(
  req: Request,
  env: CloudEnv,
  user: AuthenticatedUser,
  fetchFn: typeof fetch = fetch,
): Promise<Response> {
  const settings = await getPlatformSettings(env, fetchFn);
  if (!settings.razorpay_enabled) {
    return errorResponse("PROVIDER_DISABLED", "Razorpay checkout is currently disabled", 503);
  }
  if (!env.RAZORPAY_KEY_ID || !env.RAZORPAY_KEY_SECRET) {
    return errorResponse(
      "CHECKOUT_NOT_CONFIGURED",
      "Razorpay API credentials are not configured",
      503,
    );
  }

  const body = (await req.json().catch(() => ({}))) as { pack_id?: string };
  const packId = String(body.pack_id ?? "").trim() as keyof typeof RAZORPAY_INR_PACKS;
  const pack = RAZORPAY_INR_PACKS[packId];
  if (!pack) {
    return errorResponse("INVALID_PACK_ID", "Unknown Razorpay INR pack_id", 400);
  }

  const receipt = `orb_${user.tenantId.slice(0, 14)}_${Date.now().toString(36)}`.slice(0, 40);
  const authToken = btoa(`${env.RAZORPAY_KEY_ID}:${env.RAZORPAY_KEY_SECRET}`);
  const rzpResp = await fetchFn("https://api.razorpay.com/v1/orders", {
    method: "POST",
    headers: {
      authorization: `Basic ${authToken}`,
      "content-type": "application/json",
    },
    body: JSON.stringify({
      amount: pack.amount_paise,
      currency: "INR",
      receipt,
      partial_payment: false,
      notes: {
        tenant_id: user.tenantId,
        pack_id: packId,
      },
    }),
  });
  const rzpBody = (await rzpResp.json().catch(() => ({}))) as {
    id?: string;
    error?: { description?: string };
  };
  if (!rzpResp.ok || !rzpBody.id) {
    return errorResponse(
      "RAZORPAY_ORDER_FAILED",
      rzpBody.error?.description ?? `Razorpay order creation failed (${rzpResp.status})`,
      502,
    );
  }

  const expectedNanoUsd = inrPaiseToNanoUsd(pack.amount_paise, settings.inr_per_usd_rate_millis);
  const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
  const persistResp = await fetchFn(`${base}/v1/admin/billing/orders`, {
    method: "POST",
    headers: adminHeaders(env),
    body: JSON.stringify({
      order_id: rzpBody.id,
      tenant_id: user.tenantId,
      provider: "razorpay",
      pack_id: packId,
      currency: "INR",
      amount_minor_units: pack.amount_paise,
      expected_nano_usd: expectedNanoUsd,
    }),
  });
  if (!persistResp.ok) {
    return errorResponse("ORDER_PERSIST_FAILED", "Failed to persist checkout order", 502);
  }

  return jsonResponse({
    key_id: env.RAZORPAY_KEY_ID,
    order_id: rzpBody.id,
    amount: pack.amount_paise,
    currency: "INR",
    pack_id: packId,
    expected_nano_usd: expectedNanoUsd,
  });
}

export async function handleVerifyRazorpayCheckout(
  req: Request,
  env: CloudEnv,
  user: AuthenticatedUser,
  fetchFn: typeof fetch = fetch,
): Promise<Response> {
  if (!env.RAZORPAY_KEY_SECRET) {
    return errorResponse(
      "CHECKOUT_NOT_CONFIGURED",
      "Razorpay secret is not configured",
      503,
    );
  }

  const body = (await req.json().catch(() => ({}))) as {
    razorpay_order_id?: string;
    razorpay_payment_id?: string;
    razorpay_signature?: string;
  };
  const orderId = String(body.razorpay_order_id ?? "").trim();
  const paymentId = String(body.razorpay_payment_id ?? "").trim();
  const signature = String(body.razorpay_signature ?? "").trim();
  if (!orderId || !paymentId || !signature) {
    return errorResponse("INVALID_PAYLOAD", "Missing Razorpay checkout verification fields", 400);
  }

  const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
  const storedResp = await fetchFn(
    `${base}/v1/admin/billing/orders/${encodeURIComponent(orderId)}`,
    { method: "GET", headers: adminHeaders(env) },
  );
  if (!storedResp.ok) {
    return errorResponse("ORDER_NOT_FOUND", "Checkout order not found", storedResp.status === 404 ? 404 : 502);
  }
  const storedOrder = (await storedResp.json()) as {
    order_id: string;
    tenant_id: string;
  };
  if (storedOrder.tenant_id !== user.tenantId) {
    return errorResponse("FORBIDDEN", "Checkout order belongs to a different tenant", 403);
  }

  const validSig = await verifyHmacSha256Hex(
    env.RAZORPAY_KEY_SECRET,
    `${storedOrder.order_id}|${paymentId}`,
    signature,
  );
  if (!validSig) {
    return errorResponse("INVALID_SIGNATURE", "Invalid Razorpay checkout signature", 401);
  }

  const patchRes = await fetchFn(
    `${base}/v1/admin/billing/orders/${encodeURIComponent(storedOrder.order_id)}`,
    {
      method: "PATCH",
      headers: adminHeaders(env),
      body: JSON.stringify({
        status: "verified",
        external_payment_id: paymentId,
      }),
    },
  );
  if (!patchRes.ok) {
    return errorResponse(
      "ORDER_UPDATE_FAILED",
      `Failed to mark Razorpay order verified (${patchRes.status})`,
      502,
    );
  }

  return jsonResponse({
    verified: true,
    order_id: storedOrder.order_id,
    payment_id: paymentId,
    status: "verified",
  });
}

export async function handleCreateDodoSession(
  req: Request,
  env: CloudEnv,
  user: AuthenticatedUser,
  fetchFn: typeof fetch = fetch,
): Promise<Response> {
  const settings = await getPlatformSettings(env, fetchFn);
  if (!settings.dodo_enabled) {
    return errorResponse("PROVIDER_DISABLED", "Dodo Payments checkout is currently disabled", 503);
  }
  if (!env.DODO_API_KEY) {
    return errorResponse("CHECKOUT_NOT_CONFIGURED", "Dodo API key is not configured", 503);
  }

  const body = (await req.json().catch(() => ({}))) as { pack_id?: string };
  const packId = String(body.pack_id ?? "").trim() as keyof typeof DODO_USD_PACKS;
  const pack = DODO_USD_PACKS[packId];
  if (!pack) {
    return errorResponse("INVALID_PACK_ID", "Unknown Dodo USD pack_id", 400);
  }

  const productMap: Record<keyof typeof DODO_USD_PACKS, string | undefined> = {
    starter_25: env.DODO_PRODUCT_STARTER_25,
    growth_100: env.DODO_PRODUCT_GROWTH_100,
    scale_500: env.DODO_PRODUCT_SCALE_500,
  };
  const productId = productMap[packId];
  if (!productId) {
    return errorResponse(
      "PRODUCT_NOT_CONFIGURED",
      `Dodo product ID is not configured for ${packId}`,
      503,
    );
  }

  const host =
    env.DODO_ENVIRONMENT === "live_mode"
      ? "https://live.dodopayments.com"
      : "https://test.dodopayments.com";
  const returnUrl = `${(env.CLOUD_PUBLIC_URL ?? "https://cloud.orbitkernel.dev").replace(/\/+$/, "")}/?checkout=dodo_return`;

  const dodoResp = await fetchFn(`${host}/checkouts`, {
    method: "POST",
    headers: {
      authorization: `Bearer ${env.DODO_API_KEY}`,
      "content-type": "application/json",
    },
    body: JSON.stringify({
      product_cart: [{ product_id: productId, quantity: 1 }],
      customer: { email: user.email },
      metadata: {
        tenant_id: user.tenantId,
        pack_id: packId,
      },
      return_url: returnUrl,
    }),
  });
  const dodoBody = (await dodoResp.json().catch(() => ({}))) as {
    session_id?: string;
    checkout_url?: string;
    message?: string;
  };
  if (!dodoResp.ok || !dodoBody.session_id || !dodoBody.checkout_url) {
    return errorResponse(
      "DODO_SESSION_FAILED",
      dodoBody.message ?? `Dodo checkout session failed (${dodoResp.status})`,
      502,
    );
  }

  const expectedNanoUsd = Number(BigInt(pack.amount_cents) * 10_000_000n);
  const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
  const persistResp = await fetchFn(`${base}/v1/admin/billing/orders`, {
    method: "POST",
    headers: adminHeaders(env),
    body: JSON.stringify({
      order_id: dodoBody.session_id,
      tenant_id: user.tenantId,
      provider: "dodo",
      pack_id: packId,
      currency: "USD",
      amount_minor_units: pack.amount_cents,
      expected_nano_usd: expectedNanoUsd,
    }),
  });
  if (!persistResp.ok) {
    return errorResponse(
      "ORDER_PERSIST_FAILED",
      `Failed to persist Dodo checkout order (${persistResp.status})`,
      502,
    );
  }

  return jsonResponse({
    session_id: dodoBody.session_id,
    checkout_url: dodoBody.checkout_url,
    pack_id: packId,
    currency: "USD",
    amount_cents: pack.amount_cents,
  });
}
