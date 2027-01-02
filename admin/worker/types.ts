export interface AdminEnv {
  ORBIT_API_BASE_URL: string;
  ORBIT_ADMIN_API_KEY?: string;
  NEON_AUTH_BASE_URL?: string;
  NEON_AUTH_JWKS_URL?: string;
  ADMIN_EMAILS?: string;
  SITE_DEPLOY_HOOK_URL?: string;
  CLOUD_DEPLOY_HOOK_URL?: string;
  CF_ACCESS_TEAM_DOMAIN?: string;
  CF_ACCESS_AUD?: string;
  REQUIRE_CF_ACCESS?: string;
  ADMIN_DEV_AUTH_BYPASS?: string;
  ASSETS?: { fetch(req: Request): Promise<Response> };
}

export interface AdminPrincipal {
  email: string;
  sub: string;
  cfAccessVerified: boolean;
  authMode: "neon_jwt" | "neon_jwt_plus_cf_access" | "dev_bypass";
}

export function adminJsonResponse(data: unknown, status = 200): Response {
  return new Response(JSON.stringify(data), {
    status,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "strict-transport-security": "max-age=63072000; includeSubDomains; preload",
      "cache-control": "private, no-store",
      "x-robots-tag": "noindex, nofollow",
      "x-content-type-options": "nosniff",
      "x-frame-options": "DENY",
      "referrer-policy": "no-referrer",
    },
  });
}

export function adminErrorResponse(
  code: string,
  message: string,
  status: number,
): Response {
  return adminJsonResponse({ code, error: code, message }, status);
}
