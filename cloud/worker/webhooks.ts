import { sendPaymentReceiptEmail } from "./email";
import { detectOrbitEnv } from "./flags";
import { readBodyWithLimit } from "./security";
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

const WEBHOOK_MAX_DRIFT_SECS = 300;
const WEBHOOK_REPLAY_TTL_MS = 24 * 60 * 60 * 1000;
const MAX_REPLAY_CACHE_ENTRIES = 10_000;
const seenWebhookDeliveries = new Map<string, number>();

export function clearWebhookReplayCacheForTest(): void {
  seenWebhookDeliveries.clear();
}

function parseWebhookTimestampSecs(raw: string | number | null | undefined): number | null {
  if (raw === null || raw === undefined || raw === "") return null;
  if (typeof raw === "number" && Number.isFinite(raw)) {
    return raw > 1e12 ? Math.floor(raw / 1000) : Math.floor(raw);
  }
  const str = String(raw).trim();
  if (!str) return null;
  if (/^\d+(\.\d+)?$/.test(str)) {
    const num = Number(str);
    return num > 1e12 ? Math.floor(num / 1000) : Math.floor(num);
  }
  const ms = Date.parse(str);
  return Number.isNaN(ms) ? null : Math.floor(ms / 1000);
}

function checkWebhookTimestamp(
  req: Request,
  payload: Record<string, unknown>,
  env: CloudEnv,
): { ok: true } | { ok: false; reason: string } {
  const headerTs =
    req.headers.get("webhook-timestamp") ??
    req.headers.get("x-razorpay-timestamp") ??
    req.headers.get("x-webhook-timestamp");
  const bodyTs =
    (payload.created_at as string | number | undefined) ??
    (payload.timestamp as string | number | undefined);
  const rawTs = headerTs ?? bodyTs;

  if (rawTs === undefined || rawTs === null || rawTs === "") {
    if (detectOrbitEnv(env) === "production") {
      return { ok: false, reason: "Missing webhook timestamp" };
    }
    return { ok: true };
  }

  const tsSecs = parseWebhookTimestampSecs(rawTs);
  if (tsSecs === null) {
    return { ok: false, reason: "Invalid webhook timestamp format" };
  }
  const nowSecs = Math.floor(Date.now() / 1000);
  if (Math.abs(nowSecs - tsSecs) > WEBHOOK_MAX_DRIFT_SECS) {
    return {
      ok: false,
      reason: `Webhook timestamp drift exceeded ${WEBHOOK_MAX_DRIFT_SECS}s`,
    };
  }
  return { ok: true };
}

async function isDuplicateWebhookDelivery(
  env: CloudEnv,
  provider: "razorpay" | "dodo",
  deliveryKey: string,
): Promise<boolean> {
  const now = Date.now();
  const fullKey = `webhook_replay:${provider}:${deliveryKey}`;
  const existing = seenWebhookDeliveries.get(fullKey);
  if (existing && now - existing < WEBHOOK_REPLAY_TTL_MS) {
    return true;
  }

  if (env.SITE_CONFIG_KV) {
    try {
      const kvHit = await env.SITE_CONFIG_KV.get(fullKey);
      if (kvHit) {
        seenWebhookDeliveries.set(fullKey, now);
        return true;
      }
    } catch {
      // Fall back to in-memory + orbitd ledger idempotency
    }
  }
  return false;
}

async function markWebhookDeliveryProcessed(
  env: CloudEnv,
  provider: "razorpay" | "dodo",
  deliveryKey: string,
): Promise<void> {
  const now = Date.now();
  const fullKey = `webhook_replay:${provider}:${deliveryKey}`;
  if (seenWebhookDeliveries.size >= MAX_REPLAY_CACHE_ENTRIES) {
    const oldest = seenWebhookDeliveries.keys().next().value;
    if (oldest) seenWebhookDeliveries.delete(oldest);
  }
  seenWebhookDeliveries.set(fullKey, now);

  if (env.SITE_CONFIG_KV) {
    try {
      await env.SITE_CONFIG_KV.put(fullKey, new Date(now).toISOString(), {
        expirationTtl: Math.floor(WEBHOOK_REPLAY_TTL_MS / 1000),
      });
    } catch {
      // Best-effort KV replay persistence
    }
  }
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
  } catch (err) {
    // Best-effort audit logging: never fail webhook delivery response on log write errors
    console.error(
      JSON.stringify({
        event: "webhook_delivery_audit_failed",
        provider: delivery.provider,
        external_ref: delivery.external_ref,
        error: err instanceof Error ? err.message : String(err),
      }),
    );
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
  } catch (err) {
    // Best-effort invoice issuance; admin webhook replay also reconciles idempotently
    console.error(
      JSON.stringify({
        event: "webhook_invoice_issue_failed",
        provider: params.provider,
        external_ref: params.external_ref,
        error: err instanceof Error ? err.message : String(err),
      }),
    );
  }
}

interface ParsedWebhookEvent {
  eventType: string;
  paymentId: string;
  tenantId: string;
  amountMinorUnits: number;
  deliveryId: string;
  amountNanoUsd: number;
  lineDescription: string;
  topupDescription: string;
  minPayloadKey: "amount_cents" | "amount_paise";
}

type ResolvedPlatformSettings = Awaited<ReturnType<typeof getPlatformSettings>>;

interface PaymentWebhookSpec {
  provider: "dodo" | "razorpay";
  providerLabel: string;
  currency: "USD" | "INR";
  refPrefix: "dodo" | "rzp";
  isEnabled: (s: ResolvedPlatformSettings) => boolean;
  getSignature: (req: Request) => string;
  getSecret: (env: CloudEnv) => string;
  minAmount: (s: ResolvedPlatformSettings) => number;
  minAmountMessage: (s: ResolvedPlatformSettings) => string;
  missingIdsMessage: string;
  parseEvent: (
    req: Request,
    payload: Record<string, unknown>,
    settings: ResolvedPlatformSettings,
  ) => ParsedWebhookEvent;
}

async function processPaymentWebhook(
  req: Request,
  env: CloudEnv,
  fetchFn: typeof fetch,
  spec: PaymentWebhookSpec,
): Promise<Response> {
  const settings = await getPlatformSettings(env, fetchFn);
  if (!spec.isEnabled(settings)) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: spec.provider,
      event_type: "payment.disabled",
      external_payment_id: "unknown",
      external_ref: `${spec.refPrefix}:disabled`,
      tenant_id: null,
      currency: spec.currency,
      amount_minor_units: 0,
      computed_nano_usd: 0,
      signature_verified: false,
      status: "rejected",
      error_message: "PROVIDER_DISABLED",
      payload_sanitized_json: { reason: `${spec.provider}_enabled=false` },
    });
    return errorResponse("PROVIDER_DISABLED", `${spec.providerLabel} webhook processing is disabled`, 503);
  }

  const bodyOrErr = await readBodyWithLimit(req, 524_288);
  if (bodyOrErr instanceof Response) {
    return bodyOrErr;
  }
  const rawBody = bodyOrErr;
  if (!(await verifyHmacSha256Hex(spec.getSecret(env), rawBody, spec.getSignature(req)))) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: spec.provider,
      event_type: "payment.unauthorized",
      external_payment_id: "unknown",
      external_ref: `${spec.refPrefix}:unauthorized`,
      tenant_id: null,
      currency: spec.currency,
      amount_minor_units: 0,
      computed_nano_usd: 0,
      signature_verified: false,
      status: "rejected",
      error_message: "UNAUTHORIZED",
      payload_sanitized_json: { reason: "invalid_signature" },
    });
    return errorResponse("UNAUTHORIZED", `Invalid ${spec.providerLabel} webhook signature`, 401);
  }

  let payload: Record<string, unknown>;
  try {
    payload = JSON.parse(rawBody) as Record<string, unknown>;
  } catch {
    return errorResponse("INVALID_PAYLOAD", "Malformed JSON body", 400);
  }

  const tsCheck = checkWebhookTimestamp(req, payload, env);
  if (!tsCheck.ok) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: spec.provider,
      event_type: String(payload.type ?? payload.event ?? "payment.timestamp_expired"),
      external_payment_id: "unknown",
      external_ref: `${spec.refPrefix}:timestamp_expired`,
      tenant_id: null,
      currency: spec.currency,
      amount_minor_units: 0,
      computed_nano_usd: 0,
      signature_verified: true,
      status: "rejected",
      error_message: tsCheck.reason,
      payload_sanitized_json: { reason: "timestamp_expired" },
    });
    return errorResponse("WEBHOOK_TIMESTAMP_EXPIRED", tsCheck.reason, 401);
  }

  const ev = spec.parseEvent(req, payload, settings);
  if (ev.deliveryId && (await isDuplicateWebhookDelivery(env, spec.provider, ev.deliveryId))) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: spec.provider,
      event_type: ev.eventType,
      external_payment_id: ev.paymentId || ev.deliveryId,
      external_ref: ev.paymentId ? `${spec.refPrefix}:${ev.paymentId}` : `${spec.refPrefix}:${ev.deliveryId}`,
      tenant_id: ev.tenantId || null,
      currency: spec.currency,
      amount_minor_units: Number.isInteger(ev.amountMinorUnits) ? ev.amountMinorUnits : 0,
      computed_nano_usd: 0,
      signature_verified: true,
      status: "duplicate",
      error_message: null,
      payload_sanitized_json: { payment_id: ev.paymentId, delivery_id: ev.deliveryId, duplicate: true },
    });
    return jsonResponse({ ok: true, duplicate: true, idempotent_replay: true }, 200);
  }

  if (!ev.paymentId || !ev.tenantId) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: spec.provider,
      event_type: ev.eventType,
      external_payment_id: ev.paymentId || "missing",
      external_ref: ev.paymentId ? `${spec.refPrefix}:${ev.paymentId}` : `${spec.refPrefix}:missing`,
      tenant_id: ev.tenantId || null,
      currency: spec.currency,
      amount_minor_units: Number.isInteger(ev.amountMinorUnits) ? ev.amountMinorUnits : 0,
      computed_nano_usd: 0,
      signature_verified: true,
      status: "rejected",
      error_message: spec.missingIdsMessage,
      payload_sanitized_json: { payment_id: ev.paymentId, tenant_id: ev.tenantId },
    });
    return errorResponse("INVALID_PAYLOAD", spec.missingIdsMessage, 400);
  }

  const minAmt = spec.minAmount(settings);
  if (!Number.isInteger(ev.amountMinorUnits) || ev.amountMinorUnits < minAmt) {
    await recordWebhookDelivery(env, fetchFn, {
      provider: spec.provider,
      event_type: ev.eventType,
      external_payment_id: ev.paymentId,
      external_ref: `${spec.refPrefix}:${ev.paymentId}`,
      tenant_id: ev.tenantId,
      currency: spec.currency,
      amount_minor_units: Number.isInteger(ev.amountMinorUnits) ? ev.amountMinorUnits : 0,
      computed_nano_usd: 0,
      signature_verified: true,
      status: "rejected",
      error_message: `Minimum ${spec.currency} top-up is ${minAmt}`,
      payload_sanitized_json: {
        payment_id: ev.paymentId,
        tenant_id: ev.tenantId,
        [ev.minPayloadKey]: ev.amountMinorUnits,
      },
    });
    return errorResponse("MINIMUM_TOPUP_NOT_MET", spec.minAmountMessage(settings), 400);
  }

  const externalRef = `${spec.refPrefix}:${ev.paymentId}`;
  const res = await forwardCreditTopup(
    env,
    ev.tenantId,
    ev.amountNanoUsd,
    externalRef,
    ev.topupDescription,
    fetchFn,
  );

  const ok = res.status >= 200 && res.status < 300;
  if (ok && ev.deliveryId) {
    await markWebhookDeliveryProcessed(env, spec.provider, ev.deliveryId);
  }
  if (ok) {
    await issueInvoiceForPayment(env, fetchFn, {
      tenant_id: ev.tenantId,
      external_ref: externalRef,
      provider: spec.provider,
      external_payment_id: ev.paymentId,
      currency: spec.currency,
      amount_minor_units: ev.amountMinorUnits,
      credited_nano_usd: ev.amountNanoUsd,
      line_description: ev.lineDescription,
    });
  }
  const deliveryStatus = !ok
    ? "failed"
    : res.body.idempotent_replay === true
      ? "duplicate"
      : "credited";
  await recordWebhookDelivery(env, fetchFn, {
    provider: spec.provider,
    event_type: ev.eventType,
    external_payment_id: ev.paymentId,
    external_ref: externalRef,
    tenant_id: ev.tenantId,
    currency: spec.currency,
    amount_minor_units: ev.amountMinorUnits,
    computed_nano_usd: ev.amountNanoUsd,
    signature_verified: true,
    status: deliveryStatus,
    error_message: ok ? null : String(res.body.message ?? `HTTP ${res.status}`),
    payload_sanitized_json: {
      payment_id: ev.paymentId,
      tenant_id: ev.tenantId,
      [ev.minPayloadKey]: ev.amountMinorUnits,
    },
  });

  return jsonResponse(res.body, res.status);
}

export async function handleDodoWebhook(
  req: Request,
  env: CloudEnv,
  fetchFn: typeof fetch = fetch,
): Promise<Response> {
  return processPaymentWebhook(req, env, fetchFn, {
    provider: "dodo",
    providerLabel: "Dodo Payments",
    currency: "USD",
    refPrefix: "dodo",
    isEnabled: (s) => s.dodo_enabled,
    getSignature: (r) => r.headers.get("webhook-signature") ?? r.headers.get("x-dodo-signature") ?? "",
    getSecret: (e) => e.DODO_WEBHOOK_SECRET ?? "",
    minAmount: (s) => s.min_topup_usd_cents,
    minAmountMessage: (s) =>
      `Minimum USD top-up is $${(s.min_topup_usd_cents / 100).toFixed(2)} (${s.min_topup_usd_cents} cents)`,
    missingIdsMessage: "Missing payment_id or metadata.tenant_id",
    parseEvent: (r, payload) => {
      const data = (payload.data as Record<string, unknown> | undefined) ?? payload;
      const metadata = (data.metadata as Record<string, unknown> | undefined) ?? {};
      const paymentId = String(data.payment_id ?? data.id ?? "").trim();
      const tenantId = String(metadata.tenant_id ?? data.tenant_id ?? "").trim();
      const amountCents = Number(data.amount_cents ?? data.total_amount ?? data.amount ?? 0);
      return {
        eventType: String(payload.type ?? payload.event ?? "payment.succeeded"),
        paymentId,
        tenantId,
        amountMinorUnits: amountCents,
        deliveryId: r.headers.get("webhook-id")?.trim() || (paymentId ? `dodo:${paymentId}` : ""),
        amountNanoUsd: amountCents * 10_000_000,
        lineDescription: `ORBIT Cloud Prepaid Credits ($${(amountCents / 100).toFixed(2)})`,
        topupDescription: `Dodo Payments top-up ($${(amountCents / 100).toFixed(2)})`,
        minPayloadKey: "amount_cents",
      };
    },
  });
}

export async function handleRazorpayWebhook(
  req: Request,
  env: CloudEnv,
  fetchFn: typeof fetch = fetch,
): Promise<Response> {
  return processPaymentWebhook(req, env, fetchFn, {
    provider: "razorpay",
    providerLabel: "Razorpay",
    currency: "INR",
    refPrefix: "rzp",
    isEnabled: (s) => s.razorpay_enabled,
    getSignature: (r) => r.headers.get("x-razorpay-signature") ?? "",
    getSecret: (e) => e.RAZORPAY_WEBHOOK_SECRET ?? "",
    minAmount: (s) => s.min_topup_inr_paise,
    minAmountMessage: (s) =>
      `Minimum INR top-up is ₹${Math.floor(s.min_topup_inr_paise / 100)} (${s.min_topup_inr_paise} paise)`,
    missingIdsMessage: "Missing payment id or notes.tenant_id",
    parseEvent: (r, body, settings) => {
      const entity =
        ((body.payload as Record<string, unknown> | undefined)?.payment as
          | Record<string, unknown>
          | undefined)?.entity as Record<string, unknown> | undefined ??
        body;
      const notes = (entity.notes as Record<string, unknown> | undefined) ?? {};
      const paymentId = String(entity.id ?? "").trim();
      const tenantId = String(notes.tenant_id ?? entity.tenant_id ?? "").trim();
      const paise = Number(entity.amount ?? 0);
      return {
        eventType: String(body.event ?? "payment.captured"),
        paymentId,
        tenantId,
        amountMinorUnits: paise,
        deliveryId:
          r.headers.get("x-razorpay-event-id")?.trim() ||
          r.headers.get("webhook-id")?.trim() ||
          (paymentId ? `rzp:${paymentId}` : ""),
        amountNanoUsd: inrPaiseToNanoUsd(paise, settings.inr_per_usd_rate_millis),
        lineDescription: `ORBIT Cloud Prepaid Credits (₹${Math.floor(paise / 100)})`,
        topupDescription: `Razorpay INR top-up (₹${Math.floor(paise / 100)})`,
        minPayloadKey: "amount_paise",
      };
    },
  });
}
