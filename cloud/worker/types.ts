export interface CloudEnv {
  ORBIT_API_BASE_URL: string;
  ORBIT_ADMIN_API_KEY?: string;
  NEON_AUTH_BASE_URL?: string;
  NEON_AUTH_JWKS_URL?: string;
  DODO_WEBHOOK_SECRET?: string;
  RAZORPAY_WEBHOOK_SECRET?: string;
  RAZORPAY_KEY_ID?: string;
  RAZORPAY_KEY_SECRET?: string;
  DODO_API_KEY?: string;
  DODO_ENVIRONMENT?: "test_mode" | "live_mode";
  DODO_PRODUCT_STARTER_25?: string;
  DODO_PRODUCT_GROWTH_100?: string;
  DODO_PRODUCT_SCALE_500?: string;
  CLOUD_PUBLIC_URL?: string;
  RESEND_API_KEY?: string;
  EMAIL_FROM?: string;
  FOUNDER_ALERT_EMAIL?: string;
  RESEND_API_BASE_URL?: string;
  DODO_CHECKOUT_URL_25?: string;
  DODO_CHECKOUT_URL_100?: string;
  DODO_CHECKOUT_URL_500?: string;
  RAZORPAY_PAYMENT_LINK_INR?: string;
  INR_PER_USD_RATE?: string;
  CLOUD_INVITE_CODES?: string;
  CLOUD_PUBLIC_SITE_ORIGINS?: string;
  CLOUD_DEV_AUTH_BYPASS?: string;
  APP_ENV?: "local" | "staging" | "production";
  SENTRY_DSN?: string;
  ERROR_ALERT_WEBHOOK_URL?: string;
  FEATURE_FLAGS_KV?: {
    get(key: string): Promise<string | null>;
    put(key: string, value: string, opts?: { expirationTtl?: number }): Promise<void>;
  };
  SITE_CONFIG_KV?: {
    get(key: string): Promise<string | null>;
    put(key: string, value: string, opts?: { expirationTtl?: number }): Promise<void>;
    delete(key: string): Promise<void>;
  };
  ASSETS?: { fetch(req: Request): Promise<Response> };
}

export interface AuthenticatedUser {
  sub: string;
  email: string;
  tenantId: string;
}

export function jsonResponse(data: unknown, status = 200): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "private, no-store",
      "x-content-type-options": "nosniff",
      "x-frame-options": "DENY",
      "x-robots-tag": "noindex, nofollow",
      "referrer-policy": "strict-origin-when-cross-origin",
    },
  });
}

export function errorResponse(
  code: string,
  message: string,
  status: number,
): Response {
  return jsonResponse({ code, error: code, message }, status);
}
