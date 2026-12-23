import { sendPaymentReceiptEmail } from "./email";
import { getPlatformSettings } from "./settings";
import { CloudEnv, errorResponse, jsonResponse } from "./types";

function normalizeSigHex(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.startsWith("v1=")) return trimmed.slice(3).toLowerCase();
  if (trimmed.startsWith("sha256=")) return trimmed.slice(7).toLowerCase();
  return trimmed.toLowerCase();
}

function constantTimeEqualHex(a: string, b: string): boolean {
  if (a.length !== b.length || a.length === 0) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) {
    diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  }
  return diff === 0;
}

export async function verifyHmacSha256Hex(
  secret: string,
  rawBody: string,
  providedSignature: string,
): Promise<boolean> {
  if (!secret || !providedSignature) return false;
  const enc = new TextEncoder();
  const key = await crypto.subtle.importKey(
    "raw",
    enc.encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const sigBuf = await crypto.subtle.sign("HMAC", key, enc.encode(rawBody));
  const expectedHex = Array.from(new Uint8Array(sigBuf))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
  return constantTimeEqualHex(expectedHex, normalizeSigHex(providedSignature));
}

export function inrPaiseToNanoUsd(
  amountInrPaise: number,
  inrPerUsdRateMillis: number,
): number {
  return Number(
    (BigInt(Math.trunc(amountInrPaise)) * 10_000_000_000n) /
      BigInt(Math.trunc(inrPerUsdRateMillis)),
  );
}

async function recordWebhookDelivery(
  env: CloudEnv,
  fetchFn: typeof fetch,
  delivery: {
    provider: "razorpay" | "dodo";
    event_type: string;
    external_payment_id: string;
    external_ref: string;
    tenant_id: string | null;
    currency: string;
    amount_minor_units: number;
    computed_nano_usd: number;
    signature_verified: boolean;
    status: "credited" | "duplicate" | "rejected" | "failed";
    error_message?: string | null;
    payload_sanitized_json: Record<string, unknown>;
  },
): Promise<void> {
  try {
    const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
    const headers: Record<string, string> = {
      "content-type": "application/json",
    };
    if (env.ORBIT_ADMIN_API_KEY) {
      headers["x-api-key"] = env.ORBIT_ADMIN_API_KEY;
    }
    await fetchFn(`${base}/v1/admin/webhooks/deliveries`, {
      method: "POST",
      headers,
      body: JSON.stringify(delivery),
    });
  } catch {
    // Best-effort audit logging: never fail webhook delivery response on log write errors
  }
}

async function forwardCreditTopup(
  env: CloudEnv,
  tenantId: string,
  amountNanoUsd: number,
  externalRef: string,
  description: string,
  fetchFn: typeof fetch,
): Promise<{ status: number; body: Record<string, unknown> }> {
  const headers: Record<string, string> = {
    "content-type": "application/json",
  };
  if (env.ORBIT_ADMIN_API_KEY) {
    headers["x-api-key"] = env.ORBIT_ADMIN_API_KEY;
  }
  const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
  const upstream = await fetchFn(
    `${base}/v1/tenants/${encodeURIComponent(tenantId)}/credits/topup`,
    {
      method: "POST",
      headers,
      body: JSON.stringify({
        amount_nano_usd: amountNanoUsd,
        external_ref: externalRef,
        kind: "top_up",
        description,
        enforce_credits: true,
      }),
    },
  );
  const body = (await upstream.json().catch(() => ({}))) as Record<string, unknown>;
  return { status: upstream.status, body };
}

async function issueInvoiceForPayment(
  env: CloudEnv,
  fetchFn: typeof fetch,
  params: {
    tenant_id: string;
    external_ref: string;
    provider: "razorpay" | "dodo";
    external_payment_id: string;
    currency: string;
    amount_minor_units: number;
    credited_nano_usd: number;
    line_description: string;
  },
): Promise<void> {
  try {
    const headers: Record<string, string> = { "content-type": "application/json" };
    if (env.ORBIT_ADMIN_API_KEY) {
      headers["x-api-key"] = env.ORBIT_ADMIN_API_KEY;
    }
    const base = env.ORBIT_API_BASE_URL.replace(/\/+$/, "");
    const invResp = await fetchFn(`${base}/v1/admin/billing/invoices/issue`, {
      method: "POST",
      headers,
      body: JSON.stringify(params),
    });
    if (invResp.ok) {
      const invData = (await invResp.json().catch(() => ({}))) as {
        created_now?: boolean;
        invoice?: {
          invoice_number?: string;
          sac_code?: string;
          buyer_snapshot_json?: { billing_email?: string | null };
        };
      };
      const to = invData.invoice?.buyer_snapshot_json?.billing_email;
      if (invData.created_now && to && invData.invoice?.invoice_number) {
        const amt =
          params.currency === "INR"
            ? `₹${(params.amount_minor_units / 100).toFixed(2)}`
            : `$${(params.amount_minor_units / 100).toFixed(2)}`;
        const usd = `$${(params.credited_nano_usd / 1_000_000_000).toFixed(2)}`;
        await sendPaymentReceiptEmail(env, fetchFn, {
          to,
          invoiceNumber: invData.invoice.invoice_number,
          externalRef: params.external_ref,
          amountDisplay: amt,
          creditedUsdDisplay: usd,
          sacCode: invData.invoice.sac_code ?? "998315",
        });
      }
    }
  } catch {
    // Best-effort invoice issuance; admin webhook replay also reconciles idempotently
  }
}

export async function handleDodoWebhook(
  req: Request,
  env: CloudEnv,
  fetchFn: typeof fetch = fetch,
): Promise<Response> {
  const settings = await getPlatformSettings(env, fetchFn);
  if (!settings.dodo_enabled) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: "dodo",
      event_type: "payment.disabled",
      external_payment_id: "unknown",
      external_ref: "dodo:disabled",
      tenant_id: null,
      currency: "USD",
      amount_minor_units: 0,
      computed_nano_usd: 0,
      signature_verified: false,
      status: "rejected",
      error_message: "PROVIDER_DISABLED",
      payload_sanitized_json: { reason: "dodo_enabled=false" },
    });
    return errorResponse("PROVIDER_DISABLED", "Dodo Payments webhook processing is disabled", 503);
  }

  const rawBody = await req.text();
  const sig =
    req.headers.get("webhook-signature") ??
    req.headers.get("x-dodo-signature") ??
    "";
  const secret = env.DODO_WEBHOOK_SECRET ?? "";
  if (!(await verifyHmacSha256Hex(secret, rawBody, sig))) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: "dodo",
      event_type: "payment.unauthorized",
      external_payment_id: "unknown",
      external_ref: "dodo:unauthorized",
      tenant_id: null,
      currency: "USD",
      amount_minor_units: 0,
      computed_nano_usd: 0,
      signature_verified: false,
      status: "rejected",
      error_message: "UNAUTHORIZED",
      payload_sanitized_json: { reason: "invalid_signature" },
    });
    return errorResponse("UNAUTHORIZED", "Invalid Dodo webhook signature", 401);
  }

  let payload: Record<string, unknown>;
  try {
    payload = JSON.parse(rawBody) as Record<string, unknown>;
  } catch {
    return errorResponse("INVALID_PAYLOAD", "Malformed JSON body", 400);
  }

  const data = (payload.data as Record<string, unknown> | undefined) ?? payload;
  const metadata = (data.metadata as Record<string, unknown> | undefined) ?? {};
  const paymentId = String(data.payment_id ?? data.id ?? "").trim();
  const tenantId = String(metadata.tenant_id ?? data.tenant_id ?? "").trim();
  const amountCents = Number(data.amount_cents ?? data.total_amount ?? data.amount ?? 0);
  const eventType = String(payload.type ?? payload.event ?? "payment.succeeded");

  if (!paymentId || !tenantId) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: "dodo",
      event_type: eventType,
      external_payment_id: paymentId || "missing",
      external_ref: paymentId ? `dodo:${paymentId}` : "dodo:missing",
      tenant_id: tenantId || null,
      currency: "USD",
      amount_minor_units: Number.isInteger(amountCents) ? amountCents : 0,
      computed_nano_usd: 0,
      signature_verified: true,
      status: "rejected",
      error_message: "Missing payment_id or metadata.tenant_id",
      payload_sanitized_json: { payment_id: paymentId, tenant_id: tenantId },
    });
    return errorResponse(
      "INVALID_PAYLOAD",
      "Missing payment_id or metadata.tenant_id",
      400,
    );
  }
  if (!Number.isInteger(amountCents) || amountCents < settings.min_topup_usd_cents) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: "dodo",
      event_type: eventType,
      external_payment_id: paymentId,
      external_ref: `dodo:${paymentId}`,
      tenant_id: tenantId,
      currency: "USD",
      amount_minor_units: Number.isInteger(amountCents) ? amountCents : 0,
      computed_nano_usd: 0,
      signature_verified: true,
      status: "rejected",
      error_message: `Minimum USD top-up is ${settings.min_topup_usd_cents} cents`,
      payload_sanitized_json: { payment_id: paymentId, tenant_id: tenantId, amount_cents: amountCents },
    });
    return errorResponse(
      "MINIMUM_TOPUP_NOT_MET",
      `Minimum USD top-up is $${(settings.min_topup_usd_cents / 100).toFixed(2)} (${settings.min_topup_usd_cents} cents)`,
      400,
    );
  }

  const amountNanoUsd = amountCents * 10_000_000;
  const externalRef = `dodo:${paymentId}`;
  const res = await forwardCreditTopup(
    env,
    tenantId,
    amountNanoUsd,
    externalRef,
    `Dodo Payments top-up ($${(amountCents / 100).toFixed(2)})`,
    fetchFn,
  );

  const ok = res.status >= 200 && res.status < 300;
  if (ok) {
    await issueInvoiceForPayment(env, fetchFn, {
      tenant_id: tenantId,
      external_ref: externalRef,
      provider: "dodo",
      external_payment_id: paymentId,
      currency: "USD",
      amount_minor_units: amountCents,
      credited_nano_usd: amountNanoUsd,
      line_description: `ORBIT Cloud Prepaid Credits ($${(amountCents / 100).toFixed(2)})`,
    });
  }
  const deliveryStatus = !ok
    ? "failed"
    : res.body.idempotent_replay === true
      ? "duplicate"
      : "credited";
  await recordWebhookDelivery(env, fetchFn, {
    provider: "dodo",
    event_type: eventType,
    external_payment_id: paymentId,
    external_ref: externalRef,
    tenant_id: tenantId,
    currency: "USD",
    amount_minor_units: amountCents,
    computed_nano_usd: amountNanoUsd,
    signature_verified: true,
    status: deliveryStatus,
    error_message: ok ? null : String(res.body.message ?? `HTTP ${res.status}`),
    payload_sanitized_json: { payment_id: paymentId, tenant_id: tenantId, amount_cents: amountCents },
  });

  return jsonResponse(res.body, res.status);
}

export async function handleRazorpayWebhook(
  req: Request,
  env: CloudEnv,
  fetchFn: typeof fetch = fetch,
): Promise<Response> {
  const settings = await getPlatformSettings(env, fetchFn);
  if (!settings.razorpay_enabled) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: "razorpay",
      event_type: "payment.disabled",
      external_payment_id: "unknown",
      external_ref: "rzp:disabled",
      tenant_id: null,
      currency: "INR",
      amount_minor_units: 0,
      computed_nano_usd: 0,
      signature_verified: false,
      status: "rejected",
      error_message: "PROVIDER_DISABLED",
      payload_sanitized_json: { reason: "razorpay_enabled=false" },
    });
    return errorResponse("PROVIDER_DISABLED", "Razorpay webhook processing is disabled", 503);
  }

  const rawBody = await req.text();
  const sig = req.headers.get("x-razorpay-signature") ?? "";
  const secret = env.RAZORPAY_WEBHOOK_SECRET ?? "";
  if (!(await verifyHmacSha256Hex(secret, rawBody, sig))) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: "razorpay",
      event_type: "payment.unauthorized",
      external_payment_id: "unknown",
      external_ref: "rzp:unauthorized",
      tenant_id: null,
      currency: "INR",
      amount_minor_units: 0,
      computed_nano_usd: 0,
      signature_verified: false,
      status: "rejected",
      error_message: "UNAUTHORIZED",
      payload_sanitized_json: { reason: "invalid_signature" },
    });
    return errorResponse("UNAUTHORIZED", "Invalid Razorpay webhook signature", 401);
  }

  let body: Record<string, unknown>;
  try {
    body = JSON.parse(rawBody) as Record<string, unknown>;
  } catch {
    return errorResponse("INVALID_PAYLOAD", "Malformed JSON body", 400);
  }

  const entity =
    ((body.payload as Record<string, unknown> | undefined)?.payment as
      | Record<string, unknown>
      | undefined)?.entity as Record<string, unknown> | undefined ??
    body;
  const notes = (entity.notes as Record<string, unknown> | undefined) ?? {};
  const paymentId = String(entity.id ?? "").trim();
  const tenantId = String(notes.tenant_id ?? entity.tenant_id ?? "").trim();
  const paise = Number(entity.amount ?? 0);
  const eventType = String(body.event ?? "payment.captured");

  if (!paymentId || !tenantId) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: "razorpay",
      event_type: eventType,
      external_payment_id: paymentId || "missing",
      external_ref: paymentId ? `rzp:${paymentId}` : "rzp:missing",
      tenant_id: tenantId || null,
      currency: "INR",
      amount_minor_units: Number.isInteger(paise) ? paise : 0,
      computed_nano_usd: 0,
      signature_verified: true,
      status: "rejected",
      error_message: "Missing payment id or notes.tenant_id",
      payload_sanitized_json: { payment_id: paymentId, tenant_id: tenantId },
    });
    return errorResponse(
      "INVALID_PAYLOAD",
      "Missing payment id or notes.tenant_id",
      400,
    );
  }
  if (!Number.isInteger(paise) || paise < settings.min_topup_inr_paise) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: "razorpay",
      event_type: eventType,
      external_payment_id: paymentId,
      external_ref: `rzp:${paymentId}`,
      tenant_id: tenantId,
      currency: "INR",
      amount_minor_units: Number.isInteger(paise) ? paise : 0,
      computed_nano_usd: 0,
      signature_verified: true,
      status: "rejected",
      error_message: `Minimum INR top-up is ${settings.min_topup_inr_paise} paise`,
      payload_sanitized_json: { payment_id: paymentId, tenant_id: tenantId, amount_paise: paise },
    });
    return errorResponse(
      "MINIMUM_TOPUP_NOT_MET",
      `Minimum INR top-up is ₹${Math.floor(settings.min_topup_inr_paise / 100)} (${settings.min_topup_inr_paise} paise)`,
      400,
    );
  }

  const amountNanoUsd = inrPaiseToNanoUsd(paise, settings.inr_per_usd_rate_millis);
  const externalRef = `rzp:${paymentId}`;
  const res = await forwardCreditTopup(
    env,
    tenantId,
    amountNanoUsd,
    externalRef,
    `Razorpay INR top-up (₹${Math.floor(paise / 100)})`,
    fetchFn,
  );

  const ok = res.status >= 200 && res.status < 300;
  if (ok) {
    await issueInvoiceForPayment(env, fetchFn, {
      tenant_id: tenantId,
      external_ref: externalRef,
      provider: "razorpay",
      external_payment_id: paymentId,
      currency: "INR",
      amount_minor_units: paise,
      credited_nano_usd: amountNanoUsd,
      line_description: `ORBIT Cloud Prepaid Credits (₹${Math.floor(paise / 100)})`,
    });
  }
  const deliveryStatus = !ok
    ? "failed"
    : res.body.idempotent_replay === true
      ? "duplicate"
      : "credited";
  await recordWebhookDelivery(env, fetchFn, {
    provider: "razorpay",
    event_type: eventType,
    external_payment_id: paymentId,
    external_ref: externalRef,
    tenant_id: tenantId,
    currency: "INR",
    amount_minor_units: paise,
    computed_nano_usd: amountNanoUsd,
    signature_verified: true,
    status: deliveryStatus,
    error_message: ok ? null : String(res.body.message ?? `HTTP ${res.status}`),
    payload_sanitized_json: { payment_id: paymentId, tenant_id: tenantId, amount_paise: paise },
  });

  return jsonResponse(res.body, res.status);
}
